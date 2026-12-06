//! Rolling-origin backtest: forecast from many past moments using only the data
//! known then, and compare with what each window actually read later.

use sap_core::quota::WindowKind;

use crate::history::{AccountHistory, WindowHistory};
use crate::model::{DailyProfile, Forecaster, Params, Rate, WindowPath, project};
use crate::pool::{PoolModel, PoolParams, UsageGrid, fit_demand};

/// Quota histories and the usage of the same accounts, in the same order.
pub struct Data {
    pub accounts: Vec<AccountHistory>,
    pub usage: UsageGrid,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Method {
    /// Each account on its own.
    Model(Params),
    /// The whole pool, split between accounts.
    Pool(PoolParams),
    /// The window stays where it is, apart from resets.
    Persistence,
    /// The last 24 hours' average rate, with no daily profile.
    Linear24h,
}

impl Method {
    pub fn name(&self) -> String {
        match self {
            Method::Model(p) => format!(
                "model (rate half-lives {}h/{}h, decay {}h, profile prior {}h)",
                p.short_half_life_hours, p.long_half_life_hours, p.decay_hours, p.profile_prior_hours
            ),
            Method::Pool(_) => "pool model".into(),
            Method::Persistence => "persistence".into(),
            Method::Linear24h => "linear 24h".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HorizonError {
    pub horizon_hours: f64,
    /// Mean absolute error in percentage points.
    pub mae: f64,
    /// Mean signed error (forecast minus actual); positive means over-forecasting.
    pub bias: f64,
    /// Root mean squared error, which unlike the MAE is lowest for a forecast of the
    /// mean rather than the median. Quota fills with the mean.
    pub rmse: f64,
    /// 80th percentile of the absolute error, for uncertainty bands.
    pub p80: f64,
    pub n: usize,
}

/// Forecast origins: every `step_hours` from `warmup_hours` after the first reading
/// up to the last reading.
pub fn origins(accounts: &[AccountHistory], warmup_hours: f64, step_hours: f64) -> Vec<f64> {
    let all = accounts.iter().flat_map(|a| &a.windows).flat_map(|w| &w.samples);
    let (first, last) = all.fold((f64::MAX, f64::MIN), |(lo, hi), s| (lo.min(s.at), hi.max(s.at)));
    let mut out = Vec::new();
    let mut t = first + warmup_hours;
    while t < last {
        out.push(t);
        t += step_hours;
    }
    out
}

/// Errors of `method` on each account's window of `kind` at each horizon.
pub fn evaluate(
    data: &Data,
    kind: &WindowKind,
    method: Method,
    origins: &[f64],
    horizons: &[f64],
) -> Vec<HorizonError> {
    let mut errors: Vec<Vec<f64>> = vec![Vec::new(); horizons.len()];
    for &now in origins {
        for (window, path) in forecasts(data, kind, method, now, horizons) {
            let last_seen = window.samples.last().map_or(f64::MIN, |s| s.at);
            for (i, &h) in horizons.iter().enumerate() {
                // Past an account's last reading we cannot tell idle from unobserved.
                let target = now + h;
                if target > last_seen {
                    continue;
                }
                if let Some(actual) = window.used_at(target) {
                    errors[i].push(value_at(&path.points, target) - actual);
                }
            }
        }
    }
    summarize(horizons, errors)
}

/// Errors of `method` on the sum of every account's window of `kind`: the fleet's
/// total use, which the router only moves between accounts.
pub fn evaluate_fleet(
    data: &Data,
    kind: &WindowKind,
    method: Method,
    origins: &[f64],
    horizons: &[f64],
) -> Vec<HorizonError> {
    let last_seen = last_reading(&data.accounts);
    let mut errors: Vec<Vec<f64>> = vec![Vec::new(); horizons.len()];
    for &now in origins {
        let paths = forecasts(data, kind, method, now, horizons);
        for (i, &h) in horizons.iter().enumerate() {
            let target = now + h;
            if target > last_seen {
                continue;
            }
            let (predicted, actual) = paths.iter().fold((0.0, 0.0), |(p, a), (window, path)| {
                (
                    p + value_at(&path.points, target),
                    a + window.used_at(target).unwrap_or(0.0),
                )
            });
            errors[i].push(predicted - actual);
        }
    }
    summarize(horizons, errors)
}

/// Each account's window of `kind` with its forecast from `now`, for accounts that
/// had a reading by then.
fn forecasts<'a>(
    data: &'a Data,
    kind: &WindowKind,
    method: Method,
    now: f64,
    horizons: &[f64],
) -> Vec<(&'a WindowHistory, WindowPath)> {
    let max_horizon = horizons.iter().copied().fold(0.0, f64::max);
    let accounts = &data.accounts;
    let all_paths: Vec<Vec<WindowPath>> = match method {
        Method::Model(params) => {
            let f = Forecaster::fit(accounts, now, params);
            accounts.iter().map(|a| f.forecast(a, now, max_horizon)).collect()
        }
        Method::Pool(params) => {
            PoolModel::fit(accounts, &data.usage, now, params)
                .forecast(accounts, now, max_horizon)
                .accounts
        }
        Method::Persistence | Method::Linear24h => accounts
            .iter()
            .map(|account| {
                project(account, &DailyProfile::flat(), now, max_horizon, |w| {
                    Rate::constant(if method == Method::Linear24h {
                        last_day_rate(w, now)
                    } else {
                        0.0
                    })
                })
            })
            .collect(),
    };
    let mut out = Vec::new();
    for (account, paths) in accounts.iter().zip(all_paths) {
        let Some(window) = account.window(kind) else { continue };
        if window.until(now).is_empty() {
            continue;
        }
        if let Some(path) = paths.into_iter().find(|p| &p.kind == kind) {
            out.push((window, path));
        }
    }
    out
}

fn last_day_rate(window: &WindowHistory, now: f64) -> f64 {
    let known: Vec<f64> = window.hourly_consumption(now, 24).into_iter().flatten().collect();
    if known.is_empty() {
        0.0
    } else {
        known.iter().sum::<f64>() / known.len() as f64
    }
}

/// Errors of pool demand forecasts: the forecast average demand over the next `h`
/// hours minus the actual average, as a percentage of the average hourly demand over
/// all origins. Origins are whole hours, since usage is read on whole hours.
pub fn evaluate_demand(
    usage: &UsageGrid,
    method: DemandMethod,
    origins: &[i64],
    horizons: &[usize],
) -> Vec<HorizonError> {
    let mut errors: Vec<Vec<f64>> = vec![Vec::new(); horizons.len()];
    let max = horizons.iter().copied().max().unwrap_or(0);
    for &now in origins {
        let predicted: Vec<f64> = match method {
            DemandMethod::Pool(params) => {
                let (profile, rate) = fit_demand(usage, now, &params);
                (0..max)
                    .map(|i| rate.at(i as f64 + 0.5) * profile.at(now as f64 + i as f64))
                    .collect()
            }
            DemandMethod::LastDay => {
                let avg = (now - 24..now).map(|h| usage.pool_at(h)).sum::<f64>() / 24.0;
                vec![avg; max]
            }
            DemandMethod::LastWeek => (0..max).map(|i| usage.pool_at(now - 168 + (i as i64 % 168))).collect(),
        };
        for (slot, &h) in horizons.iter().enumerate() {
            if now + h as i64 > usage.end_hour() {
                continue;
            }
            let actual: f64 = (0..h).map(|i| usage.pool_at(now + i as i64)).sum();
            let forecast: f64 = predicted[..h].iter().sum();
            errors[slot].push((forecast - actual) / h as f64);
        }
    }
    let (Some(&from), Some(&to)) = (origins.first(), origins.last()) else {
        return Vec::new();
    };
    let mean = (from..to).map(|h| usage.pool_at(h)).sum::<f64>() / (to - from).max(1) as f64;
    if mean > 0.0 {
        errors.iter_mut().flatten().for_each(|e| *e *= 100.0 / mean);
    }
    summarize(&horizons.iter().map(|&h| h as f64).collect::<Vec<_>>(), errors)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DemandMethod {
    Pool(PoolParams),
    /// The last 24 hours' average.
    LastDay,
    /// The same hours one week earlier.
    LastWeek,
}

fn last_reading(accounts: &[AccountHistory]) -> f64 {
    accounts
        .iter()
        .flat_map(|a| &a.windows)
        .filter_map(|w| w.samples.last())
        .map(|s| s.at)
        .fold(f64::MIN, f64::max)
}

fn summarize(horizons: &[f64], errors: Vec<Vec<f64>>) -> Vec<HorizonError> {
    horizons
        .iter()
        .zip(errors)
        .map(|(&horizon_hours, signed)| {
            let n = signed.len();
            if n == 0 {
                return HorizonError {
                    horizon_hours,
                    mae: f64::NAN,
                    bias: f64::NAN,
                    rmse: f64::NAN,
                    p80: f64::NAN,
                    n,
                };
            }
            let bias = signed.iter().sum::<f64>() / n as f64;
            let rmse = (signed.iter().map(|e| e * e).sum::<f64>() / n as f64).sqrt();
            let mut abs: Vec<f64> = signed.iter().map(|e| e.abs()).collect();
            abs.sort_by(f64::total_cmp);
            let mae = abs.iter().sum::<f64>() / n as f64;
            let p80 = abs[((n as f64 * 0.8) as usize).min(n - 1)];
            HorizonError {
                horizon_hours,
                mae,
                bias,
                rmse,
                p80,
                n,
            }
        })
        .collect()
}

/// The path's value at `t`: the last point at or before it.
pub fn value_at(points: &[(f64, f64)], t: f64) -> f64 {
    let i = points.partition_point(|p| p.0 <= t + 1e-9);
    points[i.saturating_sub(1)].1
}

/// Picks the per-account parameters with the lowest mean MAE over `horizons` for `kind`.
pub fn tune(data: &Data, kind: &WindowKind, origins: &[f64], horizons: &[f64]) -> (Params, f64) {
    let mut best = (Params::default(), f64::INFINITY);
    for short_half_life_hours in [1.0, 2.0, 4.0] {
        for long_half_life_hours in [12.0, 24.0, 48.0, 96.0] {
            for decay_hours in [1.0, 3.0, 6.0, 12.0, 24.0] {
                for profile_prior_hours in [2.0, 8.0, 32.0, f64::INFINITY] {
                    let params = Params {
                        short_half_life_hours,
                        long_half_life_hours,
                        decay_hours,
                        profile_prior_hours,
                    };
                    let score = mean_mae(&evaluate(data, kind, Method::Model(params), origins, horizons));
                    if score < best.1 {
                        best = (params, score);
                    }
                }
            }
        }
    }
    best
}

/// Tunes the pool model in two stages: demand parameters on the usage history (by
/// RMSE, since hourly demand is spiky and the MAE would favour forecasting the
/// median), then
/// share and conversion parameters on the quota readings of `kind`, scored on each
/// account and on the fleet sum together.
pub fn tune_pool(
    data: &Data,
    kind: &WindowKind,
    demand_origins: &[i64],
    demand_horizons: &[usize],
    origins: &[f64],
    horizons: &[f64],
) -> (PoolParams, f64) {
    let mut best = (PoolParams::default(), f64::INFINITY);
    for demand_short_half_life_hours in [1.0, 2.0, 4.0] {
        for demand_long_half_life_hours in [24.0, 48.0, 168.0] {
            for demand_decay_hours in [3.0, 6.0, 12.0, 24.0] {
                for week_prior_hours in [1.0, 4.0, 16.0, f64::INFINITY] {
                    for day_prior_hours in [2.0, 8.0, 32.0] {
                        let params = PoolParams {
                            demand_short_half_life_hours,
                            demand_long_half_life_hours,
                            demand_decay_hours,
                            week_prior_hours,
                            day_prior_hours,
                            ..best.0
                        };
                        let errors =
                            evaluate_demand(&data.usage, DemandMethod::Pool(params), demand_origins, demand_horizons);
                        let score = errors.iter().map(|e| e.rmse).sum::<f64>() / errors.len() as f64;
                        if score < best.1 {
                            best = (params, score);
                        }
                    }
                }
            }
        }
    }
    let demand = best.0;
    let mut best = (demand, f64::INFINITY);
    for share_short_half_life_hours in [1.0, 2.0, 4.0, 8.0] {
        for share_long_half_life_hours in [24.0, 48.0, 96.0, 336.0] {
            for share_decay_hours in [1.0, 3.0, 6.0, 12.0, 24.0] {
                for convert_half_life_hours in [12.0, 48.0, 168.0] {
                    let params = PoolParams {
                        share_short_half_life_hours,
                        share_long_half_life_hours,
                        share_decay_hours,
                        convert_half_life_hours,
                        ..demand
                    };
                    let method = Method::Pool(params);
                    let score = mean_mae(&evaluate(data, kind, method, origins, horizons))
                        + mean_mae(&evaluate_fleet(data, kind, method, origins, horizons))
                            / data.accounts.len().max(1) as f64;
                    if score < best.1 {
                        best = (params, score);
                    }
                }
            }
        }
    }
    best
}

fn mean_mae(errors: &[HorizonError]) -> f64 {
    let known: Vec<f64> = errors.iter().map(|e| e.mae).filter(|m| m.is_finite()).collect();
    known.iter().sum::<f64>() / known.len().max(1) as f64
}
