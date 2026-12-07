//! Sweeper SQL strings, copied verbatim from the legacy Python worker
//! (`backend/app/workers/external.py`).
//!
//! The `{day:Date}` ClickHouse parameter syntax is kept as-is; the Rust
//! caller substitutes before sending since `ChClient` uses `param_` URL args.

pub const COHORTS_SQL: &str = r#"
SELECT {day:Date} AS day,
    countIf(toDate(first_seen_time) = {day:Date}) AS new_addresses,
    countIf(balance_sat > 100000000) AS gt_1_btc,
    countIf(balance_sat > 1000000000) AS gt_10_btc,
    countIf(balance_sat > 10000000000) AS gt_100_btc,
    countIf(balance_sat > 100000000000) AS gt_1000_btc
FROM (
    SELECT
        address,
        argMax(first_seen_time, updated_at) AS first_seen_time,
        argMax(balance_sat, updated_at) AS balance_sat
    FROM bitcoin.addresses_v2
    GROUP BY address
)
"#;

pub const SPENT_BACKFILL_SQL: &str = r#"
INSERT INTO bitcoin.outputs_v2
SELECT
    o.txid, o.output_index, o.value_sat, o.script_pubkey_hex, o.script_type, o.address,
    toUInt8(1) AS spent, i.txid AS spending_txid,
    i.block_height AS spent_height, i.timestamp AS spent_time,
    o.block_height, o.timestamp, now() AS updated_at
FROM bitcoin.inputs_v2 AS i
JOIN (
    SELECT
        txid, output_index, timestamp, block_height,
        argMax(value_sat, updated_at) AS value_sat,
        argMax(script_pubkey_hex, updated_at) AS script_pubkey_hex,
        argMax(script_type, updated_at) AS script_type,
        argMax(address, updated_at) AS address,
        argMax(spent, updated_at) AS spent
    FROM bitcoin.outputs_v2
    GROUP BY txid, output_index, timestamp, block_height
) AS o
  ON o.txid = i.prev_txid AND o.output_index = i.prev_output_index
WHERE i.prev_txid != '' AND o.spent = 0
"#;

pub const UNFLAGGED_COUNT_SQL: &str = r#"
SELECT count() FROM bitcoin.inputs_v2 AS i
JOIN (
    SELECT txid, output_index, argMax(spent, updated_at) AS spent
    FROM bitcoin.outputs_v2
    GROUP BY txid, output_index, timestamp, block_height
) AS o
  ON o.txid = i.prev_txid AND o.output_index = i.prev_output_index
WHERE i.prev_txid != '' AND o.spent = 0
"#;

pub const SWEEPER_SQL: &str = r#"
INSERT INTO bitcoin.addresses_v2
SELECT
    address,
    multiIf(balance < 1000, 'dust', balance < 1000000, 'shrimp', balance < 10000000, 'crab',
            balance < 100000000, 'fish', balance < 1000000000, 'shark',
            balance < 1000000000000, 'whale', 'humpback') AS bucket,
    first_seen_block, first_seen_time, last_seen_block, last_seen_time,
    total_received_sat, total_sent_sat, balance,
    tx_count, now() AS updated_at
FROM (
    SELECT
        address,
        min(block_height) AS first_seen_block,
        min(timestamp) AS first_seen_time,
        greatest(max(block_height), max(spent_height)) AS last_seen_block,
        greatest(max(timestamp), max(spent_time)) AS last_seen_time,
        toUInt64(sum(value_sat)) AS total_received_sat,
        toUInt64(sumIf(value_sat, spent = 1)) AS total_sent_sat,
        toInt64(sum(value_sat) - sumIf(value_sat, spent = 1)) AS balance,
        toUInt32(count() + sum(spent)) AS tx_count
    FROM (
        SELECT
            txid, output_index, timestamp, block_height,
            argMax(value_sat, updated_at) AS value_sat,
            argMax(address, updated_at) AS address,
            argMax(spent, updated_at) AS spent,
            argMax(spent_height, updated_at) AS spent_height,
            argMax(spent_time, updated_at) AS spent_time
        FROM bitcoin.outputs_v2
        GROUP BY txid, output_index, timestamp, block_height
    )
    WHERE address != ''
    GROUP BY address
)
"#;

