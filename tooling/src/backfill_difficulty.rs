pub const DIFF_SQL: &str = "65535 * pow(2, 208) / nullIf(bitAnd(bits, 16777215) * pow(256, toInt32(bitShiftRight(bits, 24)) - 3), 0)";

fn first_f64(row: &serde_json::Value) -> f64 {
    row.as_object().and_then(|o| o.values().next()).and_then(|v| v.as_f64()).or_else(|| {
        row.as_object().and_then(|o| o.values().next()).and_then(|v| v.as_str()).and_then(|s| s.parse().ok())
    }).unwrap_or(0.0)
}

fn first_u64(row: &serde_json::Value) -> u64 {
    first_f64(row) as u64
}

fn first_str(row: &serde_json::Value) -> String {
    row.as_object().and_then(|o| o.values().next()).map(|v| {
        if let Some(s) = v.as_str() { s.to_string() } else { v.to_string() }
    }).unwrap_or_default()
}

fn last_f64(row: &serde_json::Value) -> f64 {
    row.as_object().and_then(|o| o.values().last()).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

async fn one<C: crate::ch::ChOps>(ch: &C, sql: &str) -> Result<serde_json::Value, String> {
    ch.q(sql).await?.into_iter().next().ok_or_else(|| format!("empty result: {sql}"))
}

async fn snapshot<C: crate::ch::ChOps>(ch: &C, label: &str) -> Result<(u64, u64, f64, u64, u64), String> {
    let base_distinct = first_u64(&one(ch, "SELECT uniqExact((height, hash)) FROM bitcoin.blocks_v2").await?);
    let base_n = first_u64(&one(ch, "SELECT count() FROM bitcoin.blocks_v2").await?);
    let base_reward = first_f64(&one(ch, "SELECT sum(reward_sat) FROM bitcoin.blocks_v2 FINAL").await?);
    let mv_d = first_u64(&one(ch, "SELECT count() FROM bitcoin.mv_blocks_daily").await?);
    let mv_h = first_u64(&one(ch, "SELECT countMerge(block_count) FROM bitcoin.mv_blocks_hourly").await?);
    println!("[{label}] base_distinct={base_distinct} base_rows={base_n} base_reward_sat={base_reward} mv_daily={mv_d} mv_hourly_count={mv_h}");
    Ok((base_distinct, base_n, base_reward, mv_d, mv_h))
}

pub async fn run<C: crate::ch::ChOps>(ch: &C, execute: bool) -> Result<(), String> {
    let before = snapshot(ch, "before").await?;
    let zero_d = first_u64(&one(ch, "SELECT count() FROM bitcoin.blocks_v2 WHERE difficulty = 0").await?);
    println!("rows with difficulty 0: {zero_d}");
    let max_h = first_u64(&one(ch, "SELECT max(height) FROM bitcoin.blocks_v2").await?);
    println!("max height: {max_h}");

    if !execute {
        println!("dry run: re-run with --execute to apply");
        return Ok(());
    }

    let day_min = first_str(&one(ch, "SELECT min(day) FROM bitcoin.mv_blocks_daily").await?);
    let day_max = first_str(&one(ch, "SELECT max(day) FROM bitcoin.mv_blocks_daily").await?);
    println!("wiping MV day/hour rows {day_min}..{day_max}");
    ch.cmd(&format!("ALTER TABLE bitcoin.mv_blocks_daily DELETE WHERE day BETWEEN '{day_min}' AND '{day_max}' SETTINGS mutations_sync = 1")).await?;
    ch.cmd(&format!("ALTER TABLE bitcoin.mv_blocks_hourly DELETE WHERE hour BETWEEN '{day_min} 00:00:00' AND '{day_max} 23:00:00' SETTINGS mutations_sync = 1")).await?;
    let wiped_d = first_u64(&one(ch, "SELECT count() FROM bitcoin.mv_blocks_daily").await?);
    let wiped_h = first_u64(&one(ch, "SELECT countMerge(block_count) FROM bitcoin.mv_blocks_hourly").await?);
    if wiped_d != 0 || wiped_h != 0 {
        return Err(format!("MV wipe failed: daily={wiped_d} hourly={wiped_h}"));
    }
    println!("MV rows wiped, verified 0");

    let insert_sql = format!("INSERT INTO bitcoin.blocks_v2 SELECT height, hash, timestamp, size, weight, version, bits, nonce, merkle_root, prev_hash, tx_count, {DIFF_SQL} AS difficulty, chainwork, reward_sat, fee_total_sat, interval_sec, now() AS updated_at FROM bitcoin.blocks_v2 FINAL");
    if let Err(e) = ch.cmd(&insert_sql).await {
        println!("INSERT raised {e}; verifying state anyway");
    }
    println!("base re-insert attempted; verifying");

    for _ in 0..60 {
        let n = first_u64(&one(ch, "SELECT count() FROM bitcoin.mv_blocks_daily").await?);
        if n >= before.3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    let after = snapshot(ch, "after").await?;
    if after.0 != before.0 { return Err(format!("distinct keys changed {} -> {}", before.0, after.0)); }
    if after.1 != after.0 + before.1 { return Err(format!("row count invariant failed: {:?}", after)); }
    if after.2 != before.2 { return Err(format!("reward invariant failed: {} vs {}", after.2, before.2)); }
    if after.3 != before.3 { return Err(format!("mv daily changed {} -> {}", before.3, after.3)); }
    if after.4 != before.4 { return Err(format!("mv hourly changed {} -> {}", before.4, after.4)); }
    let zero_left = first_u64(&one(ch, "SELECT count() FROM bitcoin.blocks_v2 FINAL WHERE difficulty = 0").await?);
    if zero_left != 0 {
        return Err(format!("rows still at difficulty 0: {zero_left}"));
    }
    let sample = ch.q("SELECT day, avgMerge(avg_difficulty) FROM bitcoin.mv_blocks_daily GROUP BY day ORDER BY day DESC LIMIT 3").await?;
    println!("latest avg_difficulty: {sample:?}");
    if sample.is_empty() || sample.iter().any(|r| last_f64(r) <= 0.0) {
        return Err("difficulty sample not sane".into());
    }
    println!("BACKFILL OK");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ch::{ChClient, ChOps};
    use serde_json::{json, Value};
    use std::cell::RefCell;

    struct Fake {
        script: RefCell<Vec<(String, Vec<Vec<Value>>)>>,
        pub cmds: RefCell<Vec<String>>,
        pub inserts: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(pairs: Vec<(&str, Vec<Vec<Value>>)>) -> Self {
            Fake {
                script: RefCell::new(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()),
                cmds: RefCell::new(vec![]),
                inserts: RefCell::new(vec![]),
            }
        }
        fn canned(rows: Vec<Value>) -> Vec<Vec<Value>> {
            vec![rows]
        }
    }

    impl ChOps for Fake {
        async fn q(&self, sql: &str) -> Result<Vec<Value>, String> {
            let mut s = self.script.borrow_mut();
            for (k, queue) in s.iter_mut() {
                if sql.contains(k.as_str()) && !queue.is_empty() {
                    return Ok(queue.remove(0));
                }
            }
            Err(format!("unstubbed query: {sql}"))
        }
        async fn cmd(&self, sql: &str) -> Result<(), String> {
            self.cmds.borrow_mut().push(sql.to_string());
            Ok(())
        }
        async fn insert(&self, table: &str, columns: &[&str], rows: &[Value]) -> Result<(), String> {
            self.inserts.borrow_mut().push(crate::ch::insert_body(table, columns, rows));
            Ok(())
        }
    }

    fn one(n: serde_json::Value) -> Vec<Value> {
        vec![json!({"x": n})]
    }

    #[test]
    fn diff_sql_contains_bitand() {
        assert!(DIFF_SQL.contains("bitAnd(bits"));
    }

    #[test]
    fn dry_run_writes_nothing() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let fake = Fake::new(vec![
            ("uniqExact", Fake::canned(one(json!(5)))),
            ("count() FROM bitcoin.blocks_v2", Fake::canned(one(json!(10)))),
            ("sum(reward_sat)", Fake::canned(one(json!(1500000000000u64)))),
            ("count() FROM bitcoin.mv_blocks_daily", Fake::canned(one(json!(2)))),
            ("countMerge(block_count)", Fake::canned(one(json!(3)))),
            ("WHERE difficulty = 0", Fake::canned(one(json!(3)))),
            ("max(height)", Fake::canned(one(json!(100)))),
        ]);
        let r = rt.block_on(run(&fake, false));
        assert!(r.is_ok(), "{r:?}");
        assert!(fake.cmds.borrow().is_empty(), "{:?}", fake.cmds.borrow());
        assert!(fake.inserts.borrow().is_empty());
    }

    #[test]
    fn execute_path_reaches_backfill_ok() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let r_val = json!(1500000000000u64);
        let fake = Fake::new(vec![
            ("uniqExact", vec![one(json!(5)), one(json!(5))]),
            ("WHERE difficulty = 0", vec![one(json!(3)), one(json!(0))]),
            ("count() FROM bitcoin.blocks_v2", vec![one(json!(10)), one(json!(15))]),
            ("sum(reward_sat)", vec![one(r_val.clone()), one(r_val)]),
            ("count() FROM bitcoin.mv_blocks_daily", vec![one(json!(2)), one(json!(0)), one(json!(2)), one(json!(2))]),
            ("countMerge(block_count)", vec![one(json!(3)), one(json!(0)), one(json!(3))]),
            ("max(height)", vec![one(json!(100))]),
            ("min(day)", vec![one(json!("2024-01-01"))]),
            ("max(day)", vec![one(json!("2024-01-02"))]),
            ("avgMerge(avg_difficulty)", vec![vec![
                json!({"day": "2024-01-02", "avg": 1.5}),
                json!({"day": "2024-01-01", "avg": 2.0}),
            ]]),
        ]);
        let r = rt.block_on(run(&fake, true));
        assert!(r.is_ok(), "{r:?}");
        let cmds = fake.cmds.borrow();
        assert_eq!(cmds.iter().filter(|c| c.contains("DELETE")).count(), 2, "{cmds:?}");
        assert!(cmds.iter().any(|c| c.contains("bitAnd(bits")), "{cmds:?}");
        assert!(fake.inserts.borrow().is_empty());
    }
}
