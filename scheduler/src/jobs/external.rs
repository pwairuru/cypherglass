//! Market HTTP jobs: fear/greed, funding, cross-asset.
//!
//! Sources, fallbacks, tables, and columns mirror the legacy Python worker
//! (`external.py`): Alternative.me `/fng/` → `marts.fear_greed_daily`
//! (`day,value,updated_at`); Binance fundingRate + openInterest →
//! `marts.funding_daily` (`day,funding_rate,open_interest_usd,updated_at`,
//! OI only on today's row); Kraken ETHXBT daily + CoinGecko global →
//! `marts.alt_prices_daily` (`day,ethbtc,btc_dominance,total_mcap_t,updated_at`,
//! dominance/total only on today's row).

use crate::ch::Ch;
use crate::parse::{parse_fng, parse_funding, parse_kraken_ohlc};
use crate::schedule::{JobCtx, JobError, JobOutcome};
use chrono::Utc;
use serde_json::Value;

const SYMBOL: &str = "BTCUSDT";

/// One clock read per job run: today's UTC day (`YYYY-MM-DD`) plus the
/// UTC-naive `updated_at` (`YYYY-MM-DD HH:MM:SS`, as in legacy `_now_utc`).
///
/// Both strings derive from the same instant so a midnight-UTC rollover
/// between two `Utc::now()` calls can never misattribute the today-row.
fn now_strings() -> (String, String) {
    let now = Utc::now().naive_utc();
    (
        now.date().format("%Y-%m-%d").to_string(),
        now.format("%Y-%m-%d %H:%M:%S").to_string(),
    )
}

/// A JSON string-or-number coerced to `f64`.
fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

async fn get_json<C: Ch>(
    ctx: &JobCtx<C>,
    url: String,
    params: &[(&str, &str)],
) -> Result<Value, JobError> {
    let resp = ctx
        .http
        .get(url)
        .query(params)
        .send()
        .await
        .map_err(|e| JobError::Http(e.to_string()))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(JobError::Http(format!("upstream status {status}")));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| JobError::Http(e.to_string()))
}

/// Poll Alternative.me fear/greed into `marts.fear_greed_daily`.
///
/// Malformed rows are skipped by [`parse_fng`]; an empty payload inserts
/// nothing.
pub async fn poll_fear_greed<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let url = format!("{}/fng/", ctx.endpoints.fng);
    let payload = get_json(ctx, url, &[("limit", "90"), ("format", "json")]).await?;
    let (_, now) = now_strings();
    let rows: Vec<Vec<Value>> = parse_fng(&payload)
        .into_iter()
        .map(|(day, value)| {
            vec![
                Value::from(day),
                Value::from(value),
                Value::from(now.clone()),
            ]
        })
        .collect();
    if rows.is_empty() {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("no rows from upstream".to_string()),
        });
    }
    ctx.ch
        .insert(
            "marts.fear_greed_daily",
            &["day", "value", "updated_at"],
            &rows,
        )
        .await
        .map_err(JobError::ClickHouse)?;
    Ok(JobOutcome {
        inserted: rows.len(),
        skipped: None,
    })
}

/// Poll Binance funding + open interest into `marts.funding_daily`.
///
/// Per-day last rate wins ([`parse_funding`]). Open interest lands only on
/// today's row, `0.0` elsewhere. An OI fetch failure yields `0.0` on today's
/// row too: the column is non-nullable `Float64`, so legacy's `None` is not
/// representable, and failing the whole job would discard the primary
/// funding-rate rows over an auxiliary field. `0.0` is this table's existing
/// no-OI sentinel (every non-today row carries it by design), and a genuine
/// open-interest measurement is never exactly zero, so no consumer can
/// mistake the sentinel for data.
pub async fn poll_funding<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let funding_url = format!("{}/fapi/v1/fundingRate", ctx.endpoints.binance_fapi);
    let payload = get_json(ctx, funding_url, &[("symbol", SYMBOL), ("limit", "100")]).await?;
    let by_day = parse_funding(&payload);
    let oi_url = format!("{}/fapi/v1/openInterest", ctx.endpoints.binance_fapi);
    let oi = get_json(ctx, oi_url, &[("symbol", SYMBOL)])
        .await
        .ok()
        .and_then(|p| p.get("openInterest").and_then(as_f64))
        .unwrap_or(0.0);
    let (today, now) = now_strings();
    let rows: Vec<Vec<Value>> = by_day
        .into_iter()
        .map(|(day, rate)| {
            let oi_val = if day == today { oi } else { 0.0 };
            vec![
                Value::from(day),
                Value::from(rate),
                Value::from(oi_val),
                Value::from(now.clone()),
            ]
        })
        .collect();
    if rows.is_empty() {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("no rows from upstream".to_string()),
        });
    }
    ctx.ch
        .insert(
            "marts.funding_daily",
            &["day", "funding_rate", "open_interest_usd", "updated_at"],
            &rows,
        )
        .await
        .map_err(JobError::ClickHouse)?;
    Ok(JobOutcome {
        inserted: rows.len(),
        skipped: None,
    })
}

