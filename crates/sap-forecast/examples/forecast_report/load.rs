//! Reads quota readings and account names from a state database, and request usage
//! from `usage-history.jsonl` files, priced at list rates.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::BufRead;

use rusqlite::{Connection, OpenFlags};
use sap_core::quota::QuotaObservation;
use sap_forecast::Usage;
use sap_forecast::history::AccountHistory;
use serde::Deserialize;
use serde_json::Value;

pub struct Account {
    pub id: String,
    pub label: String,
    pub plan: String,
    pub history: AccountHistory,
}

type Error = Box<dyn std::error::Error>;

pub fn accounts(conn: &Connection) -> Result<Vec<Account>, Error> {
    let mut by_account: BTreeMap<String, Vec<QuotaObservation>> = BTreeMap::new();
    let mut stmt = conn.prepare("SELECT account, value FROM quota_observations ORDER BY at_ms")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (account, value) = row?;
        by_account
            .entry(account)
            .or_default()
            .push(serde_json::from_str(&value)?);
    }
    let mut meta: BTreeMap<String, Value> = BTreeMap::new();
    let mut stmt = conn.prepare("SELECT key, value FROM accounts")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (key, value) = row?;
        meta.insert(key, serde_json::from_str(&value)?);
    }
    Ok(by_account
        .into_iter()
        .map(|(id, observations)| {
            let m = meta.get(&id);
            let text = |k: &str| m.and_then(|m| m[k].as_str()).unwrap_or_default().to_string();
            let label = Some(text("label"))
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| id.clone());
            Account {
                history: AccountHistory::from_observations(&observations),
                label,
                plan: text("plan"),
                id,
            }
        })
        .collect())
}

pub fn open(db: &str) -> Result<Connection, Error> {
    Ok(Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
}

#[derive(Deserialize)]
struct Request {
    t: i64,
    id: String,
    p: String,
    m: String,
    #[serde(default)]
    i: f64,
    #[serde(default)]
    r: f64,
    #[serde(default)]
    w: f64,
    #[serde(default)]
    o: f64,
    #[serde(default)]
    a: Option<String>,
}

#[derive(Deserialize, Clone, Copy)]
struct Price {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
}

/// Usage per account (in `accounts` order) and usage tied to no account, in list-price
/// dollars, plus a description of how credentials were matched.
pub struct Requests {
    pub per_account: Vec<Vec<Usage>>,
    pub unassigned: Vec<Usage>,
    pub matches: Vec<String>,
    pub count: usize,
}

/// Reads every log, drops duplicate request ids, prices each request, and matches
/// each log credential to the account whose recorded output tokens track it best.
pub fn requests(
    conn: &Connection,
    accounts: &[Account],
    logs: &[String],
    pricing: Option<&str>,
) -> Result<Requests, Error> {
    let prices: HashMap<String, Price> = match pricing {
        Some(path) => {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
            serde_json::from_value(v["rates"].clone())?
        }
        None => HashMap::new(),
    };
    // Unknown models are priced like the provider's main model, so tokens still count.
    let fallback = |provider: &str| match provider {
        "codex" => prices.get("gpt-5-4"),
        _ => prices.get("claude-opus-5-5"),
    };
    let unit = Price {
        input: 1e-6,
        output: 1e-6,
        cache_read: 1e-6,
        cache_write: 1e-6,
    };

    let mut seen = HashSet::new();
    let mut by_credential: HashMap<(String, String), Vec<(Usage, f64)>> = HashMap::new();
    let mut unassigned = Vec::new();
    for path in logs {
        let file = std::io::BufReader::new(std::fs::File::open(path)?);
        for line in file.lines() {
            let Ok(req) = serde_json::from_str::<Request>(&line?) else {
                continue;
            };
            if !seen.insert(req.id.clone()) {
                continue;
            }
            let price = prices.get(&req.m).or_else(|| fallback(&req.p)).copied().unwrap_or(unit);
            let cost =
                req.i * price.input + req.r * price.cache_read + req.w * price.cache_write + req.o * price.output;
            let usage = Usage {
                at: req.t as f64 / 3_600_000.0,
                amount: cost,
            };
            match req.a.filter(|a| !a.is_empty()) {
                Some(a) => by_credential.entry((req.p, a)).or_default().push((usage, req.o)),
                None => unassigned.push(usage),
            }
        }
    }

    // Output tokens per hour for each account, from the store's usage buckets.
    let mut tokens: Vec<HashMap<i64, f64>> = vec![HashMap::new(); accounts.len()];
    let index: HashMap<&str, usize> = accounts.iter().enumerate().map(|(i, a)| (a.id.as_str(), i)).collect();
    let mut stmt = conn.prepare("SELECT account, at_ms, value FROM usage_buckets")?;
    for row in stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
    })? {
        let (account, at_ms, value) = row?;
        let Some(&i) = index.get(account.as_str()) else {
            continue;
        };
        let v: Value = serde_json::from_str(&value)?;
        *tokens[i].entry(at_ms.div_euclid(3_600_000)).or_default() +=
            v["delta"]["output_tokens"].as_f64().unwrap_or(0.0);
    }

    // Compare every pair over the same hours: all the hours the store has buckets for.
    let hours = tokens.iter().flat_map(|t| t.keys().copied());
    let span = hours.fold((i64::MAX, i64::MIN), |(lo, hi), h| (lo.min(h), hi.max(h)));
    let mut per_account = vec![Vec::new(); accounts.len()];
    let mut matches = Vec::new();
    let mut credentials: Vec<_> = by_credential.into_iter().collect();
    credentials.sort_by(|a, b| a.0.cmp(&b.0));
    for ((provider, credential), records) in credentials {
        let mut hourly: HashMap<i64, f64> = HashMap::new();
        for (u, out) in &records {
            *hourly.entry(u.at.floor() as i64).or_default() += out;
        }
        let best = accounts
            .iter()
            .enumerate()
            .filter(|(_, a)| a.id.starts_with(&format!("{provider}:")))
            .map(|(i, _)| (i, correlation(&hourly, &tokens[i], span)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        match best.filter(|(_, r)| *r > 0.3) {
            Some((i, r)) => {
                matches.push(format!(
                    "{provider} {credential} → {} (r = {r:.2}, {} requests)",
                    accounts[i].label,
                    records.len()
                ));
                per_account[i].extend(records.into_iter().map(|(u, _)| u));
            }
            None => {
                matches.push(format!(
                    "{provider} {credential} → no account ({} requests)",
                    records.len()
                ));
                unassigned.extend(records.into_iter().map(|(u, _)| u));
            }
        }
    }
    Ok(Requests {
        per_account,
        unassigned,
        matches,
        count: seen.len(),
    })
}

/// Pearson correlation of hourly output tokens over the hours `first..=last`.
fn correlation(log: &HashMap<i64, f64>, store: &HashMap<i64, f64>, (first, last): (i64, i64)) -> f64 {
    if first > last {
        return 0.0;
    }
    let pairs: Vec<(f64, f64)> = (first..=last)
        .map(|h| {
            (
                log.get(&h).copied().unwrap_or(0.0),
                store.get(&h).copied().unwrap_or(0.0),
            )
        })
        .collect();
    let n = pairs.len() as f64;
    let (mx, my) = (
        pairs.iter().map(|p| p.0).sum::<f64>() / n,
        pairs.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in pairs {
        sxy += (x - mx) * (y - my);
        sxx += (x - mx).powi(2);
        syy += (y - my).powi(2);
    }
    if sxx > 0.0 && syy > 0.0 {
        sxy / (sxx * syy).sqrt()
    } else {
        0.0
    }
}
