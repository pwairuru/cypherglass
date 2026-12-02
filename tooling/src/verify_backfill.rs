use crate::ch::ChClient;

pub const QUERIES: [(&str, &str); 7] = [
    ("base total", "SELECT count() FROM bitcoin.blocks_v2"),
    ("base distinct keys", "SELECT uniqExact((height, hash)) FROM bitcoin.blocks_v2"),
    ("hourly", "SELECT countMerge(block_count) FROM bitcoin.mv_blocks_hourly"),
    ("daily", "SELECT count() FROM bitcoin.mv_blocks_daily"),
    ("reward", "SELECT sumMerge(reward_sum) FROM bitcoin.mv_blocks_daily"),
    ("genesis diff", "SELECT day, avgMerge(avg_difficulty) FROM bitcoin.mv_blocks_daily WHERE day = '2009-01-03' GROUP BY day"),
    ("era sample", "SELECT day, avgMerge(avg_difficulty) FROM bitcoin.mv_blocks_daily WHERE day IN ('2009-06-01', '2009-12-31', '2010-01-15', '2010-02-15') GROUP BY day ORDER BY day"),
];

pub async fn run(ch: &ChClient) -> Result<(), String> {
    for (label, sql) in QUERIES {
        let rows = ch.query(sql).await?;
        println!("{label}: {rows:?}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_count_is_7() {
        assert_eq!(QUERIES.len(), 7);
        let labels: Vec<&str> = QUERIES.iter().map(|(l, _)| *l).collect();
        assert_eq!(labels, ["base total", "base distinct keys", "hourly", "daily", "reward", "genesis diff", "era sample"]);
    }
}
