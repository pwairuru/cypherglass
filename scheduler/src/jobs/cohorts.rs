//! Day-granular jobs and the sweeper run, mirroring the legacy Python worker
//! (`backend/app/workers/external.py`): address cohorts snapshot,
//! USD cohorts, and the spent-repair + address-index rebuild.

use crate::ch::Ch;
use crate::jobs::sweeper::{
    COHORTS_SQL, SPENT_BACKFILL_SQL, SWEEPER_SQL, UNFLAGGED_COUNT_SQL, USD_COHORTS_SQL,
};
use crate::schedule::{JobCtx, JobError, JobOutcome};
use chrono::NaiveDate;
use serde_json::Value;

/// The given UTC day, defaulting to today, as `YYYY-MM-DD`.
fn day_string(day: Option<NaiveDate>) -> String {
    match day {
        Some(d) => d.format("%Y-%m-%d").to_string(),
        None => chrono::Utc::now()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string(),
    }
}

/// Substitute the `{day:Date}` ClickHouse parameter with the quoted day
/// before sending: `ChClient` takes `param_` URL args, so substitution
/// happens in Rust.
fn with_day(sql: &str, day: &str) -> String {
    sql.replace("{day:Date}", &format!("'{day}'"))
}

/// UTC-naive `updated_at` (`YYYY-MM-DD HH:MM:SS`, as in legacy `_now_utc`).
fn now_updated_at() -> String {
    chrono::Utc::now()
        .naive_utc()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// First cell of the first row as a count; anything else is zero.
fn count_first(rows: &[Vec<Value>]) -> u64 {
    rows.first()
        .and_then(|r| r.first())
        .and_then(|v| match v {
            Value::Number(n) => n
                .as_u64()
                .or_else(|| n.as_i64().and_then(|i| u64::try_from(i).ok()))
                .or_else(|| n.as_f64().map(|f| f as u64)),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .unwrap_or(0)
}

/// A JSON integer cell; floats truncate, strings parse, else `None`.
fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Snapshot address cohorts into `marts.address_cohorts_daily`.
///
/// Skips while the sweeper has not populated `bitcoin.addresses_v2`.
pub async fn poll_cohorts<C: Ch>(
    ctx: &JobCtx<C>,
    day: Option<NaiveDate>,
) -> Result<JobOutcome, JobError> {
    let rows = ctx
        .ch
        .query("SELECT count() FROM bitcoin.addresses_v2", &[])
        .await
        .map_err(JobError::ClickHouse)?;
    if count_first(&rows) == 0 {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("addresses_v2 empty (sweeper has not run)".to_string()),
        });
    }
    let day_str = day_string(day);
    let rows = ctx
        .ch
        .query(&with_day(COHORTS_SQL, &day_str), &[])
        .await
        .map_err(JobError::ClickHouse)?;
    let now = now_updated_at();
    let mut out = Vec::new();
    for r in &rows {
        let (Some(d), Some(new), Some(b1), Some(b10), Some(b100), Some(b1000)) = (
            r.first().and_then(Value::as_str),
            r.get(1).and_then(as_i64),
            r.get(2).and_then(as_i64),
            r.get(3).and_then(as_i64),
            r.get(4).and_then(as_i64),
            r.get(5).and_then(as_i64),
        ) else {
            continue;
        };
        out.push(vec![
            Value::from(d),
            Value::from(new),
            Value::from(b1),
            Value::from(b10),
            Value::from(b100),
            Value::from(b1000),
            Value::from(now.clone()),
        ]);
    }
    if out.is_empty() {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("no rows from upstream".to_string()),
        });
    }
    ctx.ch
        .insert(
            "marts.address_cohorts_daily",
            &[
                "day",
                "new_addresses",
                "gt_1_btc",
                "gt_10_btc",
                "gt_100_btc",
                "gt_1000_btc",
                "updated_at",
            ],
            &out,
        )
        .await
        .map_err(JobError::ClickHouse)?;
    Ok(JobOutcome {
        inserted: out.len(),
        skipped: None,
    })
}

