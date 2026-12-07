//! Hourly price ingest: Binance klines with Kraken OHLC fallback.
//!
//! Sources and tables mirror the legacy Python worker (`price.py`):
//! Binance `GET /api/v3/klines` first, Kraken `GET /0/public/OHLC` on any
//! Binance failure. Rows land in `bitcoin.price_ohlc_hourly`
//! (`source,symbol,ts,open,high,low,close,volume`) with `ts` in unix seconds.

use crate::ch::Ch;
use crate::schedule::{JobCtx, JobError, JobOutcome};
use serde_json::Value;

const SYMBOL: &str = "BTCUSDT";
const COLUMNS: &[&str] = &[
    "source", "symbol", "ts", "open", "high", "low", "close", "volume",
];

/// A JSON string-or-number coerced to `i64`.
fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).ok()
            } else {
                n.as_f64().map(|f| f as i64)
            }
        }
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// A JSON timestamp coerced to unix secs. Non-finite floats and negative
/// values are rejected so a garbage `ts` never inserts.
fn as_ts(v: &Value) -> Option<i64> {
    if let Value::Number(n) = v {
        if let Some(f) = n.as_f64() {
            if !f.is_finite() {
                return None;
            }
        }
    }
    let ts = as_i64(v)?;
    (ts >= 0).then_some(ts)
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

/// Binance klines array → rows. Kline `openTime` is millis; `ts` is unix
/// seconds per the brief. Malformed rows are skipped.
fn binance_rows(payload: &Value) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    for row in payload.as_array().into_iter().flatten() {
        let Some(arr) = row.as_array() else { continue };
        let (Some(ts_ms), Some(o), Some(h), Some(l), Some(c), Some(vol)) = (
            arr.first().and_then(as_ts),
            arr.get(1).and_then(as_f64),
            arr.get(2).and_then(as_f64),
            arr.get(3).and_then(as_f64),
            arr.get(4).and_then(as_f64),
            arr.get(5).and_then(as_f64),
        ) else {
            continue;
        };
        if ![o, h, l, c, vol].iter().all(|v| v.is_finite()) {
            continue;
        }
        out.push(vec![
            Value::from("binance"),
            Value::from(SYMBOL),
            Value::from(ts_ms.div_euclid(1000)),
            Value::from(o),
            Value::from(h),
            Value::from(l),
            Value::from(c),
            Value::from(vol),
        ]);
    }
    out
}

/// Kraken OHLC `result` (single pair key) → rows. Kraken times are seconds.
/// Malformed rows are skipped.
fn kraken_rows(payload: &Value) -> Vec<Vec<Value>> {
    let rows = payload
        .get("result")
        .and_then(Value::as_object)
        .and_then(|obj| obj.iter().find(|(k, _)| *k != "last"))
        .and_then(|(_, v)| v.as_array());
    let mut out = Vec::new();
    for row in rows.into_iter().flatten() {
        let Some(arr) = row.as_array() else { continue };
        let (Some(ts), Some(o), Some(h), Some(l), Some(c), Some(vol)) = (
            arr.first().and_then(as_ts),
            arr.get(1).and_then(as_f64),
            arr.get(2).and_then(as_f64),
            arr.get(3).and_then(as_f64),
            arr.get(4).and_then(as_f64),
            arr.get(6).and_then(as_f64),
        ) else {
            continue;
        };
        if ![o, h, l, c, vol].iter().all(|v| v.is_finite()) {
            continue;
        }
        out.push(vec![
            Value::from("kraken"),
            Value::from(SYMBOL),
            Value::from(ts),
            Value::from(o),
            Value::from(h),
            Value::from(l),
            Value::from(c),
            Value::from(vol),
        ]);
    }
    out
}

