pub mod external;
pub mod price;
pub mod sweeper;

#[cfg(test)]
pub(crate) mod test_support {
    //! Hand-rolled HTTP stub + recording fake ClickHouse backend for job tests.
    //!
    //! No new dependencies: a `tokio::net::TcpListener` serves canned routes
    //! and records every request target so tests can assert exact paths.

    use crate::ch::Ch;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A canned route: HTTP status + body served for one request path.
    pub struct Route {
        pub status: u16,
        pub body: String,
    }

    impl Route {
        pub fn json(status: u16, body: &str) -> Self {
            Self {
                status,
                body: body.to_string(),
            }
        }
    }

    /// Running stub server: base URL plus the recorded request targets.
    pub struct Stub {
        pub base: String,
        pub hits: Arc<Mutex<Vec<String>>>,
    }

    fn reason(status: u16) -> &'static str {
        match status {
            200 => "OK",
            500 => "Internal Server Error",
            _ => "Not Found",
        }
    }

    /// Serve `routes` (path without query → response) until the test ends.
    pub async fn start(routes: HashMap<String, Route>) -> Stub {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub listener");
        let base = format!("http://{}", listener.local_addr().expect("stub addr"));
        let hits: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let routes = Arc::new(routes);
        let hits_out = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let hits = hits.clone();
                let routes = routes.clone();
                tokio::spawn(async move {
                    let (reader, mut writer) = stream.into_split();
                    let mut lines = BufReader::new(reader).lines();
                    let target = match lines.next_line().await {
                        Ok(Some(line)) => line.split_whitespace().nth(1).unwrap_or("/").to_string(),
                        _ => return,
                    };
                    // Drain headers so the client never blocks on a full buffer.
                    while let Ok(Some(line)) = lines.next_line().await {
                        if line.trim().is_empty() {
                            break;
                        }
                    }
                    hits.lock().expect("hits").push(target.clone());
                    let path = target.split('?').next().unwrap_or("/").to_string();
                    let (status, body) = routes
                        .get(&path)
                        .map(|r| (r.status, r.body.clone()))
                        .unwrap_or((404, "no route".to_string()));
                    let head = format!(
                        "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        status,
                        reason(status),
                        body.len()
                    );
                    let _ = writer.write_all(head.as_bytes()).await;
                    let _ = writer.write_all(body.as_bytes()).await;
                });
            }
        });
        // Yield once so the accept loop is listening before the first request.
        tokio::task::yield_now().await;
        Stub {
            base,
            hits: hits_out,
        }
    }

    /// [`Ch`] fake that records every insert.
    pub struct FakeCh {
        pub inserts: Mutex<Vec<(String, Vec<String>, Vec<Vec<Value>>)>>,
    }

    impl FakeCh {
        pub fn new() -> Self {
            Self {
                inserts: Mutex::new(Vec::new()),
            }
        }

        pub fn rows_for(&self, table: &str) -> Vec<Vec<Value>> {
            self.inserts
                .lock()
                .expect("inserts")
                .iter()
                .filter(|(t, _, _)| t == table)
                .flat_map(|(_, _, rows)| rows.clone())
                .collect()
        }
    }

    impl Ch for FakeCh {
        async fn query(
            &self,
            _sql: &str,
            _params: &[(&str, &str)],
        ) -> Result<Vec<Vec<Value>>, String> {
            Ok(vec![])
        }

        async fn execute(&self, _sql: &str) -> Result<(), String> {
            Ok(())
        }

        async fn insert(
            &self,
            table: &str,
            columns: &[&str],
            rows: &[Vec<Value>],
        ) -> Result<(), String> {
            self.inserts.lock().expect("inserts").push((
                table.to_string(),
                columns.iter().map(|c| c.to_string()).collect(),
                rows.to_vec(),
            ));
            Ok(())
        }
    }
}
