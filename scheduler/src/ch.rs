//! ClickHouse access abstraction for scheduler jobs.
//!
//! The [`Ch`] trait lets jobs run against a fake in tests. Production code
//! uses the blanket implementation for [`ChClient`], which maps [`ChError`]
//! to `String` via its [`Display`](std::fmt::Display) implementation.

use backend_rs::ch::{ChClient, ChError};
use serde_json::Value;

fn ch_error_to_string(err: ChError) -> String {
    err.to_string()
}

/// ClickHouse access used by scheduler jobs.
pub trait Ch: Sync + Send {
    /// Run a parameterized `SELECT` and return rows of JSON values.
    async fn query(&self, sql: &str, params: &[(&str, &str)]) -> Result<Vec<Vec<Value>>, String>;
    /// Execute a raw SQL statement (DDL or `INSERT ... SELECT`).
    async fn execute(&self, sql: &str) -> Result<(), String>;
    /// Insert rows into `table` via `FORMAT JSONEachRow`.
    async fn insert(
        &self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<Value>],
    ) -> Result<(), String>;
}

impl Ch for ChClient {
    async fn query(&self, sql: &str, params: &[(&str, &str)]) -> Result<Vec<Vec<Value>>, String> {
        self.query(sql, params).await.map_err(ch_error_to_string)
    }

    async fn execute(&self, sql: &str) -> Result<(), String> {
        self.execute(sql).await.map_err(ch_error_to_string)
    }

    async fn insert(
        &self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<Value>],
    ) -> Result<(), String> {
        self.insert(table, columns, rows)
            .await
            .map_err(ch_error_to_string)
    }
}
