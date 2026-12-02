use crate::ch::ChClient;
use serde_json::{json, Value};

pub const OUTPUT_COLS: [&str; 13] = ["txid", "output_index", "value_sat", "script_pubkey_hex", "script_type", "address", "spent", "spending_txid", "spent_height", "spent_time", "block_height", "timestamp", "updated_at"];

pub const INPUT_COLS: [&str; 11] = ["txid", "input_index", "prev_txid", "prev_output_index", "value_sat", "script_sig_hex", "sequence", "coinbase_data", "block_height", "timestamp", "updated_at"];

const EPOCH: &str = "1970-01-01 00:00:00";
const NOW: &str = "2024-01-03 00:00:00";

pub fn fixture_rows() -> (Vec<Value>, Vec<Value>) {
    let outs = vec![
        json!({"txid": "txe2e0", "output_index": 0, "value_sat": 500_000_000u64, "script_pubkey_hex": "0014a", "script_type": "p2wpkh", "address": "bc1qa", "spent": 0, "spending_txid": "", "spent_height": 0, "spent_time": EPOCH, "block_height": 0, "timestamp": "2024-01-01 00:00:00", "updated_at": NOW}),
        json!({"txid": "txe2e1", "output_index": 0, "value_sat": 50_000_000u64, "script_pubkey_hex": "0014b", "script_type": "p2wpkh", "address": "bc1qb", "spent": 0, "spending_txid": "", "spent_height": 0, "spent_time": EPOCH, "block_height": 1, "timestamp": "2024-01-01 01:00:00", "updated_at": NOW}),
        json!({"txid": "txe2e2", "output_index": 1, "value_sat": 5_000_000u64, "script_pubkey_hex": "0014c", "script_type": "p2wpkh", "address": "bc1qc", "spent": 0, "spending_txid": "", "spent_height": 0, "spent_time": EPOCH, "block_height": 2, "timestamp": "2024-01-02 00:00:00", "updated_at": NOW}),
    ];
    let ins = vec![
        json!({"txid": "txe2e2", "input_index": 0, "prev_txid": "txe2e1", "prev_output_index": 0, "value_sat": 50_000_000u64, "script_sig_hex": "", "sequence": 4294967295u64, "coinbase_data": "", "block_height": 2, "timestamp": "2024-01-02 00:00:00", "updated_at": NOW}),
    ];
    (outs, ins)
}

pub async fn run(ch: &ChClient) -> Result<(), String> {
    let (outs, ins) = fixture_rows();
    ch.insert_json("bitcoin.outputs_v2", &OUTPUT_COLS, &outs).await?;
    ch.insert_json("bitcoin.inputs_v2", &INPUT_COLS, &ins).await?;
    println!("fixture outputs+inputs inserted");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_row_counts_and_cols() {
        assert_eq!(OUTPUT_COLS, ["txid", "output_index", "value_sat", "script_pubkey_hex", "script_type", "address", "spent", "spending_txid", "spent_height", "spent_time", "block_height", "timestamp", "updated_at"]);
        assert_eq!(INPUT_COLS, ["txid", "input_index", "prev_txid", "prev_output_index", "value_sat", "script_sig_hex", "sequence", "coinbase_data", "block_height", "timestamp", "updated_at"]);
        let (outs, ins) = fixture_rows();
        assert_eq!(outs.len(), 3);
        assert_eq!(ins.len(), 1);
        assert_eq!(outs[0]["txid"], "txe2e0");
        assert_eq!(outs[0]["value_sat"], 500_000_000);
        assert_eq!(outs[0]["spent_time"], "1970-01-01 00:00:00");
        assert_eq!(outs[0]["timestamp"], "2024-01-01 00:00:00");
        assert_eq!(outs[2]["block_height"], 2);
        assert_eq!(ins[0]["prev_txid"], "txe2e1");
        assert_eq!(ins[0]["sequence"], 4294967295u64);
    }
}
