//! Upstream base URLs for scheduler ingest jobs.
//!
//! Every field is overridable via its `SCHED_*` environment variable so tests
//! and staging can point at mocks. Defaults target the public APIs.

use std::env;

fn var_or(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Upstream base URLs for scheduler ingest jobs.
pub struct Endpoints {
    /// Binance spot REST base URL.
    pub binance_spot: String,
    /// Binance futures REST base URL.
    pub binance_fapi: String,
    /// Kraken REST base URL.
    pub kraken: String,
    /// Fear & Greed index API base URL.
    pub fng: String,
    /// CoinGecko API base URL.
    pub coingecko: String,
    /// FRED API base URL.
    pub fred: String,
    /// Lightning `1ml.com` API base URL.
    pub one_ml: String,
}

impl Endpoints {
    /// Read endpoint URLs from the environment, falling back to defaults.
    pub fn from_env() -> Self {
        Self {
            binance_spot: var_or("SCHED_BINANCE_SPOT_URL", "https://api.binance.us"),
            binance_fapi: var_or("SCHED_BINANCE_FAPI_URL", "https://api.fapi.binance.com"),
            kraken: var_or("SCHED_KRAKEN_URL", "https://api.kraken.com"),
            fng: var_or("SCHED_FNG_URL", "https://api.alternative.me"),
            coingecko: var_or("SCHED_COINGECKO_URL", "https://api.coingecko.com"),
            fred: var_or("SCHED_FRED_URL", "https://api.stlouisfed.org"),
            one_ml: var_or("SCHED_ONE_ML_URL", "https://api.1ml.com"),
        }
    }
}
