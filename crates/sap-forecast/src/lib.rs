//! Usage forecasting for Sub-Api-Proxy accounts.
//!
//! Projects each account's quota windows (weekly, five-hour, and any other kind) from
//! its observation history. The model is algorithmic and runs in microseconds:
//! - [`history`] turns [`sap_core::quota::QuotaObservation`]s into per-window samples
//!   and hourly consumption, treating drops and moved reset times as resets.
//! - [`model`] learns one time-of-day profile from all accounts, a recency-weighted
//!   rate per account window, and runs them forward through resets.
//! - [`pool`] models all accounts at once: pool demand with an hour-of-week profile,
//!   split between accounts by their router share, converted to each window's percent.
//!   Demand moves to other accounts while one is blocked.
//! - [`backtest`] measures them against persistence and a linear baseline and tunes their
//!   parameters.

pub mod backtest;
pub mod history;
pub mod model;
pub mod pool;

pub use history::{AccountHistory, from_hours, to_hours};
pub use model::{Forecaster, Params, STEP_HOURS, WindowPath};
pub use pool::{PoolForecast, PoolModel, PoolParams, Usage, UsageGrid};
