//! Pure parse helpers for external ingest, ported from the legacy Python
//! worker (`backend/app/workers/external.py`).
//!
//! All functions are pure (no IO) and skip malformed rows instead of failing.

use std::collections::BTreeMap;

/// Unix seconds → `YYYY-MM-DD` (UTC) via chrono.
///
/// `from_timestamp` returns `None` only outside ±262k years (pure-garbage
/// input); the legacy civil-from-days fallback below preserves the previous
/// total behavior there instead of panicking.
fn day_iso(ts_secs: i64) -> String {
    if let Some(dt) = chrono::DateTime::from_timestamp(ts_secs, 0) {
        return dt.format("%Y-%m-%d").to_string();
    }
    day_iso_fallback(ts_secs)
}

/// Pre-chrono civil-from-days (Howard Hinnant's algorithm), retained solely
/// as the out-of-range fallback for [`day_iso`].
fn day_iso_fallback(ts_secs: i64) -> String {
    let days = ts_secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}")
}

/// A JSON string-or-number coerced to `i64` (`"25"` → `25`).
fn as_i64(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).ok()
            } else {
                n.as_f64().map(|f| f as i64)
            }
        }
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// A JSON string-or-number coerced to `f64`.
fn as_f64(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Alternative.me /fng payload → sorted `[(day, value)]`.
pub fn parse_fng(payload: &serde_json::Value) -> Vec<(String, u8)> {
    let mut out = Vec::new();
    let rows = payload.get("data").and_then(serde_json::Value::as_array);
    for row in rows.into_iter().flatten() {
        let (Some(ts), Some(val)) = (
            row.get("timestamp").and_then(as_i64),
            row.get("value").and_then(as_i64),
        ) else {
            continue;
        };
        let Ok(v) = u8::try_from(val) else {
            continue;
        };
        out.push((day_iso(ts), v));
    }
    out.sort();
    out
}

/// Binance `fundingRate` array → `{day: last_rate_that_day}`.
pub fn parse_funding(payload: &serde_json::Value) -> BTreeMap<String, f64> {
    let mut by_day = BTreeMap::new();
    for row in payload.as_array().into_iter().flatten() {
        let (Some(ts_ms), Some(rate)) = (
            row.get("fundingTime").and_then(as_i64),
            row.get("fundingRate").and_then(as_f64),
        ) else {
            continue;
        };
        by_day.insert(day_iso(ts_ms.div_euclid(1000)), rate);
    }
    by_day
}

/// Kraken OHLC `result` → sorted `[(day, close)]` for the first non-`last` key.
pub fn parse_kraken_ohlc(payload: &serde_json::Value) -> Vec<(String, f64)> {
    let rows = payload
        .get("result")
        .and_then(serde_json::Value::as_object)
        .and_then(|obj| obj.iter().find(|(k, _)| *k != "last"))
        .and_then(|(_, v)| v.as_array());
    let mut out = Vec::new();
    for row in rows.into_iter().flatten() {
        let arr = match row.as_array() {
            Some(a) => a,
            None => continue,
        };
        let (Some(ts), Some(close)) = (arr.first().and_then(as_i64), arr.get(4).and_then(as_f64))
        else {
            continue;
        };
        out.push((day_iso(ts), close));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// `day,flow_btc,flow_usd` CSV → sorted `[(day, flow_btc, flow_usd)]`.
pub fn parse_etf_csv(text: &str) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split(',').collect();
        if cols.len() != 3 {
            continue;
        }
        let day = cols[0].trim().to_string();
        if day.is_empty() {
            continue;
        }
        let (Ok(btc), Ok(usd)) = (cols[1].trim().parse::<f64>(), cols[2].trim().parse::<f64>())
        else {
            continue;
        };
        if !btc.is_finite() || !usd.is_finite() {
            continue;
        }
        out.push((day, btc, usd));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 1ML stats payload → `(capacity_btc, nodes)`; satoshis converted to BTC.
pub fn parse_1ml(payload: &serde_json::Value) -> Option<(f64, i64)> {
    let obj = payload.as_object()?;
    let data = match obj.get("data") {
        Some(d) if d.is_object() => d,
        Some(_) => return None,
        None => payload,
    };
    let cap = data
        .get("total_capacity")
        .or_else(|| data.get("capacity"))
        .and_then(as_f64)?;
    let nodes = data
        .get("node_count")
        .or_else(|| data.get("nodes"))
        .and_then(as_i64)?;
    if !cap.is_finite() {
        return None;
    }
    Some((cap / 1e8, nodes))
}

/// Monthly `(day, cpi)` → `[(day, yoy_pct)]` using the 12th prior observation.
pub fn cpi_yoy(monthly: &[(String, f64)]) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for i in 12..monthly.len() {
        let prev = monthly[i - 12].1;
        if prev != 0.0 && prev.is_finite() && monthly[i].1.is_finite() {
            out.push((monthly[i].0.clone(), (monthly[i].1 / prev - 1.0) * 100.0));
        }
    }
    out
}

/// Canonical macro column for a caller-supplied series name (FRED IDs and
/// legacy dict keys accepted; case-insensitive).
fn macro_col(name: &str) -> Option<usize> {
    match name.trim().to_ascii_lowercase().as_str() {
        "dxy" | "dtwexbgs" => Some(0),
        "m2_global_t" | "m2" | "m2sl" => Some(1),
        "fed_funds" | "fedfunds" | "dff" => Some(2),
        "cpi_yoy" | "cpi" | "cpiaucsl" => Some(3),
        _ => None,
    }
}

/// Merge macro series → `(day, dxy, m2_$T, fed_funds, cpi_yoy)` rows with
/// forward-fill; leading days with any gap are dropped. M2 arrives in $B and
/// is converted to $T here.
pub fn merge_macro(series: &[(&str, &[(String, f64)])]) -> Vec<(String, f64, f64, f64, f64)> {
    let mut days: BTreeMap<&str, [Option<f64>; 4]> = BTreeMap::new();
    for (name, rows) in series {
        let Some(col) = macro_col(name) else {
            continue;
        };
        for (d, v) in *rows {
            days.entry(d.as_str()).or_default()[col] = Some(*v);
        }
    }
    let mut out = Vec::new();
    let mut last: [Option<f64>; 4] = [None; 4];
    for (d, vals) in &days {
        for (slot, v) in last.iter_mut().zip(vals.iter()) {
            if let Some(x) = v {
                *slot = Some(*x);
            }
        }
        if let [Some(dxy), Some(m2_b), Some(fed), Some(cpi)] = last {
            out.push(((*d).to_string(), dxy, m2_b / 1000.0, fed, cpi));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fng_skips_bad_rows() {
        let payload = json!({"data":[
            {"value":"25","timestamp":"1704067200"},
            {"value":"bad","timestamp":"x"},
            {"value":"70","timestamp":"1704153600"},
        ]});
        assert_eq!(
            parse_fng(&payload),
            vec![
                ("2024-01-01".to_string(), 25),
                ("2024-01-02".to_string(), 70),
            ]
        );
    }

    #[test]
    fn funding_last_rate_wins_per_day() {
        let payload = json!([
            {"fundingTime":1704067200000_i64,"fundingRate":0.0001},
            {"fundingTime":1704096000000_i64,"fundingRate":0.0003},
            {"fundingTime":1704153600000_i64,"fundingRate":-0.0002},
            {"fundingRate":"oops"},
        ]);
        let got = parse_funding(&payload);
        let want: BTreeMap<String, f64> = [
            ("2024-01-01".to_string(), 0.0003),
            ("2024-01-02".to_string(), -0.0002),
        ]
        .into_iter()
        .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn kraken_first_pair_and_empty() {
        let payload = json!({"result":{
            "ETHXBT":[[1704067200,"0","0","0","0.052","0",0]],
            "last":1,
        }});
        assert_eq!(
            parse_kraken_ohlc(&payload),
            vec![("2024-01-01".to_string(), 0.052)]
        );
        assert_eq!(parse_kraken_ohlc(&json!({"result":{}})), Vec::new());
    }

    #[test]
    fn etf_csv_skips_bad_rows() {
        let text = "day,flow_btc,flow_usd\n2024-01-11,100.5,4600000\nbad,row\n";
        assert_eq!(
            parse_etf_csv(text),
            vec![("2024-01-11".to_string(), 100.5, 4_600_000.0)]
        );
    }

    #[test]
    fn one_ml_capacity_and_nodes() {
        let payload = json!({"data":{"total_capacity":500000000000_i64,"node_count":15000}});
        assert_eq!(parse_1ml(&payload), Some((5000.0, 15_000)));
        assert_eq!(parse_1ml(&json!({})), None);
        assert_eq!(parse_1ml(&json!({"data":"x"})), None);
    }

    #[test]
    fn cpi_yoy_uses_twelfth_prior() {
        let monthly: Vec<(String, f64)> = (0..12)
            .map(|i| (format!("2023-{0:02}-01", i + 1), 300.0))
            .chain(std::iter::once(("2024-01-01".to_string(), 309.0)))
            .collect();
        // monthly[0..12] are 2023-01..2023-12 at 300; monthly[12] is 2024-01 at 309.
        let yoy = cpi_yoy(&monthly);
        assert_eq!(yoy.len(), 1);
        assert_eq!(yoy[0].0, "2024-01-01");
        assert!((yoy[0].1 - 3.0).abs() < 1e-9);
    }

    #[test]
    fn merge_macro_forward_fills_and_converts_m2() {
        let dxy = vec![
            ("2024-01-01".to_string(), 100.0),
            ("2024-01-03".to_string(), 101.0),
        ];
        let m2 = vec![("2024-01-02".to_string(), 21_000.0)];
        let fed = vec![
            ("2024-01-01".to_string(), 5.0),
            ("2024-01-03".to_string(), 5.25),
        ];
        let cpi = vec![
            ("2024-01-01".to_string(), 3.0),
            ("2024-01-03".to_string(), 3.1),
        ];
        let got = merge_macro(&[
            ("dxy", &dxy),
            ("m2_global_t", &m2),
            ("fed_funds", &fed),
            ("cpi_yoy", &cpi),
        ]);
        // 2024-01-01 dropped (no m2 yet); 01-02 forward-fills dxy/fed/cpi; 01-03 fresh.
        assert_eq!(
            got,
            vec![
                ("2024-01-02".to_string(), 100.0, 21.0, 5.0, 3.0),
                ("2024-01-03".to_string(), 101.0, 21.0, 5.25, 3.1),
            ]
        );
    }

    #[test]
    fn day_iso_matches_known_dates() {
        // Pinned against Python `datetime.fromtimestamp(ts, UTC)` oracle,
        // cross-checked with a 142k-value sweep vs the former hand-rolled
        // conversion (full agreement, including year 1 / 9999 / negatives).
        for (ts, want) in [
            (0, "1970-01-01"),
            (1, "1970-01-01"),
            (86_399, "1970-01-01"),
            (86_400, "1970-01-02"),
            (-1, "1969-12-31"),
            (-86_400, "1969-12-31"),
            (1_704_067_200, "2024-01-01"),
            (1_704_153_600, "2024-01-02"),
            (951_782_400, "2000-02-29"),
            (1_582_934_400, "2020-02-29"),
            (68_169_600, "1972-02-29"),
            (-2_208_988_800, "1900-01-01"),
            (4_102_444_800, "2100-01-01"),
            (-62_135_596_800, "0001-01-01"),
            (253_402_300_799, "9999-12-31"),
        ] {
            assert_eq!(super::day_iso(ts), want, "mismatch at ts={}", ts);
        }
    }
}
