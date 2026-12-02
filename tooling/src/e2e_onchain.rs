use crate::ch::ChOps;
use serde_json::{json, Value};
use std::path::PathBuf;

pub const DDL_FILES: [&str; 11] = [
    "03_schema_v2.sql", "04_projections.sql", "05_mvs.sql", "06_marts.sql",
    "08_extended_mvs.sql", "09_derived_marts.sql", "10_extra_indexes.sql",
    "11_cdd.sql", "12_external_marts.sql", "13_address_usd.sql", "14_alt_total.sql",
];

pub const FIXTURE_BLOCKS: [(u64, &str, u64); 3] = [
    (0, "2024-01-01 00:00:00", 100_000),
    (1, "2024-01-01 01:00:00", 200_000),
    (2, "2024-01-02 00:00:00", 50_000),
];

const SKEWED_HOURS: [&str; 3] = ["2023-12-31 21:00:00", "2023-12-31 22:00:00", "2024-01-01 21:00:00"];
const SKEWED_DAYS: [&str; 2] = ["2023-12-31", "2024-01-01"];
const EXPECT_SUBSIDY_BTC: f64 = 150.0;
const EXPECT_FEES_BTC: f64 = 0.0035;
const SAT: u64 = 100_000_000;
const SUBSIDY_SAT: u64 = 50 * SAT;

pub const BLOCK_COLS: [&str; 17] = ["height", "hash", "timestamp", "size", "weight", "version", "bits", "nonce", "merkle_root", "prev_hash", "tx_count", "difficulty", "chainwork", "reward_sat", "fee_total_sat", "interval_sec", "updated_at"];
pub const TX_COLS: [&str; 17] = ["txid", "block_height", "block_hash", "timestamp", "version", "locktime", "size", "weight", "vin_count", "vout_count", "is_coinbase", "total_out_sat", "input_total_sat", "fee_sat", "fee_rate_sat_vbyte", "is_change_heavy", "updated_at"];

pub fn split_statements(sql: &str) -> Vec<String> {
    let stripped: Vec<&str> = sql.lines().filter(|ln| !ln.trim_start().starts_with("--")).collect();
    stripped.join("\n").split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn q_list(items: &[&str]) -> String {
    items.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ")
}

pub fn cleanup_statements() -> Vec<String> {
    let mut hours = vec!["2024-01-01 00:00:00", "2024-01-01 01:00:00", "2024-01-02 00:00:00"];
    hours.extend(SKEWED_HOURS);
    let mut days = vec!["2024-01-01", "2024-01-02"];
    days.extend(SKEWED_DAYS);
    let hour_list = q_list(&hours);
    let day_list = q_list(&days);
    vec![
        "ALTER TABLE bitcoin.blocks_v2 DELETE WHERE hash LIKE 'e2e%'".into(),
        "ALTER TABLE bitcoin.transactions_v2 DELETE WHERE txid LIKE 'txe2e%'".into(),
        format!("ALTER TABLE bitcoin.mv_blocks_hourly DELETE WHERE hour IN ({hour_list})"),
        format!("ALTER TABLE bitcoin.mv_tx_fee_hourly DELETE WHERE hour IN ({hour_list})"),
        format!("ALTER TABLE bitcoin.mv_flow_hourly DELETE WHERE hour IN ({hour_list})"),
        format!("ALTER TABLE bitcoin.mv_blocks_daily DELETE WHERE day IN ({day_list})"),
        format!("ALTER TABLE bitcoin.mv_tx_fee_daily DELETE WHERE day IN ({day_list})"),
        format!("ALTER TABLE bitcoin.mv_flow_daily DELETE WHERE day IN ({day_list})"),
    ]
}

pub fn fixture_rows() -> (Vec<Value>, Vec<Value>) {
    let now = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let blocks = FIXTURE_BLOCKS.iter().map(|(h, tstr, fee)| {
        let prev = if *h == 0 { "00".repeat(32) } else { format!("e2e{:064}", h - 1) };
        json!({
            "height": h, "hash": format!("e2e{h:064}"), "timestamp": tstr,
            "size": 1000, "weight": 4000, "version": 1, "bits": 0x1D00FFFFu64,
            "nonce": 12345, "merkle_root": "00".repeat(32), "prev_hash": prev,
            "tx_count": 2, "difficulty": 1.0, "chainwork": "",
            "reward_sat": SUBSIDY_SAT, "fee_total_sat": fee,
            "interval_sec": if *h == 0 { 600 } else { 3600 }, "updated_at": now,
        })
    }).collect();
    let txs = FIXTURE_BLOCKS.iter().map(|(h, tstr, fee)| {
        json!({
            "txid": format!("txe2e{h}"), "block_height": h, "block_hash": format!("e2e{h:064}"),
            "timestamp": tstr, "version": 2, "locktime": 0, "size": 250, "weight": 1000,
            "vin_count": 1, "vout_count": 2, "is_coinbase": 0,
            "total_out_sat": SAT, "input_total_sat": SAT + fee, "fee_sat": fee,
            "fee_rate_sat_vbyte": (*fee as f64 / 250.0 * 10000.0).round() / 10000.0,
            "is_change_heavy": 0, "updated_at": now,
        })
    }).collect();
    (blocks, txs)
}

fn first_f64(row: &Value) -> f64 {
    row.as_object().and_then(|o| o.values().next())
        .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0.0)
}

