use backend_rs::{ChClient, Settings};
use secrecy::SecretString;

fn test_client() -> ChClient {
    ChClient::from_settings(&Settings {
        database_url: "postgresql://cypher:cypher@localhost:5433/cypher".into(),
        clickhouse_host: "localhost".into(),
        clickhouse_port: 8124,
        clickhouse_user: "bitcoin".into(),
        clickhouse_password: "bitcoin_clickhouse".into(),
        clickhouse_database: "bitcoin".into(),
        valkey_url: "valkey://localhost:6379/0".into(),
        jwt_secret: SecretString::new("test-secret-0123456789abcdef0123456789ab".into()),
        jwt_expire_min: 60,
        cors_origins: "http://localhost:5173".into(),
        env: "test".into(),
        google_client_id: "".into(),
        google_client_secret: "".into(),
        github_client_id: "".into(),
        github_client_secret: "".into(),
        oauth_redirect_base: "http://localhost:8002".into(),
    })
}

#[tokio::test]
async fn ch_write_round_trip() {
    let ch = test_client();

    ch.execute("DROP TABLE IF EXISTS ch_write_probe")
        .await
        .expect("drop probe table if exists");
    ch.execute("CREATE TABLE ch_write_probe (day Date, v UInt8) ENGINE = Memory")
        .await
        .expect("create probe table");

    ch.insert(
        "ch_write_probe",
        &["day", "v"],
        &[
            vec![serde_json::json!("2024-01-02"), serde_json::json!(7)],
            vec![serde_json::json!("2024-01-03"), serde_json::json!(8)],
        ],
    )
    .await
    .expect("insert probe rows");

    // Empty rows is a no-op Ok(()) — sends no request.
    ch.insert("ch_write_probe", &["day", "v"], &[])
        .await
        .expect("empty insert is a no-op");

    // Row/column length mismatch fails fast with parse_error, no request sent.
    let err = ch
        .insert(
            "ch_write_probe",
            &["day", "v"],
            &[vec![serde_json::json!("2024-01-02")]],
        )
        .await
        .expect_err("short row must fail");
    assert_eq!(err.class(), "parse_error");
    let err = ch
        .insert(
            "ch_write_probe",
            &["day", "v"],
            &[vec![
                serde_json::json!("2024-01-02"),
                serde_json::json!(7),
                serde_json::json!("extra"),
            ]],
        )
        .await
        .expect_err("long row must fail");
    assert_eq!(err.class(), "parse_error");

    let rows = ch
        .query("SELECT day, v FROM ch_write_probe ORDER BY day", &[])
        .await
        .expect("query probe rows");
    assert_eq!(
        rows,
        vec![
            vec![serde_json::json!("2024-01-02"), serde_json::json!(7),],
            vec![serde_json::json!("2024-01-03"), serde_json::json!(8),],
        ]
    );

    ch.execute("DROP TABLE IF EXISTS ch_write_probe")
        .await
        .expect("drop probe table");
}
