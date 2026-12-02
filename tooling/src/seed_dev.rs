use crate::ch::ChClient;
use chrono::{NaiveDate, Utc};
use rand::{Rng, SeedableRng};
use rand::rngs::StdRng;
use serde_json::{json, Value};

const SAT: f64 = 100_000_000.0;

fn genesis() -> NaiveDate { NaiveDate::from_ymd_opt(2009, 1, 3).unwrap() }
fn pizza_day() -> NaiveDate { NaiveDate::from_ymd_opt(2010, 5, 22).unwrap() }
fn cutoff_2009() -> NaiveDate { NaiveDate::from_ymd_opt(2009, 10, 1).unwrap() }

pub fn price_for(day: NaiveDate) -> f64 {
    let days = (day - genesis()).num_days().max(0);
    let mut base = 0.0005 * ((days as f64) / 160.0).exp();
    if day < cutoff_2009() {
        base = 0.0;
    }
    let mut rng = StdRng::seed_from_u64(days as u64);
    let noise = 1.0 + (rng.gen::<f64>() - 0.5) * 0.12;
    let mut p = base * noise;
    if day >= pizza_day() {
        p = p.max(0.0025 * (1.0 + days as f64 / 5000.0));
    }
    let p = p.max(0.0);
    if p < 1.0 { (p * 1e6).round() / 1e6 } else { (p * 1e4).round() / 1e4 }
}

pub fn sma(vals: &[f64], n: usize) -> Vec<f64> {
    let mut out = vec![];
    let mut sum = 0.0;
    for (i, v) in vals.iter().enumerate() {
        sum += v;
        if i >= n {
            sum -= vals[i - n];
        }
        out.push(sum / (i.min(n - 1) + 1) as f64);
    }
    out
}

pub fn ema(vals: &[f64], n: usize) -> Vec<f64> {
    let k = 2.0 / (n as f64 + 1.0);
    let mut out = vec![];
    let mut e = vals.first().copied().unwrap_or(0.0);
    for (i, v) in vals.iter().enumerate() {
        e = if i == 0 { *v } else { v * k + e * (1.0 - k) };
        out.push(e);
    }
    out
}

pub fn rsi(vals: &[f64], n: usize) -> Vec<f64> {
    if vals.len() <= n {
        return vec![50.0; vals.len()];
    }
    let mut out = vec![0.0; vals.len()];
    let gains: Vec<f64> = (1..vals.len()).map(|i| (vals[i] - vals[i - 1]).max(0.0)).collect();
    let losses: Vec<f64> = (1..vals.len()).map(|i| (vals[i - 1] - vals[i]).max(0.0)).collect();
    let mut ag: f64 = gains[..n].iter().sum::<f64>() / n as f64;
    let mut al: f64 = losses[..n].iter().sum::<f64>() / n as f64;
    out[n] = if al == 0.0 { if ag == 0.0 { 50.0 } else { 100.0 } } else { 100.0 - 100.0 / (1.0 + ag / al) };
    for i in (n + 1)..vals.len() {
        ag = (ag * (n as f64 - 1.0) + gains[i - 1]) / n as f64;
        al = (al * (n as f64 - 1.0) + losses[i - 1]) / n as f64;
        out[i] = if al == 0.0 { if ag == 0.0 { 50.0 } else { 100.0 } } else { 100.0 - 100.0 / (1.0 + ag / al) };
    }
    for i in 0..n {
        out[i] = 50.0;
    }
    out
}

pub fn risk_row(mvrv: f64, nupl: f64, sopr: f64, puell: f64, mayer: f64) -> (f64, String) {
    let clamp = |x: f64| x.clamp(0.0, 100.0);
    let r_m = clamp((mvrv - 0.8) / 2.5 * 100.0);
    let r_n = clamp((nupl + 0.2) / 0.8 * 100.0);
    let r_s = clamp((sopr - 0.97) / 0.1 * 100.0);
    let r_p = clamp((puell - 0.5) / 1.5 * 100.0);
    let r_my = clamp((mayer - 0.6) / 1.8 * 100.0);
    let risk = (r_m + r_n + r_s + r_p + r_my) / 5.0;
    let regime = if risk > 60.0 { "risk-on" } else if risk > 35.0 { "neutral" } else { "risk-off" };
    (risk, regime.to_string())
}

