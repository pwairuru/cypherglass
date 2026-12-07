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
use crate::jobs::http::{as_f64, get_json, http_error};
use crate::parse::{cpi_yoy, merge_macro};
use crate::parse::{parse_1ml, parse_etf_csv, parse_fng, parse_funding, parse_kraken_ohlc};
use crate::schedule::{JobCtx, JobError, JobOutcome};
use chrono::Utc;
use serde_json::Value;

const SYMBOL: &str = "BTCUSDT";

/// Reject ETF CSV bodies larger than this before parsing: an unbounded
/// upstream (or a misconfigured local path) must fail fast, not OOM the job.
const ETF_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Fail when an ETF CSV body exceeds [`ETF_MAX_BYTES`].
fn ensure_csv_size(len: usize) -> Result<(), JobError> {
    if len > ETF_MAX_BYTES {
        return Err(JobError::Config(format!(
            "ETF_FLOW_CSV exceeds {ETF_MAX_BYTES} bytes"
        )));
    }
    Ok(())
}

/// FRED series ID → `marts.macro_daily` column (values converted on load:
/// M2 in $B → $T, CPI level → YoY %).
const FRED_SERIES: &[(&str, &str)] = &[
    ("DTWEXBGS", "dxy"),
    ("M2SL", "m2_global_t"),
    ("DFF", "fed_funds"),
    ("CPIAUCSL", "cpi_yoy"),
];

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

/// A valid `YYYY-MM-DD` day: shape check plus real calendar date, so
/// impossible values like `2024-13-99` are rejected.
fn valid_day_shape(day: &str) -> bool {
    let b = day.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..].iter().all(u8::is_ascii_digit)
        && chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok()
}

