//! The pool model: forecasts the demand of all accounts together, splits it between
//! accounts the way the router has been splitting it, and turns each account's share
//! into quota percent.
//!
//! - Demand: hourly usage summed over every account (any unit, such as list-price
//!   dollars), shaped by an hour-of-week profile and a level that starts at the
//!   recent pace and relaxes toward the long-run pace.
//! - Shares: each account's part of the demand, also moving from its recent value to
//!   its long-run value. While an account is blocked (any window full) its share goes
//!   to the accounts still available; demand nobody can take is reported as unserved.
//! - Conversion: percent of each window per unit of usage, learned per account from
//!   hours where both quota readings and usage were recorded.
//!
//! Usage is read on whole hours, so the model sees usage up to the last whole hour
//! before `now` and quota readings up to `now`.

use crate::history::AccountHistory;
use crate::model::{AccountRun, LOOKBACK_HOURS, Rate, STEP_HOURS, WindowPath, steps};

/// How far back the hour-of-week profile looks.
const PROFILE_HOURS: usize = 8 * 7 * 24;
const WEEK: usize = 168;

/// One usage record of one account.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub at: f64,
    pub amount: f64,
}

/// Hourly usage per account on a whole-hour grid. Hours outside the records are zero.
#[derive(Debug, Clone)]
pub struct UsageGrid {
    start: i64,
    accounts: Vec<Vec<f64>>,
    pool: Vec<f64>,
}

impl UsageGrid {
    /// `per_account[i]` holds the usage of the account at index `i` of the quota
    /// histories passed to the model. `unassigned` is pool usage that cannot be tied
    /// to an account; it counts toward demand but toward no account's share.
    pub fn new(per_account: &[Vec<Usage>], unassigned: &[Usage]) -> Self {
        let hours = per_account
            .iter()
            .flatten()
            .chain(unassigned)
            .map(|u| u.at.floor() as i64);
        let (start, end) = hours.fold((i64::MAX, i64::MIN), |(lo, hi), h| (lo.min(h), hi.max(h)));
        if start > end {
            return Self {
                start: 0,
                accounts: vec![Vec::new(); per_account.len()],
                pool: Vec::new(),
            };
        }
        let len = (end - start + 1) as usize;
        let mut accounts = vec![vec![0.0; len]; per_account.len()];
        let mut pool = vec![0.0; len];
        for (series, records) in accounts.iter_mut().zip(per_account) {
            for u in records {
                let i = (u.at.floor() as i64 - start) as usize;
                series[i] += u.amount;
                pool[i] += u.amount;
            }
        }
        for u in unassigned {
            pool[(u.at.floor() as i64 - start) as usize] += u.amount;
        }
        Self { start, accounts, pool }
    }

    pub fn first_hour(&self) -> Option<f64> {
        (!self.pool.is_empty()).then_some(self.start as f64)
    }

    /// The hour after the last recorded usage.
    pub fn end_hour(&self) -> i64 {
        self.start + self.pool.len() as i64
    }