/// Poll one hourly price batch, Binance first with Kraken fallback.
///
/// Any Binance fetch failure (transport or status) falls back to Kraken, as
/// in legacy `get_hourly`. An empty upstream batch inserts nothing.
pub async fn poll_price_hourly<C: Ch>(ctx: &JobCtx<C>) -> Result<JobOutcome, JobError> {
    let binance_url = format!("{}/api/v3/klines", ctx.endpoints.binance_spot);
    let rows = match get_json(
        ctx,
        binance_url,
        &[("symbol", SYMBOL), ("interval", "1h"), ("limit", "1000")],
    )
    .await
    {
        Ok(payload) => binance_rows(&payload),
        Err(_) => {
            let kraken_url = format!("{}/0/public/OHLC", ctx.endpoints.kraken);
            let payload =
                get_json(ctx, kraken_url, &[("pair", "XXBTZUSD"), ("interval", "60")]).await?;
            kraken_rows(&payload)
        }
    };
    if rows.is_empty() {
        return Ok(JobOutcome {
            inserted: 0,
            skipped: Some("no rows from upstream".to_string()),
        });
    }
    ctx.ch
        .insert("bitcoin.price_ohlc_hourly", COLUMNS, &rows)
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

    fn binance_klines() -> String {
        serde_json::json!([
            [
                1704067200000_i64,
                "42000.5",
                "42100.0",
                "41900.0",
                "42050.25",
                "123.456",
                1704070800000_i64,
                "0",
                0,
                "0",
                "0",
                "0"
            ],
            [
                1704070800000_i64,
                "42050.25",
                "42200.0",
                "42000.0",
                "42150.75",
                "98.765",
                1704074400000_i64,
                "0",
                0,
                "0",
                "0",
                "0"
            ],
        ])
        .to_string()
    }

    #[tokio::test]
    async fn binance_klines_insert_two_rows() {
        let mut routes = HashMap::new();
        routes.insert(
            "/api/v3/klines".to_string(),
            Route::json(200, &binance_klines()),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_price_hourly(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 2);
        let rows = ctx.ch.rows_for("bitcoin.price_ohlc_hourly");
        assert_eq!(rows.len(), 2);
        // Row shape: source,symbol,ts(open secs),open,high,low,close,volume.
        assert_eq!(rows[0][0], Value::from("binance"));
        assert_eq!(rows[0][1], Value::from("BTCUSDT"));
        assert_eq!(rows[0][2], Value::from(1_704_067_200_i64));
        assert_eq!(rows[0][3], Value::from(42000.5));
        assert_eq!(rows[1][2], Value::from(1_704_070_800_i64));
        assert_eq!(rows[1][7], Value::from(98.765));
        let hits = stub.hits.lock().expect("hits");
        assert!(
            hits.iter()
                .any(|t| t == "/api/v3/klines?symbol=BTCUSDT&interval=1h&limit=1000"),
            "exact binance path requested, got: {:?}",
            *hits
        );
    }

    #[tokio::test]
    async fn binance_500_falls_back_to_kraken() {
        let mut routes = HashMap::new();
        routes.insert("/api/v3/klines".to_string(), Route::json(500, "boom"));
        routes.insert(
            "/0/public/OHLC".to_string(),
            Route::json(
                200,
                &serde_json::json!({"result": {
                    "XXBTZUSD": [
                        [1704067200, "42000.0", "42100.0", "41900.0", "42050.0", "42010.0", "55.5", 10]
                    ],
                    "last": 1704070800,
                }})
                .to_string(),
            ),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_price_hourly(&ctx).await.expect("fallback succeeds");

        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("bitcoin.price_ohlc_hourly");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], Value::from("kraken"));
        assert_eq!(rows[0][2], Value::from(1_704_067_200_i64));
        let hits = stub.hits.lock().expect("hits");
        assert!(
            hits.iter()
                .any(|t| t == "/0/public/OHLC?pair=XXBTZUSD&interval=60"),
            "exact kraken fallback path requested, got: {:?}",
            *hits
        );
    }

    #[tokio::test]
    async fn negative_ts_row_skipped() {
        let mut routes = HashMap::new();
        routes.insert(
            "/api/v3/klines".to_string(),
            Route::json(
                200,
                &serde_json::json!([
                    [
                        -1000,
                        "42000.5",
                        "42100.0",
                        "41900.0",
                        "42050.25",
                        "123.456",
                        1704070800000_i64,
                        "0",
                        0,
                        "0",
                        "0",
                        "0"
                    ],
                    [
                        1704070800000_i64,
                        "42050.25",
                        "42200.0",
                        "42000.0",
                        "42150.75",
                        "98.765",
                        1704074400000_i64,
                        "0",
                        0,
                        "0",
                        "0",
                        "0"
                    ],
                ])
                .to_string(),
            ),
        );
        let stub = test_support::start(routes).await;
        let ch = FakeCh::new();
        let ctx = ctx_for(ch, &stub.base);

        let outcome = poll_price_hourly(&ctx).await.expect("poll succeeds");

        assert_eq!(outcome.inserted, 1);
        let rows = ctx.ch.rows_for("bitcoin.price_ohlc_hourly");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][2], Value::from(1_704_070_800_i64));
    }
}