/// USD cohorts + share of addresses in profit → `marts.address_usd_daily`.
///
/// Skips on empty `outputs_v2` and on days without a BTCUSDT close.
pub async fn poll_address_usd<C: Ch>(
    ctx: &JobCtx<C>,
    day: Option<NaiveDate>,
) -> Result<JobOutcome, JobError> {
    let rows = ctx
        .ch
        .query("SELECT count() FROM bitcoin.outputs_v2", &[])
        .await
        .map_err(JobError::ClickHouse)?;
    if count_first(&rows) == 0 {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("outputs_v2 empty".to_string()),
        });
    }
    let day_str = day_string(day);
    let price_sql = with_day(
        "SELECT close FROM bitcoin.price_ohlc_daily WHERE day = {day:Date} \
         AND symbol = 'BTCUSDT' LIMIT 1",
        &day_str,
    );
    let px = ctx
        .ch
        .query(&price_sql, &[])
        .await
        .map_err(JobError::ClickHouse)?;
    let has_close = px
        .first()
        .and_then(|r| r.first())
        .map(|v| !v.is_null())
        .unwrap_or(false);
    if !has_close {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some(format!("no BTCUSDT close for {day_str}")),
        });
    }
    ctx.ch
        .execute(&with_day(USD_COHORTS_SQL, &day_str))
        .await
        .map_err(JobError::ClickHouse)?;
    // The `INSERT ... SELECT` writes exactly one mart row for the day, but
    // `execute` reports no count: report 1 so central `inserted or skipped`
    // logging distinguishes a successful run from a no-op skip.
    Ok(JobOutcome {
        inserted: 1,
        skipped: None,
    })
}

/// Backfill spent flags from `inputs_v2`, rebuild `bitcoin.addresses_v2`.
///
/// Order is count → optional backfill → sweeper → `uniqExact`, as in legacy
/// `poll_address_sweeper`. `inserted` reports indexed addresses.
pub async fn poll_sweeper<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let rows = ctx
        .ch
        .query("SELECT count() FROM bitcoin.outputs_v2", &[])
        .await
        .map_err(JobError::ClickHouse)?;
    if count_first(&rows) == 0 {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("outputs_v2 empty".to_string()),
        });
    }
    let unflagged = ctx
        .ch
        .query(UNFLAGGED_COUNT_SQL, &[])
        .await
        .map_err(JobError::ClickHouse)?;
    let mut repaired = 0;
    if count_first(&unflagged) > 0 {
        ctx.ch
            .execute(SPENT_BACKFILL_SQL)
            .await
            .map_err(JobError::ClickHouse)?;
        repaired = count_first(&unflagged);
    }
    ctx.ch
        .execute(SWEEPER_SQL)
        .await
        .map_err(JobError::ClickHouse)?;
    let addrs = ctx
        .ch
        .query("SELECT uniqExact(address) FROM bitcoin.addresses_v2", &[])
        .await
        .map_err(JobError::ClickHouse)?;
    let indexed = count_first(&addrs);
    tracing::info!(addresses = indexed, repaired, "sweeper done");
    Ok(JobOutcome {
        inserted: indexed as usize,
        skipped: None,
    })
}

#[cfg(test)]
mod tests {
    use super::{poll_address_usd, poll_cohorts, poll_sweeper};
    use crate::endpoints::Endpoints;
    use crate::jobs::sweeper::{SPENT_BACKFILL_SQL, SWEEPER_SQL};
    use crate::jobs::test_support::FakeCh;
    use crate::schedule::{JobCtx, JobError};
    use serde_json::Value;

    fn ctx_for(ch: FakeCh) -> JobCtx<FakeCh> {
        JobCtx {
            ch,
            http: crate::jobs::http::http_client(),
            endpoints: Endpoints::from_env(),
        }
    }