    fn get(series: &[f64], start: i64, hour: i64) -> f64 {
        usize::try_from(hour - start)
            .ok()
            .and_then(|i| series.get(i))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn pool_at(&self, hour: i64) -> f64 {
        Self::get(&self.pool, self.start, hour)
    }

    pub fn account_at(&self, account: usize, hour: i64) -> f64 {
        self.accounts
            .get(account)
            .map_or(0.0, |s| Self::get(s, self.start, hour))
    }

    /// Whole hours before `now_hour` that the grid covers, newest first, at most `n`.
    fn hours_before(&self, now_hour: i64, n: usize) -> impl Iterator<Item = (usize, i64)> {
        let first = self.start;
        (0..n)
            .map(move |i| (i, now_hour - 1 - i as i64))
            .take_while(move |&(_, h)| h >= first)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolParams {
    pub demand_short_half_life_hours: f64,
    pub demand_long_half_life_hours: f64,
    pub demand_decay_hours: f64,
    /// Pseudo-hours of the hour-of-day value mixed into each hour of the week;
    /// `f64::INFINITY` keeps only the daily cycle.
    pub week_prior_hours: f64,
    /// Pseudo-hours of flat demand mixed into each hour of the day.
    pub day_prior_hours: f64,
    pub share_short_half_life_hours: f64,
    pub share_long_half_life_hours: f64,
    pub share_decay_hours: f64,
    /// Half-life of the usage-to-percent conversion.
    pub convert_half_life_hours: f64,
}

impl Default for PoolParams {
    /// Chosen by `backtest::tune_pool` on six weeks of usage and three days of quota
    /// readings. Weekdays did not differ enough for an hour-of-week profile to help.
    fn default() -> Self {
        Self {
            demand_short_half_life_hours: 4.0,
            demand_long_half_life_hours: 48.0,
            demand_decay_hours: 6.0,
            week_prior_hours: f64::INFINITY,
            day_prior_hours: 8.0,
            share_short_half_life_hours: 2.0,
            share_long_half_life_hours: 24.0,
            share_decay_hours: 3.0,
            convert_half_life_hours: 12.0,
        }
    }
}

/// Relative pool demand per UTC hour of the week; averages 1.
#[derive(Debug, Clone, PartialEq)]
pub struct WeekProfile(pub Vec<f64>);

impl WeekProfile {
    pub fn fit(usage: &UsageGrid, now_hour: i64, week_prior: f64, day_prior: f64) -> Self {
        let (mut week_sum, mut week_n) = (vec![0.0; WEEK], vec![0.0; WEEK]);
        let (mut day_sum, mut day_n) = ([0.0; 24], [0.0; 24]);
        for (_, h) in usage.hours_before(now_hour, PROFILE_HOURS) {
            let d = usage.pool_at(h);
            let w = hour_of_week(h as f64);
            week_sum[w] += d;
            week_n[w] += 1.0;
            day_sum[w % 24] += d;
            day_n[w % 24] += 1.0;
        }
        let mean = day_sum.iter().sum::<f64>() / day_n.iter().sum::<f64>().max(1.0);
        if mean <= 0.0 {
            return Self(vec![1.0; WEEK]);
        }
        let day: Vec<f64> = (0..24)
            .map(|h| (day_sum[h] + day_prior * mean) / ((day_n[h] + day_prior) * mean))
            .collect();
        let week: Vec<f64> = (0..WEEK)
            .map(|w| match week_prior.is_finite() {
                true => (week_sum[w] + week_prior * mean * day[w % 24]) / ((week_n[w] + week_prior) * mean),
                false => day[w % 24],
            })
            .collect();
        let avg = week.iter().sum::<f64>() / WEEK as f64;
        Self(week.into_iter().map(|v| v / avg).collect())
    }

    pub fn at(&self, t: f64) -> f64 {
        self.0[hour_of_week(t)]
    }
}

/// Hour 0 is Thursday 00:00 UTC, the Unix epoch's weekday.
fn hour_of_week(t: f64) -> usize {
    (t.floor() as i64).rem_euclid(WEEK as i64) as usize
}

fn weight(age_hours: f64, half_life: f64) -> f64 {
    0.5f64.powf(age_hours / half_life)
}

/// The hour-of-week profile and the deseasonalized pool demand per hour, from usage
/// in whole hours before `now_hour`.
pub fn fit_demand(usage: &UsageGrid, now_hour: i64, params: &PoolParams) -> (WeekProfile, Rate) {
    let profile = WeekProfile::fit(usage, now_hour, params.week_prior_hours, params.day_prior_hours);
    let level = |half_life: f64| {
        let (mut used, mut expected) = (0.0, 0.0);
        for (i, h) in usage.hours_before(now_hour, PROFILE_HOURS) {
            let w = weight(i as f64 + 0.5, half_life);
            used += w * usage.pool_at(h);
            expected += w * profile.at(h as f64);
        }
        if expected > 0.0 { used / expected } else { 0.0 }
    };
    let demand = Rate {
        short: level(params.demand_short_half_life_hours),
        long: level(params.demand_long_half_life_hours),
        decay_hours: params.demand_decay_hours,
    };
    (profile, demand)
}

/// The pool model fitted at one moment.
#[derive(Debug, Clone)]
pub struct PoolModel {
    pub params: PoolParams,
    pub profile: WeekProfile,
    /// Pool usage per hour at the profile average.
    pub demand: Rate,
    /// Each account's share of the pool.
    pub shares: Vec<Rate>,
    /// Percent of each window (in the account's window order) per unit of usage.
    pub convert: Vec<Vec<Option<f64>>>,
}

/// Projected pool demand and how each account takes it.
#[derive(Debug, Clone)]
pub struct PoolForecast {
    /// `(hours, usage per hour)` at each step.
    pub demand: Vec<(f64, f64)>,
    /// `(hours, total demand no account could take so far)`.
    pub unserved: Vec<(f64, f64)>,
    pub accounts: Vec<Vec<WindowPath>>,
}

impl PoolModel {
    pub fn fit(accounts: &[AccountHistory], usage: &UsageGrid, now: f64, params: PoolParams) -> Self {
        let now_hour = now.floor() as i64;
        let (profile, demand) = fit_demand(usage, now_hour, &params);

        let share = |account: usize, half_life: f64| {
            let (mut mine, mut all) = (0.0, 0.0);
            for (i, h) in usage.hours_before(now_hour, LOOKBACK_HOURS) {
                let w = weight(i as f64 + 0.5, half_life);
                mine += w * usage.account_at(account, h);
                all += w * usage.pool_at(h);
            }
            if all > 0.0 { mine / all } else { 0.0 }
        };
        let shares = (0..accounts.len())
            .map(|a| Rate {
                short: share(a, params.share_short_half_life_hours),
                long: share(a, params.share_long_half_life_hours),
                decay_hours: params.share_decay_hours,
            })
            .collect();

        let convert = accounts
            .iter()
            .enumerate()
            .map(|(a, account)| {
                account
                    .windows
                    .iter()
                    .map(|window| {
                        let (mut used, mut spent) = (0.0, 0.0);
                        let bins = window.hourly_consumption(now_hour as f64, LOOKBACK_HOURS);
                        for (i, bin) in bins.into_iter().enumerate() {
                            if let Some(c) = bin {
                                let w = weight(i as f64 + 0.5, params.convert_half_life_hours);
                                used += w * c;
                                spent += w * usage.account_at(a, now_hour - 1 - i as i64);
                            }
                        }
                        (spent > 0.0).then(|| used / spent)
                    })
                    .collect()
            })
            .collect();
        Self {
            params,
            profile,
            demand,
            shares,
            convert,
        }
    }

    pub fn forecast(&self, accounts: &[AccountHistory], now: f64, horizon_hours: f64) -> PoolForecast {
        let mut runs: Vec<AccountRun> = accounts
            .iter()
            .enumerate()
            .map(|(a, account)| {
                let mut run = AccountRun::start(account, now, |_| Rate::constant(0.0));
                // Report each window's pace at average pool demand, in percent per hour.
                for (path, k) in run.paths.iter_mut().zip(self.window_convert(a, account, now)) {
                    let k = k.unwrap_or(0.0);
                    path.rate = Rate {
                        short: self.demand.long * self.shares[a].short * k,
                        long: self.demand.long * self.shares[a].long * k,
                        decay_hours: self.shares[a].decay_hours,
                    };
                }
                run
            })
            .collect();
        let converts: Vec<Vec<f64>> = accounts
            .iter()
            .enumerate()
            .map(|(a, account)| {
                self.window_convert(a, account, now)
                    .into_iter()
                    .map(|k| k.unwrap_or(0.0))
                    .collect()
            })
            .collect();
        // Accounts that can take overflow when every account with a share is blocked.
        let usable: Vec<bool> = converts.iter().map(|k| k.iter().any(|&k| k > 0.0)).collect();

        let mut demand_path = Vec::new();
        let mut unserved_path = vec![(now, 0.0)];
        let mut unserved = 0.0;
        for step in 0..steps(horizon_hours) {
            let t = now + step as f64 * STEP_HOURS;
            let next = t + STEP_HOURS;
            let per_hour = self.demand.at(t - now) * self.profile.at(t + STEP_HOURS / 2.0);
            demand_path.push((t, per_hour));
            let demand = per_hour * STEP_HOURS;

            let mut weights: Vec<f64> = runs
                .iter()
                .zip(&self.shares)
                .map(|(run, share)| if run.blocked() { 0.0 } else { share.at(t - now).max(0.0) })
                .collect();
            if weights.iter().sum::<f64>() <= 0.0 {
                weights = runs
                    .iter()
                    .zip(&usable)
                    .map(|(run, &u)| if u && !run.blocked() { 1.0 } else { 0.0 })
                    .collect();
            }
            let total: f64 = weights.iter().sum();
            if total <= 0.0 {
                unserved += demand;
            }
            for ((run, w), k) in runs.iter_mut().zip(&weights).zip(&converts) {
                let taken = if total > 0.0 { demand * w / total } else { 0.0 };
                run.step(next, |i| taken * k[i]);
            }
            unserved_path.push((next, unserved));
        }
        PoolForecast {
            demand: demand_path,
            unserved: unserved_path,
            accounts: runs.into_iter().map(|r| r.paths).collect(),
        }
    }

    /// Conversions for the windows `AccountRun::start` keeps: those with a reading by
    /// `now`, in the account's window order.
    fn window_convert(&self, a: usize, account: &AccountHistory, now: f64) -> Vec<Option<f64>> {
        account
            .windows
            .iter()
            .zip(&self.convert[a])
            .filter(|(w, _)| !w.until(now).is_empty())
            .map(|(_, k)| *k)
            .collect()
    }
}
