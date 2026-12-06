//! Builds an HTML report of usage forecasts and backtest accuracy from a Sub-Api-Proxy
//! state database (opened read-only) and optional request logs.
//!
//! cargo run -p sap-forecast --release --example forecast_report -- \
//!     <state.db> <out.html> [--pricing usage-pricing.json] [--log usage-history.jsonl]...

mod load;

use std::collections::BTreeMap;
use std::time::Instant;

use sap_core::quota::WindowKind;
use sap_forecast::backtest::{self, Data, DemandMethod, HorizonError, Method};
use sap_forecast::{Forecaster, PoolModel, UsageGrid, WindowPath};
use serde_json::{Value, json};

const HORIZONS: [f64; 6] = [1.0, 3.0, 6.0, 12.0, 24.0, 48.0];
const DEMAND_HORIZONS: [usize; 6] = [1, 6, 24, 48, 72, 168];
const FORECAST_HOURS: f64 = 7.0 * 24.0;
const KINDS: [WindowKind; 2] = [WindowKind::Weekly, WindowKind::FiveHour];

struct Args {
    db: String,
    out: String,
    pricing: Option<String>,
    logs: Vec<String>,
}

fn args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let usage = "usage: forecast_report <state.db> <out.html> [--pricing file] [--log file]...";
    let (db, out) = (it.next().ok_or(usage)?, it.next().ok_or(usage)?);
    let (mut pricing, mut logs) = (None, Vec::new());
    while let Some(flag) = it.next() {
        let value = it.next().ok_or(usage)?;
        match flag.as_str() {
            "--pricing" => pricing = Some(value),
            "--log" => logs.push(value),
            _ => return Err(usage.into()),
        }
    }
    Ok(Args { db, out, pricing, logs })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = args()?;
    let conn = load::open(&args.db)?;
    let accounts = load::accounts(&conn)?;
    let requests = load::requests(&conn, &accounts, &args.logs, args.pricing.as_deref())?;
    for m in &requests.matches {
        eprintln!("{m}");
    }
    let data = Data {
        accounts: accounts.iter().map(|a| a.history.clone()).collect(),
        usage: UsageGrid::new(&requests.per_account, &requests.unassigned),
    };
    let now = data
        .accounts
        .iter()
        .flat_map(|h| &h.windows)
        .flat_map(|w| &w.samples)
        .map(|s| s.at)
        .fold(f64::MIN, f64::max);

    // Quota origins cover the quota readings; demand origins every 5 hours from two
    // weeks into the usage history. 5 is coprime with 24 and 168, so the origins
    // cover every hour of the week.
    let origins = backtest::origins(&data.accounts, 12.0, 1.0);
    let usage_start = data.usage.first_hour().unwrap_or(now) as i64;
    let demand_origins: Vec<i64> = (usage_start + 14 * 24..now.floor() as i64).step_by(5).collect();

    let started = Instant::now();
    let (params, _) = backtest::tune(&data, &WindowKind::Weekly, &origins, &HORIZONS[..5]);
    let (pool_params, _) = backtest::tune_pool(
        &data,
        &WindowKind::Weekly,
        &demand_origins,
        &[1, 6, 24, 48],
        &origins,
        &HORIZONS[..5],
    );
    let tune_ms = started.elapsed().as_secs_f64() * 1000.0;
    eprintln!("tuned in {tune_ms:.0} ms\n  account model {params:?}\n  pool model {pool_params:?}");

    let methods = [
        Method::Pool(pool_params),
        Method::Model(params),
        Method::Linear24h,
        Method::Persistence,
    ];
    let mut backtests = BTreeMap::new();
    for kind in &KINDS {
        backtests.insert(
            kind_name(kind),
            methods
                .iter()
                .map(|m| row(m, &backtest::evaluate(&data, kind, *m, &origins, &HORIZONS)))
                .collect::<Vec<_>>(),
        );
    }
    let fleet_rows: Vec<Value> = methods
        .iter()
        .map(|m| {
            row(
                m,
                &backtest::evaluate_fleet(&data, &WindowKind::Weekly, *m, &origins, &HORIZONS),
            )
        })
        .collect();
    backtests.insert("fleet_weekly".into(), fleet_rows);
    let demand_rows: Vec<Value> = [DemandMethod::Pool(pool_params), DemandMethod::LastDay, DemandMethod::LastWeek]
        .iter()
        .map(|m| {
            let name = match m {
                DemandMethod::Pool(_) => "pool model",
                DemandMethod::LastDay => "last 24h average",
                DemandMethod::LastWeek => "same hours last week",
            };
            json!({ "method": name, "errors": errors_json(&backtest::evaluate_demand(&data.usage, *m, &demand_origins, &DEMAND_HORIZONS)) })
        })
        .collect();
    backtests.insert("demand".into(), demand_rows);

    let pool = Method::Pool(pool_params);
    let bands: BTreeMap<String, Vec<HorizonError>> = KINDS
        .iter()
        .map(|k| (kind_name(k), backtest::evaluate(&data, k, pool, &origins, &HORIZONS)))
        .chain([(
            "fleet".into(),
            backtest::evaluate_fleet(&data, &WindowKind::Weekly, pool, &origins, &HORIZONS),
        )])
        .collect();

    // Timing of one full fit plus a week-long forecast for every account.
    let runs = 200;
    let started = Instant::now();
    for _ in 0..runs {
        let m = PoolModel::fit(&data.accounts, &data.usage, now, pool_params);
        std::hint::black_box(m.forecast(&data.accounts, now, FORECAST_HOURS));
    }
    let pool_us = started.elapsed().as_secs_f64() * 1e6 / f64::from(runs);
    let started = Instant::now();
    for _ in 0..runs {
        let f = Forecaster::fit(&data.accounts, now, params);
        for h in &data.accounts {
            std::hint::black_box(f.forecast(h, now, FORECAST_HOURS));
        }
    }
    let account_us = started.elapsed().as_secs_f64() * 1e6 / f64::from(runs);

    let model = PoolModel::fit(&data.accounts, &data.usage, now, pool_params);
    let forecast = model.forecast(&data.accounts, now, FORECAST_HOURS);
    let per_account = Forecaster::fit(&data.accounts, now, params);

    let accounts_json: Vec<Value> = accounts
        .iter()
        .enumerate()
        .map(|(a, account)| {
            let windows: Vec<Value> = account
                .history
                .windows
                .iter()
                .filter(|w| KINDS.contains(&w.kind))
                .map(|w| {
                    let path = forecast.accounts[a].iter().find(|p| p.kind == w.kind);
                    let own = per_account.forecast(&account.history, now, FORECAST_HOURS);
                    let own_path = own.iter().find(|p| p.kind == w.kind);
                    json!({
                        "kind": kind_name(&w.kind),
                        "actual": w.samples.iter().map(|s| json!([ms(s.at), s.used])).collect::<Vec<_>>(),
                        "forecast": path.map(|p| banded(&p.points, &bands[&kind_name(&w.kind)])).unwrap_or_default(),
                        "account_forecast": own_path.map(|p| plain(&p.points)).unwrap_or_default(),
                        "rate": path.map(|p| json!({ "short": p.rate.short, "long": p.rate.long })),
                        "exhausted_at": path.and_then(|p| p.exhausted_at).map(ms),
                        "next_reset": w.until(now).last().and_then(|s| s.reset_at).map(ms),
                    })
                })
                .collect();
            json!({
                "id": account.id, "label": account.label, "plan": account.plan, "windows": windows,
                "share": { "short": model.shares[a].short, "long": model.shares[a].long },
            })
        })
        .collect();

    let own_paths: Vec<Vec<WindowPath>> = data
        .accounts
        .iter()
        .map(|h| per_account.forecast(h, now, FORECAST_HOURS))
        .collect();
    let report = json!({
        "now": ms(now),
        "params": format!("{pool_params:?}"),
        "origins": origins.len(),
        "demand_origins": demand_origins.len(),
        "requests": requests.count,
        "usage_start": ms(usage_start as f64),
        "matches": requests.matches,
        "tune_ms": tune_ms,
        "pool_us": pool_us,
        "account_us": account_us,
        "profile": model.profile.0,
        "backtest": backtests,
        "accounts": accounts_json,
        "fleet": fleet_json(&data, &forecast.accounts, &own_paths, now, &bands["fleet"]),
        "demand": demand_json(&data.usage, &forecast.demand, now),
        "unserved": forecast.unserved.last().map(|u| u.1).unwrap_or(0.0),
        "unserved_from": forecast.unserved.iter().find(|u| u.1 > 0.0).map(|u| ms(u.0)),
    });
    let html = include_str!("report_template.html").replace("/*DATA*/null", &report.to_string());
    std::fs::write(&args.out, html)?;
    eprintln!(
        "pool fit + 7-day forecast: {pool_us:.0} µs; per-account: {account_us:.0} µs; wrote {}",
        args.out
    );
    Ok(())
}