async fn one<C: ChOps>(ch: &C, sql: &str) -> Result<Value, String> {
    ch.q(sql).await?.into_iter().next().ok_or_else(|| format!("empty result: {sql}"))
}

async fn step_apply_ddl<C: ChOps>(ch: &C, init_dir: &std::path::Path) -> Result<(), String> {
    println!("== apply-ddl ==");
    for name in DDL_FILES {
        let sql = std::fs::read_to_string(init_dir.join(name)).map_err(|e| format!("read {name}: {e}"))?;
        let stmts = split_statements(&sql);
        let (mut ok, mut fail) = (0, 0);
        let t0 = std::time::Instant::now();
        for s in &stmts {
            match ch.cmd(s).await {
                Ok(()) => ok += 1,
                Err(e) => {
                    fail += 1;
                    println!("  [{name}] STATEMENT FAILED: {}\n  SQL: {}", e.chars().take(200).collect::<String>(), s.chars().take(160).collect::<String>());
                }
            }
        }
        println!("  [{name}] {ok} ok, {fail} failed ({} stmts, {:.0}ms)", stmts.len(), t0.elapsed().as_secs_f64() * 1000.0);
        if fail > 0 {
            return Err(format!("DDL failed for {name}: {fail} statement(s)"));
        }
    }
    println!("apply-ddl: PASS");
    Ok(())
}