/// An unset-or-blank config key: missing and empty both mean unconfigured.
fn env_key(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// FRED observations → `[(day, value)]`; `'.'` missing values are skipped,
/// as in legacy `fetch_fred`.
async fn fetch_fred<C: Ch>(
    ctx: &JobCtx<C>,
    series_id: &str,
    api_key: &str,
) -> Result<Vec<(String, f64)>, JobError> {
    let url = format!("{}/fred/series/observations", ctx.endpoints.fred);
    let payload = get_json(
        ctx,
        url,
        &[
            ("series_id", series_id),
            ("api_key", api_key),
            ("file_type", "json"),
            ("observation_start", "2015-01-01"),
        ],
    )
    .await?;
    let mut out = Vec::new();
    for row in payload
        .get("observations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let date = row.get("date").and_then(Value::as_str);
        let value: Option<f64> = match row.get("value") {
            Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
            Some(Value::Number(n)) => n.as_f64(),
            _ => None,
        };
        match (date, value) {
            (Some(d), Some(v)) if v.is_finite() => out.push((d.to_string(), v)),
            _ => continue,
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Poll FRED macro series into `marts.macro_daily`.
///
/// No-op naming `FRED_API_KEY` when unset, with zero HTTP. M2 arrives in $B
/// and is converted to $T by [`merge_macro`]; CPI level becomes YoY % via
/// [`cpi_yoy`] before merging.
pub async fn poll_macro<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let Some(api_key) = env_key("FRED_API_KEY") else {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("FRED_API_KEY unset".to_string()),
        });
    };
    let mut owned: Vec<(String, Vec<(String, f64)>)> = Vec::new();
    for (sid, col) in FRED_SERIES {
        let mut rows = fetch_fred(ctx, sid, &api_key).await?;
        if *col == "cpi_yoy" {
            rows = cpi_yoy(&rows);
        }
        owned.push((col.to_string(), rows));
    }
    let refs: Vec<(&str, &[(String, f64)])> = owned
        .iter()
        .map(|(col, rows)| (col.as_str(), rows.as_slice()))
        .collect();
    let merged = merge_macro(&refs);
    if merged.is_empty() {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("no rows from upstream".to_string()),
        });
    }
    let (_, now) = now_strings();
    let rows: Vec<Vec<Value>> = merged
        .into_iter()
        .map(|(day, dxy, m2, fed, cpi)| {
            vec![
                Value::from(day),
                Value::from(dxy),
                Value::from(m2),
                Value::from(fed),
                Value::from(cpi),
                Value::from(now.clone()),
            ]
        })
        .collect();
    ctx.ch
        .insert(
            "marts.macro_daily",
            &[
                "day",
                "dxy",
                "m2_global_t",
                "fed_funds",
                "cpi_yoy",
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

/// Poll the ETF flow CSV (local path or URL) into `marts.etf_flows_daily`.
///
/// No-op naming `ETF_FLOW_CSV` when unset, with zero HTTP. Rows whose day is
/// not `YYYY-MM-DD` shaped are skipped.
pub async fn poll_etf_flows<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let Some(source) = env_key("ETF_FLOW_CSV") else {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("ETF_FLOW_CSV unset".to_string()),
        });
    };
    let text = if source.starts_with("http://") || source.starts_with("https://") {
        let resp = ctx.http.get(&source).send().await.map_err(http_error)?;
        let status = resp.status();
        if !status.is_success() {
            return Err(JobError::Http(format!("upstream status {status}")));
        }
        resp.text().await.map_err(http_error)?
    } else {
        tokio::fs::read_to_string(&source)
            .await
            .map_err(|e| JobError::Config(format!("ETF_FLOW_CSV unreadable: {e}")))?
    };
    ensure_csv_size(text.len())?;
    let (_, now) = now_strings();
    let rows: Vec<Vec<Value>> = parse_etf_csv(&text)
        .into_iter()
        .filter(|(day, _, _)| valid_day_shape(day))
        .map(|(day, btc, usd)| {
            vec![
                Value::from(day),
                Value::from(btc),
                Value::from(usd),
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
            "marts.etf_flows_daily",
            &["day", "flow_btc", "flow_usd", "updated_at"],
            &rows,
        )
        .await
        .map_err(JobError::ClickHouse)?;
    Ok(JobOutcome {
        inserted: rows.len(),
        skipped: None,
    })
}

/// Poll 1ML network stats into `marts.lightning_daily`.
///
/// No-op naming `ONE_ML_TOKEN` when unset, with zero HTTP. An unreachable
/// upstream or an unrecognized payload shape skips (never fails the job),
/// as in legacy `poll_lightning`.
pub async fn poll_lightning<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let Some(token) = env_key("ONE_ML_TOKEN") else {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("ONE_ML_TOKEN unset".to_string()),
        });
    };
    let url = format!("{}/network/stats", ctx.endpoints.one_ml);
    let payload = match get_json(ctx, url, &[("token", token.as_str())]).await {
        Ok(p) => p,
        Err(e) => {
            return Ok(JobOutcome {
                inserted: 0,
                skipped: Some(format!("1ML unreachable: {e}")),
            });
        }
    };
    let Some((capacity_btc, nodes)) = parse_1ml(&payload) else {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("1ML response shape unrecognized".to_string()),
        });
    };
    let (today, now) = now_strings();
    let rows = vec![vec![
        Value::from(today),
        Value::from(capacity_btc),
        Value::from(nodes),
        Value::from(now),
    ]];
    ctx.ch
        .insert(
            "marts.lightning_daily",
            &["day", "capacity_btc", "nodes", "updated_at"],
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
            http: crate::jobs::http::http_client(),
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

    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn fred_obs(rows: &[(&str, &str)]) -> String {
        let obs: Vec<serde_json::Value> = rows
            .iter()
            .map(|(d, v)| serde_json::json!({"date": d, "value": v}))
            .collect();
        serde_json::json!({"observations": obs}).to_string()
    }

    fn fred_target(series: &str) -> String {
        format!(
            "/fred/series/observations?series_id={series}&api_key=test-key&file_type=json&observation_start=2015-01-01"
        )
    }

    #[tokio::test]
    async fn macro_unset_key_skips_with_zero_http() {
        let _guard = ENV_LOCK.lock().await;
        std::env::remove_var("FRED_API_KEY");
        let stub = test_support::start(HashMap::new()).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_macro(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("FRED_API_KEY"),
            "skip must name the key, got: {:?}",
            outcome.skipped
        );
        assert!(
            stub.hits.lock().expect("hits").is_empty(),
            "no HTTP when key unset"
        );
        std::env::remove_var("FRED_API_KEY");
    }

    #[tokio::test]
    async fn macro_merges_series_with_m2_and_cpi_conversions() {
        let _guard = ENV_LOCK.lock().await;
        std::env::set_var("FRED_API_KEY", "test-key");
        let mut cpi = Vec::new();
        for m in 1..=12 {
            cpi.push((format!("2023-{m:02}-01"), "300".to_string()));
        }
        cpi.push(("2024-01-01".to_string(), "309".to_string()));
        let cpi_ref: Vec<(&str, &str)> =
            cpi.iter().map(|(d, v)| (d.as_str(), v.as_str())).collect();
        let mut routes = HashMap::new();
        routes.insert(
            fred_target("DTWEXBGS"),
            Route::json(
                200,
                &fred_obs(&[
                    ("2024-01-01", "100"),
                    ("2024-01-02", "101"),
                    ("2024-01-03", "."),
                ]),
            ),
        );
        routes.insert(
            fred_target("M2SL"),
            Route::json(
                200,
                &fred_obs(&[("2024-01-01", "21000"), ("2024-01-02", "21200")]),
            ),
        );
        routes.insert(
            fred_target("DFF"),
            Route::json(
                200,
                &fred_obs(&[("2024-01-01", "5.0"), ("2024-01-02", "5.25")]),
            ),
        );
        routes.insert(
            fred_target("CPIAUCSL"),
            Route::json(200, &fred_obs(&cpi_ref)),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_macro(&ctx).await.expect("poll succeeds");

        std::env::remove_var("FRED_API_KEY");
        assert_eq!(outcome.inserted, 2);
        let rows = ctx.ch.rows_for("marts.macro_daily");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Value::from("2024-01-01"));
        assert_eq!(rows[0][1], Value::from(100.0));
        assert_eq!(rows[0][2], Value::from(21.0));
        assert_eq!(rows[0][3], Value::from(5.0));
        assert!((rows[0][4].as_f64().expect("cpi") - 3.0).abs() < 1e-9);
        assert_eq!(rows[1][0], Value::from("2024-01-02"));
        assert_eq!(rows[1][2], Value::from(21.2));
    }

    #[tokio::test]
    async fn etf_unset_source_skips_with_zero_http() {
        let _guard = ENV_LOCK.lock().await;
        std::env::remove_var("ETF_FLOW_CSV");
        let stub = test_support::start(HashMap::new()).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_etf_flows(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("ETF_FLOW_CSV"),
            "skip must name the key, got: {:?}",
            outcome.skipped
        );
        assert!(
            stub.hits.lock().expect("hits").is_empty(),
            "no HTTP when source unset"
        );
        std::env::remove_var("ETF_FLOW_CSV");
    }

    #[tokio::test]
    async fn etf_url_csv_inserts_and_validates_day_shape() {
        let _guard = ENV_LOCK.lock().await;
        let mut routes = HashMap::new();
        routes.insert(
            "/flows.csv".to_string(),
            Route::json(
                200,
                "day,flow_btc,flow_usd\n2024-01-11,100.5,4600000\n2024-1-5,1,2\n2024-13-99,7,8\nbad,row\n",
            ),
        );
        let stub = test_support::start(routes).await;
        std::env::set_var("ETF_FLOW_CSV", format!("{}/flows.csv", stub.base));
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_etf_flows(&ctx).await.expect("poll succeeds");

        std::env::remove_var("ETF_FLOW_CSV");
        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("marts.etf_flows_daily");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], Value::from("2024-01-11"));
        assert_eq!(rows[0][1], Value::from(100.5));
        assert_eq!(rows[0][2], Value::from(4_600_000.0));
    }

    #[tokio::test]
    async fn etf_local_path_csv_inserts() {
        let _guard = ENV_LOCK.lock().await;
        let path = std::env::temp_dir().join("sched-etf-test.csv");
        std::fs::write(&path, "day,flow_btc,flow_usd\n2024-01-12,-5.25,-1000\n")
            .expect("write csv");
        std::env::set_var("ETF_FLOW_CSV", &path);
        let stub = test_support::start(HashMap::new()).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_etf_flows(&ctx).await.expect("poll succeeds");

        std::env::remove_var("ETF_FLOW_CSV");
        let _ = std::fs::remove_file(&path);
        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("marts.etf_flows_daily");
        assert_eq!(rows[0][0], Value::from("2024-01-12"));
        assert_eq!(rows[0][1], Value::from(-5.25));
        assert!(
            stub.hits.lock().expect("hits").is_empty(),
            "local path must not hit HTTP"
        );
    }

    #[tokio::test]
    async fn lightning_unset_token_skips_with_zero_http() {
        let _guard = ENV_LOCK.lock().await;
        std::env::remove_var("ONE_ML_TOKEN");
        let stub = test_support::start(HashMap::new()).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_lightning(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("ONE_ML_TOKEN"),
            "skip must name the key, got: {:?}",
            outcome.skipped
        );
        assert!(
            stub.hits.lock().expect("hits").is_empty(),
            "no HTTP when token unset"
        );
        std::env::remove_var("ONE_ML_TOKEN");
    }

    #[tokio::test]
    async fn lightning_stats_insert_today_row() {
        let _guard = ENV_LOCK.lock().await;
        std::env::set_var("ONE_ML_TOKEN", "tok");
        let mut routes = HashMap::new();
        routes.insert(
            "/network/stats".to_string(),
            Route::json(
                200,
                &serde_json::json!({"data": {"total_capacity": 500000000000_i64, "node_count": 15000}})
                    .to_string(),
            ),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_lightning(&ctx).await.expect("poll succeeds");

        std::env::remove_var("ONE_ML_TOKEN");
        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("marts.lightning_daily");
        assert_eq!(rows.len(), 1);
        let today = chrono::Utc::now()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(rows[0][0], Value::from(today.as_str()));
        assert_eq!(rows[0][1], Value::from(5000.0));
        assert_eq!(rows[0][2], Value::from(15000));
        let hits = stub.hits.lock().expect("hits");
        assert!(
            hits.iter().any(|t| t == "/network/stats?token=tok"),
            "exact 1ml path requested, got: {:?}",
            *hits
        );
    }

    #[tokio::test]
    async fn lightning_unrecognized_shape_skips() {
        let _guard = ENV_LOCK.lock().await;
        std::env::set_var("ONE_ML_TOKEN", "tok");
        let mut routes = HashMap::new();
        routes.insert("/network/stats".to_string(), Route::json(200, "{}"));
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_lightning(&ctx).await.expect("poll succeeds");

        std::env::remove_var("ONE_ML_TOKEN");
        assert_eq!(outcome.inserted, 0);
        assert!(
            outcome
                .skipped
                .as_deref()
                .unwrap_or_default()
                .contains("unrecognized"),
            "skip must say unrecognized, got: {:?}",
            outcome.skipped
        );
        assert!(ctx.ch.rows_for("marts.lightning_daily").is_empty());
    }

    #[test]
    fn csv_size_cap_boundary() {
        assert!(super::ensure_csv_size(super::ETF_MAX_BYTES).is_ok());
        match super::ensure_csv_size(super::ETF_MAX_BYTES + 1) {
            Err(JobError::Config(msg)) => assert!(
                msg.contains("exceeds"),
                "oversize error must say exceeds, got: {}",
                msg
            ),
            other => panic!("expected Config error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn etf_oversize_csv_fails_config() {
        let _guard = ENV_LOCK.lock().await;
        let path = std::env::temp_dir().join("sched-etf-oversize.csv");
        std::fs::write(
            &path,
            format!(
                "day,flow_btc,flow_usd\n{}",
                "9".repeat(super::ETF_MAX_BYTES)
            ),
        )
        .expect("write oversize csv");
        std::env::set_var("ETF_FLOW_CSV", &path);
        let stub = test_support::start(HashMap::new()).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let err = poll_etf_flows(&ctx)
            .await
            .expect_err("oversize csv must fail");

        std::env::remove_var("ETF_FLOW_CSV");
        let _ = std::fs::remove_file(&path);
        match err {
            JobError::Config(msg) => assert!(
                msg.contains("exceeds"),
                "oversize error must say exceeds, got: {}",
                msg
            ),
            other => panic!("expected Config error, got: {}", other),
        }
    }

    #[tokio::test]
    async fn http_error_redacts_secret_query_params() {
        // Closed port → transport error, whose Display carries the request
        // URL including the secret query param.
        let port = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let stub = test_support::start(HashMap::new()).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let err = get_json(
            &ctx,
            format!("http://127.0.0.1:{port}/network/stats"),
            &[("token", "SUPER-SECRET-VALUE")],
        )
        .await
        .expect_err("closed port must fail");

        let msg = err.to_string();
        assert!(
            !msg.contains("SUPER-SECRET-VALUE"),
            "secret query must not surface, got: {}",
            msg
        );
        assert!(
            msg.contains("127.0.0.1"),
            "host must stay for debuggability, got: {}",
            msg
        );
    }
}