/// The sum of every account's weekly use: readings on a 15-minute grid, the pool
/// forecast with its band, and the per-account model's forecast.
fn fleet_json(
    data: &Data,
    pool_paths: &[Vec<WindowPath>],
    account_paths: &[Vec<WindowPath>],
    now: f64,
    errors: &[HorizonError],
) -> Value {
    let weekly: Vec<_> = data
        .accounts
        .iter()
        .filter_map(|h| h.window(&WindowKind::Weekly))
        .collect();
    let first = weekly
        .iter()
        .filter_map(|w| w.samples.first())
        .map(|s| s.at)
        .fold(f64::MAX, f64::min);
    let mut actual = Vec::new();
    let mut t = (first * 4.0).ceil() / 4.0;
    while t <= now {
        actual.push(json!([
            ms(t),
            weekly.iter().map(|w| w.used_at(t).unwrap_or(0.0)).sum::<f64>()
        ]));
        t += 0.25;
    }
    let summed = |paths: &[Vec<WindowPath>]| -> Vec<(f64, f64)> {
        let weekly: Vec<&WindowPath> = paths
            .iter()
            .flatten()
            .filter(|p| p.kind == WindowKind::Weekly)
            .collect();
        let Some(grid) = weekly.first() else { return Vec::new() };
        grid.points
            .iter()
            .map(|&(t, _)| (t, weekly.iter().map(|p| backtest::value_at(&p.points, t)).sum()))
            .collect()
    };
    let capacity = weekly.len() as f64 * 100.0;
    let forecast: Vec<Value> = summed(pool_paths)
        .into_iter()
        .map(|(t, used)| {
            let width = band_width(t - now, errors);
            json!([ms(t), used, (used - width).max(0.0), (used + width).min(capacity)])
        })
        .collect();
    json!({ "capacity": capacity, "actual": actual, "forecast": forecast, "account_forecast": plain(&summed(account_paths)) })
}