/// Poll Kraken ETH/BTC + CoinGecko global into `marts.alt_prices_daily`.
///
/// Dominance and total market cap land only on today's row, `0.0` elsewhere;
/// a failed CoinGecko fetch zeroes them everywhere, as in legacy.
pub async fn poll_cross_asset<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let kraken_url = format!("{}/0/public/OHLC", ctx.endpoints.kraken);
    let payload = get_json(ctx, kraken_url, &[("pair", "ETHXBT"), ("interval", "1440")]).await?;
    let ethbtc = parse_kraken_ohlc(&payload);
    let cg_url = format!("{}/api/v3/global", ctx.endpoints.coingecko);
    let global = get_json(ctx, cg_url, &[]).await.ok();
    let dom = global
        .as_ref()
        .and_then(|g| g.pointer("/data/market_cap_percentage/btc"))
        .and_then(as_f64);
    let total_t = global
        .as_ref()
        .and_then(|g| g.pointer("/data/total_market_cap/usd"))
        .and_then(as_f64)
        .map(|t| t / 1e12);
    let (today, now) = now_strings();
    let rows: Vec<Vec<Value>> = ethbtc
        .into_iter()
        .map(|(day, eth)| {
            let on_today = day == today;
            vec![
                Value::from(day),
                Value::from(eth),
                Value::from(on_today.then_some(dom).flatten().unwrap_or(0.0)),
                Value::from(on_today.then_some(total_t).flatten().unwrap_or(0.0)),
                Value::from(now.clone()),
            ]
        })
        .collect();
    if rows.is_empty() {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("no rows from upstream".to_string()),
        });
    }
    ctx.ch
        .insert(
            "marts.alt_prices_daily",
            &[
                "day",
                "ethbtc",
                "btc_dominance",
                "total_mcap_t",
                "updated_at",
            ],
            &rows,
        )
        .await
        .map_err(JobError::ClickHouse)?;
    Ok(JobOutcome {
        inserted: rows.len(),
        skipped: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoints::Endpoints;
    use crate::jobs::test_support::{self, FakeCh, Route};
    use serde_json::Value;
    use std::collections::HashMap;

    fn ctx_for(ch: FakeCh, stub_base: &str) -> JobCtx<FakeCh> {
        JobCtx {
            ch,
            http: reqwest::Client::new(),
            endpoints: Endpoints {
                binance_spot: stub_base.to_string(),
                binance_fapi: stub_base.to_string(),
                kraken: stub_base.to_string(),
                fng: stub_base.to_string(),
                coingecko: stub_base.to_string(),
                fred: stub_base.to_string(),
                one_ml: stub_base.to_string(),
            },
        }
    }

    #[tokio::test]
    async fn fng_malformed_row_skipped() {
        let mut routes = HashMap::new();
        routes.insert(
            "/fng/".to_string(),
            Route::json(
                200,
                &serde_json::json!({"data": [
                    {"value": "25", "timestamp": "1704067200"},
                    {"value": "bad", "timestamp": "x"},
                    {"value": "70", "timestamp": "1704153600"},
                ]})
                .to_string(),
            ),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_fear_greed(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 2);
        let rows = ctx.ch.rows_for("marts.fear_greed_daily");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Value::from("2024-01-01"));
        assert_eq!(rows[0][1], Value::from(25));
        assert_eq!(rows[1][0], Value::from("2024-01-02"));
        assert_eq!(rows[1][1], Value::from(70));
        let hits = stub.hits.lock().expect("hits");
        assert!(
            hits.iter().any(|t| t == "/fng/?limit=90&format=json"),
            "exact fng path requested, got: {:?}",
            *hits
        );
    }

    #[tokio::test]
    async fn funding_last_rate_wins_and_oi_on_today() {
        // Two rates on the same UTC day: the later one must win.
        let day_ms = chrono::Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc()
            .timestamp_millis();
        let mut routes = HashMap::new();
        routes.insert(
            "/fapi/v1/fundingRate".to_string(),
            Route::json(
                200,
                &serde_json::json!([
                    {"fundingTime": day_ms, "fundingRate": 0.0001},
                    {"fundingTime": day_ms + 8 * 3_600_000, "fundingRate": 0.0003},
                ])
                .to_string(),
            ),
        );
        routes.insert(
            "/fapi/v1/openInterest".to_string(),
            Route::json(
                200,
                &serde_json::json!({"openInterest": "12345.5"}).to_string(),
            ),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_funding(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("marts.funding_daily");
        assert_eq!(rows.len(), 1);
        let today = chrono::Utc::now()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(rows[0][0], Value::from(today.as_str()));
        assert_eq!(rows[0][1], Value::from(0.0003));
        assert_eq!(rows[0][2], Value::from(12345.5));
        let hits = stub.hits.lock().expect("hits");
        assert!(
            hits.iter()
                .any(|t| t == "/fapi/v1/fundingRate?symbol=BTCUSDT&limit=100"),
            "exact funding path requested, got: {:?}",
            *hits
        );
        assert!(
            hits.iter()
                .any(|t| t == "/fapi/v1/openInterest?symbol=BTCUSDT"),
            "exact open-interest path requested, got: {:?}",
            *hits
        );
    }

    #[tokio::test]
    async fn cross_asset_dom_and_total_only_on_today() {
        let today = chrono::Utc::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let ts = |d: chrono::NaiveDate| {
            d.and_hms_opt(0, 0, 0)
                .expect("midnight")
                .and_utc()
                .timestamp()
        };
        let mut routes = HashMap::new();
        routes.insert(
            "/0/public/OHLC".to_string(),
            Route::json(
                200,
                &serde_json::json!({"result": {
                    "ETHXBT": [
                        [ts(yesterday), "0", "0", "0", "0.051", "0", 0],
                        [ts(today), "0", "0", "0", "0.052", "0", 0],
                    ],
                    "last": ts(today),
                }})
                .to_string(),
            ),
        );
        routes.insert(
            "/api/v3/global".to_string(),
            Route::json(
                200,
                &serde_json::json!({"data": {
                    "market_cap_percentage": {"btc": 52.5},
                    "total_market_cap": {"usd": 1_700_000_000_000.0},
                }})
                .to_string(),
            ),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_cross_asset(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 2);
        let rows = ctx.ch.rows_for("marts.alt_prices_daily");
        assert_eq!(rows.len(), 2);
        // Yesterday: ethbtc only, dom/total zeroed.
        assert_eq!(
            rows[0][0],
            Value::from(yesterday.format("%Y-%m-%d").to_string())
        );
        assert_eq!(rows[0][1], Value::from(0.051));
        assert_eq!(rows[0][2], Value::from(0.0));
        assert_eq!(rows[0][3], Value::from(0.0));
        // Today: dom/total populated.
        assert_eq!(
            rows[1][0],
            Value::from(today.format("%Y-%m-%d").to_string())
        );
        assert_eq!(rows[1][1], Value::from(0.052));
        assert_eq!(rows[1][2], Value::from(52.5));
        assert!((rows[1][3].as_f64().expect("total") - 1.7).abs() < 1e-9);
        let hits = stub.hits.lock().expect("hits");
        assert!(
            hits.iter()
                .any(|t| t == "/0/public/OHLC?pair=ETHXBT&interval=1440"),
            "exact kraken eth path requested, got: {:?}",
            *hits
        );
        assert!(
            hits.iter().any(|t| t == "/api/v3/global"),
            "exact coingecko path requested, got: {:?}",
            *hits
        );
    }

    #[tokio::test]
    async fn oi_failure_zeroes_today_row_but_keeps_rates() {
        // OI fetch 500s: the funding-rate rows must still insert with the
        // no-OI sentinel on today's row.
        let day_ms = chrono::Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc()
            .timestamp_millis();
        let mut routes = HashMap::new();
        routes.insert(
            "/fapi/v1/fundingRate".to_string(),
            Route::json(
                200,
                &serde_json::json!([
                    {"fundingTime": day_ms, "fundingRate": 0.0001},
                ])
                .to_string(),
            ),
        );
        routes.insert(
            "/fapi/v1/openInterest".to_string(),
            Route::json(500, "boom"),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_funding(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("marts.funding_daily");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1], Value::from(0.0001));
        assert_eq!(rows[0][2], Value::from(0.0));
    }
}
