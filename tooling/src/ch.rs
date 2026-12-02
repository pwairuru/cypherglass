use serde_json::Value;

#[derive(Clone, Debug)]
pub struct ChClient {
    host: String,
    port: u16,
    user: String,
    password: String,
    database: String,
    client: reqwest::Client,
}

fn env(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.into())
}

pub fn insert_body(table: &str, columns: &[&str], rows: &[Value]) -> String {
    let mut out = format!(
        "INSERT INTO {} ({}) FORMAT JSONEachRow\n",
        table,
        columns.join(", ")
    );
    for row in rows {
        out.push_str(&serde_json::to_string(row).unwrap_or_default());
        out.push('\n');
    }
    out
}

impl ChClient {
    pub fn from_env() -> Self {
        let port = std::env::var("CLICKHOUSE_PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8124);
        Self {
            host: env("CLICKHOUSE_HOST", "localhost"),
            port,
            user: env("CLICKHOUSE_USER", "bitcoin"),
            password: env("CLICKHOUSE_PASSWORD", "bitcoin_clickhouse"),
            database: env("CLICKHOUSE_DATABASE", "bitcoin"),
            client: reqwest::Client::new(),
        }
    }

    fn url(&self) -> String {
        format!("http://{}:{}/?database={}", self.host, self.port, self.database)
    }

    fn check_body(status: reqwest::StatusCode, body: &str) -> Result<(), String> {
        if !status.is_success() || body.starts_with("Code:") {
            return Err(format!("clickhouse error {}: {}", status, body.chars().take(300).collect::<String>()));
        }
        Ok(())
    }

    pub async fn query(&self, sql: &str) -> Result<Vec<Value>, String> {
        let res = self
            .client
            .post(self.url())
            .basic_auth(&self.user, Some(&self.password))
            .body(format!("{sql} FORMAT JSONEachRow"))
            .send()
            .await
            .map_err(|e| format!("clickhouse request failed: {e}"))?;
        let status = res.status();
        let body = res.text().await.map_err(|e| format!("read body: {e}"))?;
        Self::check_body(status, &body)?;
        body.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).map_err(|e| format!("parse row: {e}")))
            .collect()
    }

    pub async fn command(&self, sql: &str) -> Result<(), String> {
        let res = self
            .client
            .post(self.url())
            .basic_auth(&self.user, Some(&self.password))
            .body(sql.to_string())
            .send()
            .await
            .map_err(|e| format!("clickhouse request failed: {e}"))?;
        let status = res.status();
        let body = res.text().await.map_err(|e| format!("read body: {e}"))?;
        Self::check_body(status, &body)
    }

    pub async fn insert_json(&self, table: &str, columns: &[&str], rows: &[Value]) -> Result<(), String> {
        self.command(&insert_body(table, columns, rows)).await
    }
}

pub trait ChOps {
    async fn q(&self, sql: &str) -> Result<Vec<Value>, String>;
    async fn cmd(&self, sql: &str) -> Result<(), String>;
    async fn insert(&self, table: &str, columns: &[&str], rows: &[Value]) -> Result<(), String>;
}

impl ChOps for ChClient {
    async fn q(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.query(sql).await
    }
    async fn cmd(&self, sql: &str) -> Result<(), String> {
        self.command(sql).await
    }
    async fn insert(&self, table: &str, columns: &[&str], rows: &[Value]) -> Result<(), String> {
        self.insert_json(table, columns, rows).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_env_defaults() {
        for k in [
            "CLICKHOUSE_HOST",
            "CLICKHOUSE_PORT",
            "CLICKHOUSE_USER",
            "CLICKHOUSE_PASSWORD",
            "CLICKHOUSE_DATABASE",
        ] {
            std::env::remove_var(k);
        }
        let ch = ChClient::from_env();
        assert_eq!(ch.host, "localhost");
        assert_eq!(ch.port, 8124);
        assert_eq!(ch.user, "bitcoin");
        assert_eq!(ch.database, "bitcoin");
    }

    #[test]
    fn insert_body_format() {
        let body = insert_body(
            "bitcoin.blocks_v2",
            &["height", "hash"],
            &[serde_json::json!({"height": 0, "hash": "abc"})],
        );
        assert_eq!(
            body,
            "INSERT INTO bitcoin.blocks_v2 (height, hash) FORMAT JSONEachRow\n{\"height\":0,\"hash\":\"abc\"}\n"
        );
    }
}