    #[tokio::test]
    async fn cohorts_empty_index_skips_without_insert() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(0)]]);
        let ctx = ctx_for(ch);

        let outcome = poll_cohorts(&ctx, None).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("addresses_v2"),
            "skip must name the table, got: {:?}",
            outcome.skipped
        );
        assert!(ctx.ch.rows_for("marts.address_cohorts_daily").is_empty());
    }

    #[tokio::test]
    async fn cohorts_snapshot_inserts_one_row_with_day() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(12)]]);
        ch.push_query_rows(vec![vec![
            Value::from("2024-02-01"),
            Value::from(5),
            Value::from(4),
            Value::from(3),
            Value::from(2),
            Value::from(1),
        ]]);
        let ctx = ctx_for(ch);
        let day = chrono::NaiveDate::from_ymd_opt(2024, 2, 1).expect("day");

        let outcome = poll_cohorts(&ctx, Some(day)).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("marts.address_cohorts_daily");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], Value::from("2024-02-01"));
        assert_eq!(rows[0][1], Value::from(5));
        let queries = ctx.ch.queries.lock().expect("queries");
        assert_eq!(queries.len(), 2);
        assert!(
            queries[0].0.contains("bitcoin.addresses_v2"),
            "first query counts the index, got: {}",
            queries[0].0
        );
        assert!(
            queries[1].0.contains("'2024-02-01'"),
            "day substituted before query, got: {}",
            queries[1].0
        );
        assert!(
            queries[1].0.contains("countIf(balance_sat > 100000000)"),
            "cohort select used, got: {}",
            queries[1].0
        );
    }

    #[tokio::test]
    async fn sweeper_repairs_then_sweeps_in_order() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(100)]]);
        ch.push_query_rows(vec![vec![Value::from(3)]]);
        ch.push_query_rows(vec![vec![Value::from(42)]]);
        let ctx = ctx_for(ch);

        let outcome = poll_sweeper(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 42);
        let executes = ctx.ch.executes.lock().expect("executes");
        assert_eq!(
            executes.len(),
            2,
            "backfill then sweeper, got: {:?}",
            *executes
        );
        assert!(
            executes[0].contains(SPENT_BACKFILL_SQL),
            "backfill first, got: {}",
            executes[0]
        );
        assert!(
            executes[1].contains(SWEEPER_SQL),
            "sweeper second, got: {}",
            executes[1]
        );
    }

    #[tokio::test]
    async fn sweeper_no_unflagged_skips_backfill() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(100)]]);
        ch.push_query_rows(vec![vec![Value::from(0)]]);
        ch.push_query_rows(vec![vec![Value::from(7)]]);
        let ctx = ctx_for(ch);

        let outcome = poll_sweeper(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 7);
        let executes = ctx.ch.executes.lock().expect("executes");
        assert_eq!(executes.len(), 1);
        assert!(executes[0].contains(SWEEPER_SQL));
    }

    #[tokio::test]
    async fn sweeper_empty_outputs_skips() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(0)]]);
        let ctx = ctx_for(ch);

        let outcome = poll_sweeper(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("outputs_v2"),
            "skip must name the table, got: {:?}",
            outcome.skipped
        );
        assert!(ctx.ch.executes.lock().expect("executes").is_empty());
    }

    #[tokio::test]
    async fn sweeper_execute_error_is_clickhouse() {
        let ch = FakeCh::new().with_execute_err("down");
        ch.push_query_rows(vec![vec![Value::from(100)]]);
        ch.push_query_rows(vec![vec![Value::from(0)]]);
        ch.push_query_rows(vec![vec![Value::from(7)]]);
        let ctx = ctx_for(ch);

        let err = poll_sweeper(&ctx).await.unwrap_err();

        match err {
            JobError::ClickHouse(msg) => assert!(
                msg.contains("down"),
                "clickhouse error should propagate, got: {msg}"
            ),
            other => panic!("expected ClickHouse error, got: {other:?}"),
        }
    }

    #[tokio::test]
    async fn address_usd_empty_outputs_skips() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(0)]]);
        let ctx = ctx_for(ch);
        let day = chrono::NaiveDate::from_ymd_opt(2024, 3, 1).expect("day");

        let outcome = poll_address_usd(&ctx, Some(day))
            .await
            .expect("poll succeeds");

        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("outputs_v2"),
            "skip must name the table, got: {:?}",
            outcome.skipped
        );
        assert!(ctx.ch.executes.lock().expect("executes").is_empty());
    }

    #[tokio::test]
    async fn address_usd_missing_close_skips_naming_day() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(9)]]);
        ch.push_query_rows(vec![]);
        let ctx = ctx_for(ch);
        let day = chrono::NaiveDate::from_ymd_opt(2024, 3, 1).expect("day");

        let outcome = poll_address_usd(&ctx, Some(day))
            .await
            .expect("poll succeeds");

        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("2024-03-01"),
            "skip must name the day, got: {:?}",
            outcome.skipped
        );
        assert!(ctx.ch.executes.lock().expect("executes").is_empty());
    }

    #[tokio::test]
    async fn address_usd_close_present_runs_with_day_substituted() {
        let ch = FakeCh::new();
        ch.push_query_rows(vec![vec![Value::from(9)]]);
        ch.push_query_rows(vec![vec![Value::from(68_000.0)]]);
        let ctx = ctx_for(ch);
        let day = chrono::NaiveDate::from_ymd_opt(2024, 3, 1).expect("day");

        let outcome = poll_address_usd(&ctx, Some(day))
            .await
            .expect("poll succeeds");

        assert_eq!(outcome.inserted, 1);
        assert!(outcome.skipped.is_none());
        let executes = ctx.ch.executes.lock().expect("executes");
        assert_eq!(executes.len(), 1);
        assert!(
            executes[0].contains("'2024-03-01'"),
            "day substituted before execute, got: {}",
            executes[0]
        );
        assert!(
            executes[0].contains("marts.address_usd_daily"),
            "usd cohorts sql used, got: {}",
            executes[0]
        );
    }
}