fn day_str(d: &NaiveDate) -> String { d.format("%Y-%m-%d").to_string() }

fn num(row: &Value, key: &str) -> f64 {
    row.get(key).and_then(|v| v.as_f64()).or_else(|| {
        row.get(key).and_then(|v| v.as_str()).and_then(|s| s.parse().ok())
    }).unwrap_or(0.0)
}

pub async fn run(ch: &ChClient, limit_days: usize) -> Result<(), String> {
    let rows = ch.query("SELECT day, countMerge(block_count), sumMerge(reward_sum) FROM bitcoin.mv_blocks_daily GROUP BY day ORDER BY day").await?;
    if rows.is_empty() {
        return Err("no mv_blocks_daily — decoder/seed chain first".into());
    }
    let mut days: Vec<NaiveDate> = vec![];
    let mut rewards: Vec<f64> = vec![];
    for r in &rows {
        let d = r.get("day").and_then(|v| v.as_str()).unwrap_or("");
        days.push(NaiveDate::parse_from_str(d, "%Y-%m-%d").map_err(|e| format!("parse day {d}: {e}"))?);
        rewards.push(num(r, "sumMerge(reward_sum)") / SAT);
    }
    if limit_days > 0 && limit_days < days.len() {
        days.truncate(limit_days);
        rewards.truncate(limit_days);
    }
    println!("seeding {} days {}..{}", days.len(), day_str(&days[0]), day_str(&days[days.len() - 1]));
    let now = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();

    let mut supply = vec![];
    let mut run_sum = 0.0;
    for r in &rewards {
        run_sum += r;
        supply.push(run_sum);
    }
    let closes: Vec<f64> = days.iter().map(|d| price_for(*d)).collect();

    // price daily + hourly
    let mut daily_rows = vec![];
    for (i, d) in days.iter().enumerate() {
        let cl = closes[i];
        let o = if i > 0 { closes[i - 1] } else { cl };
        daily_rows.push(json!({"source": "binance", "symbol": "BTCUSDT", "day": day_str(d),
            "open": o, "high": o.max(cl) * 1.02, "low": o.min(cl) * 0.98, "close": cl, "volume": (10 + i) as u64}));
    }
    ch.command("ALTER TABLE bitcoin.price_ohlc_daily DELETE WHERE symbol = 'BTCUSDT' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("bitcoin.price_ohlc_daily", &["source", "symbol", "day", "open", "high", "low", "close", "volume"], &daily_rows).await?;
    println!("price_ohlc_daily: {}", daily_rows.len());

    let mut hourly_rows = vec![];
    for (i, d) in days.iter().enumerate() {
        let cl = closes[i];
        let prev = if i > 0 { closes[i - 1] } else { cl };
        for h in [0, 6, 12, 18] {
            let px = prev + (cl - prev) * (h as f64 / 24.0);
            hourly_rows.push(json!({"source": "binance", "symbol": "BTCUSDT",
                "ts": format!("{} {:02}:00:00", day_str(d), h),
                "open": px, "high": px * 1.005, "low": px * 0.995, "close": px, "volume": 1.0}));
        }
    }
    ch.command("ALTER TABLE bitcoin.price_ohlc_hourly DELETE WHERE symbol = 'BTCUSDT' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("bitcoin.price_ohlc_hourly", &["source", "symbol", "ts", "open", "high", "low", "close", "volume"], &hourly_rows).await?;
    println!("price_ohlc_hourly: {}", hourly_rows.len());

    // price tech
    let s20 = sma(&closes, 20);
    let s50 = sma(&closes, 50);
    let s200 = sma(&closes, 200);
    let e21 = ema(&closes, 21);
    let mayer: Vec<f64> = closes.iter().enumerate().map(|(i, cl)| if s200[i] != 0.0 { cl / s200[i] } else { 1.0 }).collect();
    let mut ath = vec![]; let mut dd = vec![]; let mut athd = vec![];
    let mut peak: f64 = 0.0;
    for cl in &closes {
        peak = peak.max(*cl);
        ath.push(peak);
        dd.push(if peak != 0.0 { (cl - peak) / peak } else { 0.0 });
        athd.push(if peak != 0.0 { (peak - cl) / peak } else { 0.0 });
    }
    let mut vol = vec![];
    for i in 0..closes.len() {
        let w0 = i.saturating_sub(29);
        let w = &closes[w0..=i];
        let m = w.iter().sum::<f64>() / w.len() as f64;
        let var = w.iter().map(|x| (x - m).powi(2)).sum::<f64>() / w.len() as f64;
        vol.push(if m != 0.0 { var.sqrt() / m } else { 0.0 });
    }
    let safe: Vec<f64> = closes.iter().map(|x| if *x > 0.0 { *x } else { 0.0001 }).collect();
    let rsi14 = rsi(&safe, 14);
    let bull: Vec<f64> = (0..days.len()).map(|i| (s20[i] * 20.0 + e21[i] * 21.0) / 41.0).collect();
    let tech_rows: Vec<Value> = (0..days.len()).map(|i| json!({
        "day": day_str(&days[i]), "close": closes[i], "sma20": s20[i], "sma50": s50[i],
        "sma200": s200[i], "ema21": e21[i], "mayer": mayer[i], "ath": ath[i],
        "drawdown": dd[i], "ath_distance": athd[i], "volatility30": vol[i],
        "rsi14": rsi14[i], "bull_support": bull[i], "updated_at": now })).collect();
    ch.command("ALTER TABLE marts.price_tech_daily DELETE WHERE day >= '2009-01-01' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("marts.price_tech_daily", &["day", "close", "sma20", "sma50", "sma200", "ema21", "mayer", "ath", "drawdown", "ath_distance", "volatility30", "rsi14", "bull_support", "updated_at"], &tech_rows).await?;
    println!("price_tech_daily done");

    // supply
    let sup_rows: Vec<Value> = (0..days.len()).map(|i| json!({
        "day": day_str(&days[i]), "supply_btc": supply[i], "issued_btc": rewards[i],
        "subsidy_btc": rewards[i],
        "inflation_annual": if supply[i] != 0.0 { rewards[i] * 365.0 / supply[i] } else { 0.0 },
        "updated_at": now })).collect();
    ch.command("ALTER TABLE marts.supply_daily DELETE WHERE day >= '2009-01-01' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("marts.supply_daily", &["day", "supply_btc", "issued_btc", "subsidy_btc", "inflation_annual", "updated_at"], &sup_rows).await?;
    println!("supply_daily done");

    // hodl
    let hodl_rows: Vec<Value> = (0..days.len()).map(|i| {
        let age = (i as f64 / days.len().max(1) as f64).min(1.0);
        let tot = supply[i] * SAT;
        let (b1d, b1w, b1m, b3m, b6m) = (tot * 0.02, tot * 0.05, tot * 0.10, tot * 0.12, tot * 0.13);
        let b1y = tot * (0.10 + 0.25 * age);
        let b2y = tot * (0.05 + 0.15 * age);
        let b5p = (tot - (b1d + b1w + b1m + b3m + b6m + b1y + b2y)).max(0.0);
        json!({"day": day_str(&days[i]), "band_1d": b1d as i64, "band_1w": b1w as i64,
            "band_1m": b1m as i64, "band_3m": b3m as i64, "band_6m": b6m as i64,
            "band_1y": b1y as i64, "band_2y": b2y as i64, "band_5y_plus": b5p as i64, "updated_at": now})
    }).collect();
    ch.command("ALTER TABLE marts.hodl_daily DELETE WHERE day >= '2009-01-01' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("marts.hodl_daily", &["day", "band_1d", "band_1w", "band_1m", "band_3m", "band_6m", "band_1y", "band_2y", "band_5y_plus", "updated_at"], &hodl_rows).await?;
    println!("hodl_daily done");

    // valuation
    let mut real_rows = vec![]; let mut mvrv_rows = vec![];
    let mut sopr_rows = vec![]; let mut puell_rows = vec![];
    for (i, d) in days.iter().enumerate() {
        let cl = if closes[i] != 0.0 { closes[i] } else { 0.0001 };
        let factor = 0.75 + 0.2 * (i as f64 / days.len().max(1) as f64);
        let rcap = supply[i] * cl * factor;
        let mcap = supply[i] * cl;
        let mvrv = if rcap != 0.0 { mcap / rcap } else { 1.0 };
        let nupl = if mcap != 0.0 { (mcap - rcap) / mcap } else { 0.0 };
        real_rows.push(json!({"day": day_str(d), "realized_cap": rcap as i64, "updated_at": now}));
        mvrv_rows.push(json!({"day": day_str(d), "mvrv": mvrv, "nupl": nupl, "updated_at": now}));
        sopr_rows.push(json!({"day": day_str(d), "sopr": 1.0 + 0.02 * ((i as f64) / 9.0).sin() + i as f64 / 20000.0, "updated_at": now}));
        puell_rows.push(json!({"day": day_str(d), "puell": 0.8 + 0.4 * (0.5 + 0.5 * ((i as f64) / 25.0).sin()), "updated_at": now}));
    }
    for (tbl, rws, cols) in [
        ("marts.realized_daily", &real_rows, &["day", "realized_cap", "updated_at"][..]),
        ("marts.mvrv_nupl_daily", &mvrv_rows, &["day", "mvrv", "nupl", "updated_at"][..]),
        ("marts.sopr_daily", &sopr_rows, &["day", "sopr", "updated_at"][..]),
        ("marts.puell_daily", &puell_rows, &["day", "puell", "updated_at"][..]),
    ] {
        ch.command(&format!("ALTER TABLE {tbl} DELETE WHERE day >= '2009-01-01' SETTINGS mutations_sync = 1")).await?;
        ch.insert_json(tbl, cols, rws).await?;
        println!("{tbl} done {}", rws.len());
    }

    // bands
    let win = |n: usize| n.min(closes.len().max(1));
    let ma2y = sma(&closes, win(730));
    let ma111 = sma(&closes, win(111));
    let ma350 = sma(&closes, win(350));
    let band_rows: Vec<Value> = (0..days.len()).map(|i| {
        let cl = if closes[i] != 0.0 { closes[i] } else { 0.0001 };
        let m200w = if s200[i] != 0.0 { s200[i] } else { cl };
        let m2 = if ma2y[i] != 0.0 { ma2y[i] } else { cl };
        let m111 = if ma111[i] != 0.0 { ma111[i] } else { cl };
        let m350 = if ma350[i] != 0.0 { ma350[i] } else { cl };
        json!({"day": day_str(&days[i]), "ma200w": m200w, "heat_200w": cl / m200w,
            "ma2y": m2, "ma2y_x5": m2 * 5.0, "ma111": m111, "ma350": m350, "ma350_x2": m350 * 2.0,
            "cvdd_proxy": (m200w + m2) / 2.0 * 0.9, "balanced_proxy": (m200w + m2) / 2.0, "updated_at": now})
    }).collect();
    ch.command("ALTER TABLE marts.bands_daily DELETE WHERE day >= '2009-01-01' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("marts.bands_daily", &["day", "ma200w", "heat_200w", "ma2y", "ma2y_x5", "ma111", "ma350", "ma350_x2", "cvdd_proxy", "balanced_proxy", "updated_at"], &band_rows).await?;
    println!("bands_daily done");

    // risk
    let risk_rows: Vec<Value> = (0..days.len()).map(|i| {
        let mvrv = mvrv_rows[i].get("mvrv").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let nupl = mvrv_rows[i].get("nupl").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let sopr = sopr_rows[i].get("sopr").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let pu = puell_rows[i].get("puell").and_then(|v| v.as_f64()).unwrap_or(0.8);
        let (risk, regime) = risk_row(mvrv, nupl, sopr, pu, mayer[i]);
        let comp = |x: f64, lo: f64, hi: f64| ((x - lo) / hi * 100.0).clamp(0.0, 100.0);
        json!({"day": day_str(&days[i]), "risk": risk,
            "risk_mvrv": comp(mvrv, 0.8, 2.5), "risk_nupl": comp(nupl, -0.2, 0.8),
            "risk_sopr": comp(sopr, 0.97, 0.1), "risk_puell": comp(pu, 0.5, 1.5),
            "risk_mayer": comp(mayer[i], 0.6, 1.8), "regime": regime, "updated_at": now})
    }).collect();
    ch.command("ALTER TABLE marts.risk_daily DELETE WHERE day >= '2009-01-01' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("marts.risk_daily", &["day", "risk", "risk_mvrv", "risk_nupl", "risk_sopr", "risk_puell", "risk_mayer", "regime", "updated_at"], &risk_rows).await?;
    println!("risk_daily done");

    // issuance
    let iss_rows: Vec<Value> = (0..days.len()).map(|i| {
        let h: u64 = 43181 + i as u64 * 144;
        let halvings = h / 210000;
        let sub = 50.0 * SAT / (2u64.pow(halvings.min(63) as u32) as f64);
        let s2f = if supply[i] != 0.0 { supply[i] / (rewards[i] * 365.0 + 1.0) } else { 0.0 };
        json!({"day": day_str(&days[i]), "height": h, "subsidy_sat": sub as i64,
            "s2f": s2f, "s2f_fair": if closes[i] != 0.0 { closes[i] * 1.1 } else { 0.001 },
            "next_halving_days": (210000 - (h % 210000)) / 144, "updated_at": now})
    }).collect();
    ch.command("ALTER TABLE marts.issuance_daily DELETE WHERE day >= '2009-01-01' SETTINGS mutations_sync = 1").await?;
    ch.insert_json("marts.issuance_daily", &["day", "height", "subsidy_sat", "s2f", "s2f_fair", "next_halving_days", "updated_at"], &iss_rows).await?;
    println!("issuance_daily done");
    println!("SEED OK");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn price_genesis_zero() {
        assert_eq!(price_for(d(2009, 1, 3)), 0.0);
        assert_eq!(price_for(d(2009, 6, 1)), 0.0);
    }

    #[test]
    fn price_late_above_floor() {
        assert!(price_for(d(2010, 5, 22)) > 0.0025);
    }

    #[test]
    fn price_deterministic() {
        assert_eq!(price_for(d(2010, 1, 15)), price_for(d(2010, 1, 15)));
    }

    #[test]
    fn sma_known_vector() {
        assert_eq!(sma(&[1.0, 2.0, 3.0, 4.0, 5.0], 2), vec![1.0, 1.5, 2.5, 3.5, 4.5]);
    }

    #[test]
    fn ema_known_vector() {
        let e = ema(&[1.0, 2.0, 3.0], 2);
        assert_eq!(e.len(), 3);
        assert!((e[0] - 1.0).abs() < 1e-12);
        assert!((e[1] - 1.6666666666666667).abs() < 1e-9);
    }

    #[test]
    fn rsi_flat_is_50() {
        let r = rsi(&[1.0; 20], 14);
        assert_eq!(r.len(), 20);
        assert!(r.iter().all(|&x| (x - 50.0).abs() < 1e-9));
    }

    #[test]
    fn risk_row_bounds() {
        let (risk, regime) = risk_row(1.0, 0.0, 1.0, 0.8, 1.0);
        assert!((0.0..=100.0).contains(&risk), "{risk}");
        assert!(["risk-on", "neutral", "risk-off"].contains(&regime.as_str()));
        let (hi, rhi) = risk_row(5.0, 0.9, 1.5, 3.0, 3.0);
        assert_eq!(rhi, "risk-on");
        assert!(hi > risk);
        let (lo, rlo) = risk_row(0.5, -0.5, 0.9, 0.1, 0.2);
        assert_eq!(rlo, "risk-off");
        assert!(lo < risk);
    }
}