async fn step_seed<C: ChOps>(ch: &C) -> Result<(), String> {
    println!("== seed ==");
    for stmt in cleanup_statements() {
        let full = format!("{stmt} SETTINGS mutations_sync = 1");
        if let Err(e) = ch.cmd(&full).await {
            println!("  [seed-cleanup] ignored: {}", e.chars().take(120).collect::<String>());
        }
    }
    for t in ["bitcoin.mv_blocks_hourly", "bitcoin.mv_tx_fee_hourly", "bitcoin.mv_flow_hourly",
              "bitcoin.mv_blocks_daily", "bitcoin.mv_tx_fee_daily", "bitcoin.mv_flow_daily"] {
        if let Err(e) = ch.cmd(&format!("OPTIMIZE TABLE {t} FINAL")).await {
            println!("  [optimize] ignored: {}", e.chars().take(120).collect::<String>());
        }
    }
    let (blocks, txs) = fixture_rows();
    ch.insert("bitcoin.blocks_v2", &BLOCK_COLS, &blocks).await?;
    ch.insert("bitcoin.transactions_v2", &TX_COLS, &txs).await?;
    println!("seed: PASS (3 blocks_v2 rows, 3 transactions_v2 rows)");

    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    for (tbl, want) in [("bitcoin.mv_blocks_daily", 2u64), ("bitcoin.mv_tx_fee_daily", 2), ("bitcoin.mv_flow_daily", 2)] {
        let mut got = 0;
        for _ in 0..30 {
            got = first_f64(&one(ch, &format!("SELECT count() FROM {tbl}")).await?) as u64;
            if got >= want {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        if got < want {
            return Err(format!("seed FAILED: {tbl} auto-populate got {got}, want >={want}"));
        }
    }
    println!("seed: PASS (daily MVs auto-populated from base inserts)");
    Ok(())
}

async fn api_login(client: &reqwest::Client, base: &str, user: &str, pass: &str) -> Result<String, String> {
    let res = client.post(format!("{base}/api/v1/auth/login"))
        .json(&json!({"username": user, "password": pass}))
        .send().await.map_err(|e| format!("login request: {e}"))?;
    let status = res.status();
    let body: Value = res.json().await.map_err(|e| format!("login body: {e}"))?;
    if !status.is_success() {
        return Err(format!("login {status}: {body}"));
    }
    body.get("access_token").and_then(|v| v.as_str()).map(|s| s.to_string())
        .ok_or_else(|| "login: no access_token".to_string())
}

async fn api_register(client: &reqwest::Client, base: &str) -> Result<(), String> {
    let res = client.post(format!("{base}/api/v1/auth/register"))
        .json(&json!({"username": "admin", "password": "adminadminadmin", "email": "admin@example.com"}))
        .send().await.map_err(|e| format!("register request: {e}"))?;
    if res.status().is_success() || res.status().as_u16() == 409 {
        return Ok(());
    }
    Err(format!("register {}", res.status()))
}

async fn api_series(client: &reqwest::Client, base: &str, token: &str, metric: &str, from: &str, to: &str) -> Result<(u16, Value), String> {
    let res = client.get(format!("{base}/api/v1/metrics/{metric}/series"))
        .query(&[("from", from), ("to", to)])
        .bearer_auth(token)
        .send().await.map_err(|e| format!("series request: {e}"))?;
    let status = res.status().as_u16();
    let body: Value = res.json().await.map_err(|e| format!("series body: {e}"))?;
    Ok((status, body))
}

async fn step_check<C: ChOps>(ch: &C, api_base: &str) -> Result<(), String> {
    println!("== check ==");
    let mut failures: Vec<String> = vec![];
    let mut check = |name: &str, cond: bool, detail: String| {
        println!("  [{}] {name} {detail}", if cond { "PASS" } else { "FAIL" });
        if !cond {
            failures.push(name.to_string());
        }
    };

    let n_hours = first_f64(&one(ch, "SELECT count() FROM bitcoin.mv_blocks_hourly").await?) as u64;
    check("mv_blocks_hourly rows", n_hours == 3, format!("(got {n_hours})"));
    let n_blocks = first_f64(&one(ch, "SELECT countMerge(block_count) FROM bitcoin.mv_blocks_hourly").await?) as u64;
    check("mv_blocks_hourly countMerge == 3", n_blocks == 3, format!("(got {n_blocks})"));
    let n_tx = first_f64(&one(ch, "SELECT countMerge(tx_count) FROM bitcoin.mv_tx_fee_hourly").await?) as u64;
    check("mv_tx_fee_hourly countMerge == 3", n_tx == 3, format!("(got {n_tx})"));

    let subsidy = first_f64(&one(ch, "SELECT sumMerge(reward_sum) / 1e8 FROM bitcoin.mv_blocks_hourly").await?);
    check("golden subsidy 150 BTC", (subsidy - EXPECT_SUBSIDY_BTC).abs() < 1e-9, format!("(got {subsidy})"));
    let fees = first_f64(&one(ch, "SELECT sumMerge(fee_sum) / 1e8 FROM bitcoin.mv_tx_fee_hourly").await?);
    check("golden fees 0.0035 BTC", (fees - EXPECT_FEES_BTC).abs() < 1e-9, format!("(got {fees})"));

    let day1 = first_f64(&one(ch, "SELECT countMerge(block_count) FROM bitcoin.mv_blocks_daily WHERE day = '2024-01-01'").await?) as u64;
    let day2 = first_f64(&one(ch, "SELECT countMerge(block_count) FROM bitcoin.mv_blocks_daily WHERE day = '2024-01-02'").await?) as u64;
    check("daily rollup 2 blocks day1 / 1 block day2", day1 == 2 && day2 == 1, format!("(got {day1}/{day2})"));

    let base = first_f64(&one(ch, "SELECT sumMerge(reward_sum) / 1e8 FROM bitcoin.mv_blocks_daily").await?);
    let flow = first_f64(&one(ch, "SELECT sumMerge(transfer_sum) / 1e8 FROM bitcoin.mv_flow_daily WHERE day = '2024-01-02'").await?);
    let expect_nvt = base / flow;

    let client = reqwest::Client::new();
    let token = match api_login(&client, api_base, "admin", "admin").await {
        Ok(t) => t,
        Err(_) => {
            api_register(&client, api_base).await?;
            api_login(&client, api_base, "admin", "adminadminadmin").await?
        }
    };
    check("api login 200", true, String::new());
    let (status, body) = api_series(&client, api_base, &token, "blocks_hourly", "2024-01-01T00:00:00", "2024-01-02T05:00:00").await?;
    let points = body.get("points").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
    let stale = body.get("stale").and_then(|v| v.as_bool()).unwrap_or(true);
    check("api blocks_hourly 200 + points + stale False",
        status == 200 && points >= 3 && !stale,
        format!("(status={status}, body={})", body.to_string().chars().take(160).collect::<String>()));

    let (nvt_status, nvt_body) = api_series(&client, api_base, &token, "nvt_daily", "2024-01-02", "2024-01-02").await?;
    let got_nvt = nvt_body.get("points").and_then(|v| v.as_array()).and_then(|a| a.first())
        .and_then(|p| p.get("v")).and_then(|v| v.as_f64());
    check("nvt_daily supply from genesis baseline",
        nvt_status == 200 && got_nvt.map(|g| (g - expect_nvt).abs() < 1e-9).unwrap_or(false),
        format!("(registry={got_nvt:?}, baseline={expect_nvt})"));

    let t0 = std::time::Instant::now();
    let (status30, _) = api_series(&client, api_base, &token, "blocks_hourly", "2023-12-03T00:00:00", "2024-01-01T05:00:00").await?;
    let dt_ms = t0.elapsed().as_secs_f64() * 1000.0;
    check("api 30d range <500ms", status30 == 200 && dt_ms < 500.0, format!("(status={status30}, {dt_ms:.1}ms)"));

    let s3_bytes = first_f64(&one(ch, "SELECT sum(bytes_on_disk) FROM system.parts WHERE database = 'bitcoin'").await?);
    println!("  [info] S3 bytes_on_disk bitcoin db: {s3_bytes}");

    if !failures.is_empty() {
        return Err(format!("check FAILED: {failures:?}"));
    }
    println!("check: ALL PASS");
    Ok(())
}

pub async fn run<C: ChOps>(ch: &C, api_base: &str, apply_ddl: bool, seed: bool, check: bool) -> Result<(), String> {
    let all = !apply_ddl && !seed && !check;
    ch.q("SELECT 1").await?;
    println!("connected: {api_base}");
    if apply_ddl || all {
        let root = crate::catalog_generate::repo_root();
        step_apply_ddl(ch, &PathBuf::from(root).join("clickhouse/init")).await?;
    }
    if seed || all {
        step_seed(ch).await?;
    }
    if check || all {
        step_check(ch, api_base).await?;
    }
    println!("E2E: ALL PASS");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddl_list_len_11() {
        assert_eq!(DDL_FILES.len(), 11);
        assert!(DDL_FILES.contains(&"03_schema_v2.sql"));
        assert!(DDL_FILES.contains(&"14_alt_total.sql"));
    }

    #[test]
    fn split_statements_skips_comments() {
        let out = split_statements("-- leading\nCREATE A;\n-- mid\nB;\n");
        assert_eq!(out, vec!["CREATE A", "B"]);
    }

    #[test]
    fn fixture_fees_sum() {
        let total: u64 = FIXTURE_BLOCKS.iter().map(|(_, _, f)| f).sum();
        assert_eq!(total, 350_000);
    }

    #[test]
    fn cleanup_sql_allowlist() {
        let re = regex::Regex::new(
            r"^ALTER TABLE [\w.]+ DELETE WHERE (hash LIKE 'e2e%'|txid LIKE 'txe2e%'|hour IN \([^)]*\)|day IN \([^)]*\))( SETTINGS mutations_sync = 1)?$",
        )
        .unwrap();
        for s in cleanup_statements() {
            let with_settings = format!("{s} SETTINGS mutations_sync = 1");
            assert!(re.is_match(&with_settings), "{with_settings}");
        }
        assert_eq!(cleanup_statements().len(), 8);
    }

    #[test]
    fn fixture_block_shapes() {
        let (blocks, txs) = fixture_rows();
        assert_eq!(blocks.len(), 3);
        assert_eq!(txs.len(), 3);
        assert_eq!(blocks[0]["hash"], "e2e".to_string() + &"0".repeat(64));
        assert_eq!(blocks[0]["bits"], 0x1D00FFFFu64);
        assert_eq!(txs[2]["fee_sat"], 50_000u64);
        assert_eq!(BLOCK_COLS.len(), 17);
        assert_eq!(TX_COLS.len(), 17);
    }
}