/// Hourly pool demand for the last three weeks and the forecast, in list-price dollars
/// per hour.
fn demand_json(usage: &UsageGrid, forecast: &[(f64, f64)], now: f64) -> Value {
    let now_hour = now.floor() as i64;
    let actual: Vec<Value> = (now_hour - 21 * 24..now_hour)
        .map(|h| json!([ms(h as f64 + 0.5), usage.pool_at(h)]))
        .collect();
    let hourly =
        |path: &[(f64, f64)]| -> Vec<Value> { path.iter().step_by(4).map(|&(t, d)| json!([ms(t + 0.5), d])).collect() };
    json!({ "actual": actual, "forecast": hourly(forecast) })
}

/// Forecast points with an 80% band from backtest errors at the same distance from
/// the last reset or the start, whichever is nearer.
fn banded(points: &[(f64, f64)], errors: &[HorizonError]) -> Vec<Value> {
    let mut since = points.first().map(|p| p.0).unwrap_or_default();
    let mut prev = f64::MIN;
    points
        .iter()
        .map(|&(t, used)| {
            if used < prev - 0.5 {
                since = t;
            }
            prev = used;
            let width = band_width(t - since, errors);
            json!([ms(t), used, (used - width).max(0.0), (used + width).min(100.0)])
        })
        .collect()
}

fn band_width(h: f64, errors: &[HorizonError]) -> f64 {
    let known: Vec<&HorizonError> = errors.iter().filter(|e| e.n > 0).collect();
    let Some(&last) = known.last() else { return 0.0 };
    if h >= last.horizon_hours {
        return last.p80 * (h / last.horizon_hours).sqrt();
    }
    let mut lo = (0.0, 0.0);
    for e in known {
        if h <= e.horizon_hours {
            let f = (h - lo.0) / (e.horizon_hours - lo.0);
            return lo.1 + f * (e.p80 - lo.1);
        }
        lo = (e.horizon_hours, e.p80);
    }
    last.p80
}

fn plain(points: &[(f64, f64)]) -> Vec<Value> {
    points.iter().map(|(t, u)| json!([ms(*t), u])).collect()
}

fn row(method: &Method, errors: &[HorizonError]) -> Value {
    json!({ "method": method.name(), "errors": errors_json(errors) })
}

fn errors_json(errors: &[HorizonError]) -> Vec<Value> {
    errors
        .iter()
        .map(|e| json!({ "h": e.horizon_hours, "mae": e.mae, "bias": e.bias, "rmse": e.rmse, "p80": e.p80, "n": e.n }))
        .collect()
}

fn kind_name(kind: &WindowKind) -> String {
    match kind {
        WindowKind::FiveHour => "five_hour".into(),
        WindowKind::Weekly => "weekly".into(),
        WindowKind::Other(name) => name.clone(),
    }
}

fn ms(hours: f64) -> i64 {
    (hours * 3_600_000.0).round() as i64
}