pub const USD_COHORTS_SQL: &str = r#"
INSERT INTO marts.address_usd_daily
SELECT
  {day:Date} AS day,
  countIf(bal_usd > 1000) AS gt_1k_usd,
  countIf(bal_usd > 10000) AS gt_10k_usd,
  countIf(bal_usd > 100000) AS gt_100k_usd,
  countIf(bal_usd > 1000000) AS gt_1m_usd,
  countIf(avg_cost > 0 AND avg_cost < price_d AND bal_btc > 0) / nullIf(countIf(bal_btc > 0), 0) AS pct_in_profit,
  now() AS updated_at
FROM (
  SELECT
    r.address AS address,
    (r.btc_in - ifNull(s.btc_out, 0)) AS bal_btc,
    (r.btc_in - ifNull(s.btc_out, 0)) * r.price_d AS bal_usd,
    r.usd_in / nullIf(r.btc_in, 0) AS avg_cost,
    r.price_d AS price_d
  FROM (
    SELECT
      v.address AS address,
      sum(v.value_sat) / 1e8 AS btc_in,
      sum(v.value_sat / 1e8 * p.close) AS usd_in,
      (SELECT close FROM bitcoin.price_ohlc_daily WHERE day = {day:Date} AND symbol = 'BTCUSDT' LIMIT 1) AS price_d
    FROM (
      SELECT
        txid, output_index,
        argMax(value_sat, updated_at) AS value_sat,
        argMax(address, updated_at) AS address,
        argMax(toDate(timestamp), updated_at) AS rday
      FROM bitcoin.outputs_v2
      GROUP BY txid, output_index, timestamp, block_height
    ) AS v
    JOIN bitcoin.price_ohlc_daily AS p ON p.day = v.rday AND p.symbol = 'BTCUSDT'
    WHERE v.address != '' AND v.rday <= {day:Date}
    GROUP BY v.address
  ) AS r
  LEFT JOIN (
    SELECT address, sum(value_sat) / 1e8 AS btc_out
    FROM (
      SELECT
        txid, output_index,
        argMax(value_sat, updated_at) AS value_sat,
        argMax(address, updated_at) AS address,
        argMax(toDate(spent_time), updated_at) AS sday,
        argMax(spent, updated_at) AS spent
      FROM bitcoin.outputs_v2
      GROUP BY txid, output_index, timestamp, block_height
    )
    WHERE address != '' AND spent = 1 AND sday <= {day:Date}
    GROUP BY address
  ) AS s ON s.address = r.address
)
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cohorts_shape() {
        assert!(COHORTS_SQL.contains("bitcoin.addresses_v2"));
        assert!(COHORTS_SQL.contains("argMax(balance_sat, updated_at)"));
        for col in [
            "new_addresses",
            "gt_1_btc",
            "gt_10_btc",
            "gt_100_btc",
            "gt_1000_btc",
        ] {
            assert!(COHORTS_SQL.contains(col), "missing cohort column {col}");
        }
        assert!(COHORTS_SQL.contains("{day:Date}"));
    }

    #[test]
    fn spent_backfill_shape() {
        assert!(SPENT_BACKFILL_SQL.contains("bitcoin.outputs_v2"));
        assert!(SPENT_BACKFILL_SQL.contains("bitcoin.inputs_v2"));
        assert!(SPENT_BACKFILL_SQL.contains("argMax(spent, updated_at)"));
    }

    #[test]
    fn unflagged_count_shape() {
        assert!(UNFLAGGED_COUNT_SQL.contains("bitcoin.inputs_v2"));
        assert!(UNFLAGGED_COUNT_SQL.contains("bitcoin.outputs_v2"));
    }

    #[test]
    fn sweeper_shape() {
        assert!(SWEEPER_SQL.contains("bitcoin.addresses_v2"));
        assert!(SWEEPER_SQL.contains("bitcoin.outputs_v2"));
        for bucket in [
            "dust", "shrimp", "crab", "fish", "shark", "whale", "humpback",
        ] {
            assert!(SWEEPER_SQL.contains(bucket), "missing bucket {bucket}");
        }
    }

    #[test]
    fn usd_cohorts_shape() {
        assert!(USD_COHORTS_SQL.contains("marts.address_usd_daily"));
        assert!(USD_COHORTS_SQL.contains("bitcoin.outputs_v2"));
        assert!(USD_COHORTS_SQL.contains("{day:Date}"));
    }
}
