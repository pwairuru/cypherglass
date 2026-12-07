//! Scheduler job table and dispatch skeleton.
//!
//! Full per-job bodies land in Tasks 5–6; this module wires the schedule
//! table plus the unknown-name arm so the shape is pinned early.

use crate::ch::Ch;
use crate::endpoints::Endpoints;
use chrono::NaiveDate;
use std::fmt;

/// Every ingest job and its cadence in seconds.
pub const JOBS: &[(&str, u64)] = &[
    ("price-hourly", 3600),
    ("funding", 3600),
    ("fear-greed", 86400),
    ("cross-asset", 86400),
    ("cohorts", 86400),
    ("sweeper", 86400),
    ("address-usd", 86400),
    ("macro", 86400),
    ("etf-flows", 86400),
    ("lightning", 86400),
];

/// Outcome of a completed job run.
#[derive(Debug)]
pub struct JobOutcome {
    /// Rows inserted into ClickHouse.
    pub inserted: usize,
    /// Why the job did nothing, when it skipped its work.
    pub skipped: Option<String>,
}

/// How a job run can fail.
#[derive(Debug)]
pub enum JobError {
    /// Upstream HTTP fetch failed.
    Http(String),
    /// ClickHouse query failed.
    ClickHouse(String),
    /// Unknown job name or bad configuration.
    Config(String),
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(msg) => write!(f, "http: {}", msg),
            Self::ClickHouse(msg) => write!(f, "clickhouse: {}", msg),
            Self::Config(msg) => write!(f, "config: {}", msg),
        }
    }
}

/// Shared context handed to every job run.
pub struct JobCtx<C> {
    /// ClickHouse backend.
    pub ch: C,
    /// Shared HTTP client.
    pub http: reqwest::Client,
    /// Upstream base URLs.
    pub endpoints: Endpoints,
}

impl<C: Ch> JobCtx<C> {
    /// Execute raw SQL, mapping backend failures to [`JobError::ClickHouse`].
    pub async fn execute(&self, sql: &str) -> Result<(), JobError> {
        self.ch.execute(sql).await.map_err(JobError::ClickHouse)
    }
}

/// Run one job by name.
///
/// HTTP jobs (`price-hourly`, `funding`, `fear-greed`, `cross-asset`),
/// keyed jobs (`macro`, `etf-flows`, `lightning`), day jobs (`cohorts`,
/// `address-usd`), and the `sweeper` run are wired to their bodies.
pub async fn run_job<C: Ch>(
    name: &str,
    ctx: &JobCtx<C>,
    day: Option<NaiveDate>,
) -> Result<JobOutcome, JobError> {
    match name {
        "price-hourly" => crate::jobs::price::poll_price_hourly(ctx).await,
        "funding" => crate::jobs::external::poll_funding(ctx).await,
        "fear-greed" => crate::jobs::external::poll_fear_greed(ctx).await,
        "cross-asset" => crate::jobs::external::poll_cross_asset(ctx).await,
        "macro" => crate::jobs::external::poll_macro(ctx).await,
        "etf-flows" => crate::jobs::external::poll_etf_flows(ctx).await,
        "lightning" => crate::jobs::external::poll_lightning(ctx).await,
        "cohorts" => crate::jobs::cohorts::poll_cohorts(ctx, day).await,
        "address-usd" => crate::jobs::cohorts::poll_address_usd(ctx, day).await,
        "sweeper" => crate::jobs::cohorts::poll_sweeper(ctx).await,
        _ => Err(JobError::Config(format!("unknown job: {}", name))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeCh {
        execute_err: Option<String>,
    }

    impl Ch for FakeCh {
        async fn query(
            &self,
            _sql: &str,
            _params: &[(&str, &str)],
        ) -> Result<Vec<Vec<serde_json::Value>>, String> {
            Ok(vec![])
        }

        async fn execute(&self, _sql: &str) -> Result<(), String> {
            match &self.execute_err {
                Some(err) => Err(err.clone()),
                None => Ok(()),
            }
        }

        async fn insert(
            &self,
            _table: &str,
            _columns: &[&str],
            _rows: &[Vec<serde_json::Value>],
        ) -> Result<(), String> {
            Ok(())
        }
    }

    fn test_ctx(execute_err: Option<String>) -> JobCtx<FakeCh> {
        JobCtx {
            ch: FakeCh { execute_err },
            http: reqwest::Client::new(),
            endpoints: Endpoints::from_env(),
        }
    }

    #[test]
    fn schedule_table_has_expected_jobs_and_intervals() {
        let expected: &[(&str, u64)] = &[
            ("price-hourly", 3600),
            ("funding", 3600),
            ("fear-greed", 86400),
            ("cross-asset", 86400),
            ("cohorts", 86400),
            ("sweeper", 86400),
            ("address-usd", 86400),
            ("macro", 86400),
            ("etf-flows", 86400),
            ("lightning", 86400),
        ];
        assert_eq!(JOBS, expected);
    }

    #[tokio::test]
    async fn unknown_job_name_returns_config_error_naming_job() {
        let ctx = test_ctx(None);
        let err = run_job("bogus", &ctx, None).await.unwrap_err();
        match err {
            JobError::Config(msg) => assert!(
                msg.contains("bogus"),
                "config error should name the job, got: {}",
                msg
            ),
            other => panic!("expected Config error, got: {}", other),
        }
    }

    #[tokio::test]
    async fn clickhouse_execute_errors_map_to_job_error() {
        let ctx = test_ctx(Some("down".to_string()));
        let err = ctx.execute("SELECT 1").await.unwrap_err();
        match err {
            JobError::ClickHouse(msg) => assert!(
                msg.contains("down"),
                "clickhouse error should propagate, got: {}",
                msg
            ),
            other => panic!("expected ClickHouse error, got: {}", other),
        }
    }
}
