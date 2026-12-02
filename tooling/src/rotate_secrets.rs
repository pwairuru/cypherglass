use std::collections::HashMap;
use std::path::Path;

pub const KEYS: [&str; 6] = [
    "JWT_SECRET", "POSTGRES_PASSWORD", "CLICKHOUSE_PASSWORD",
    "BITCOIN_RPC_PASSWORD", "VALKEY_PASSWORD", "AWS_SECRET_ACCESS_KEY",
];

pub const WEAK: [&str; 8] = [
    "", "changeme", "cypher", "bitcoinrpc", "rustfsadmin",
    "bitcoin_clickhouse", "changeme-dev-secret",
    "dev-only-not-for-prod-0123456789abcdef0123456789abcdef01234567",
];

pub fn is_weak(key: &str, val: &str) -> bool {
    if key == "JWT_SECRET" {
        return val.len() < 32 || WEAK.contains(&val);
    }
    WEAK.contains(&val)
}

pub fn audit(vals: &HashMap<String, String>) -> Vec<String> {
    KEYS.iter().filter(|k| is_weak(k, vals.get(**k).map(|s| s.as_str()).unwrap_or("")))
        .map(|s| s.to_string()).collect()
}

pub fn read_env(path: &Path) -> (Vec<String>, HashMap<String, String>) {
    let mut lines = vec![];
    let mut vals = HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else { return (lines, vals) };
    for ln in text.lines() {
        lines.push(ln.to_string());
        let t = ln.trim_start();
        if t.starts_with('#') { continue; }
        if let Some((k, v)) = ln.split_once('=') {
            let k = k.trim();
            if !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_') {
                vals.insert(k.to_string(), v.trim().trim_matches(|c| c == '\'' || c == '"').to_string());
            }
        }
    }
    (lines, vals)
}

pub fn rotate_jwt(path: &Path) -> Result<String, String> {
    let (lines, _) = read_env(path);
    let mut bytes = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
    let new: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let mut out: Vec<String> = vec![];
    let mut found = false;
    for ln in &lines {
        let t = ln.trim_start();
        if !found && !t.starts_with('#') && ln.split_once('=').map(|(k, _)| k.trim() == "JWT_SECRET").unwrap_or(false) {
            out.push(format!("JWT_SECRET={new}"));
            found = true;
        } else {
            out.push(ln.clone());
        }
    }
    if !found {
        out.push(format!("JWT_SECRET={new}"));
    }
    std::fs::write(path, out.join("\n") + "\n").map_err(|e| format!("write .env: {e}"))?;
    Ok(new)
}

pub fn run(env_path: &Path, rotate: bool) -> i32 {
    if rotate {
        match rotate_jwt(env_path) {
            Ok(_) => println!("JWT_SECRET rotated (64 hex chars). Users must re-login."),
            Err(e) => { eprintln!("{e}"); return 1; }
        }
        let (_, vals) = read_env(env_path);
        let weak: Vec<String> = audit(&vals).into_iter().filter(|k| k != "JWT_SECRET").collect();
        if !weak.is_empty() {
            println!("Remaining weak (manual prod step, see docs/PROD_TLS.md): {}", weak.join(", "));
        }
        return 0;
    }
    let (_, vals) = read_env(env_path);
    let weak = audit(&vals);
    if !weak.is_empty() {
        println!("WEAK secrets: {}", weak.join(", "));
        println!("Run: cargo run -p tooling -- rotate-secrets --rotate-jwt  (safe: JWT only)");
        println!("Prod: set strong POSTGRES/CLICKHOUSE/RPC/S3/VALKEY passwords before first up (prod compose fails fast).");
        return 1;
    }
    println!("OK: no weak placeholder secrets.");
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn jwt_short_is_weak() {
        assert!(is_weak("JWT_SECRET", "short"));
        assert!(is_weak("JWT_SECRET", ""));
    }

    #[test]
    fn jwt_64hex_ok() {
        let v = "a".repeat(64).replace('a', "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".get(0..64).unwrap());
        assert!(!is_weak("JWT_SECRET", &v));
    }

    #[test]
    fn non_jwt_changeme_weak() {
        assert!(is_weak("POSTGRES_PASSWORD", "changeme"));
        assert!(!is_weak("POSTGRES_PASSWORD", "s3cure-pw-__-long-enough-12345"));
    }

    #[test]
    fn audit_lists_all_weak() {
        let vals: HashMap<String, String> = [
            ("JWT_SECRET", "dev-only-not-for-prod-0123456789abcdef0123456789abcdef01234567"),
            ("POSTGRES_PASSWORD", "strong-pw-here-1234567890"),
            ("CLICKHOUSE_PASSWORD", "bitcoin_clickhouse"),
        ].into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let weak = audit(&vals);
        assert!(weak.contains(&"JWT_SECRET".to_string()), "{weak:?}");
        assert!(weak.contains(&"CLICKHOUSE_PASSWORD".to_string()), "{weak:?}");
        assert!(!weak.contains(&"POSTGRES_PASSWORD".to_string()), "{weak:?}");
    }

    #[test]
    fn rotate_preserves_comments() {
        let dir = std::env::temp_dir().join("tooling-test-rotate");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(".env");
        std::fs::write(&p, "# comment\nJWT_SECRET=changeme\nPOSTGRES_PASSWORD=s3cure-postgres-pw-1234567890\nCLICKHOUSE_PASSWORD=s3cure-clickhouse-pw-1234567890\nBITCOIN_RPC_PASSWORD=s3cure-bitcoinrpc-pw-1234567890\nVALKEY_PASSWORD=s3cure-valkey-pw-1234567890\nAWS_SECRET_ACCESS_KEY=s3cure-aws-key-1234567890abcdef\nOTHER=1\n").unwrap();
        let new = rotate_jwt(&p).unwrap();
        assert_eq!(new.len(), 64);
        assert!(new.chars().all(|c| c.is_ascii_hexdigit()));
        let back = std::fs::read_to_string(&p).unwrap();
        assert!(back.contains("# comment\n"), "{back}");
        assert!(back.contains(&format!("JWT_SECRET={new}")), "{back}");
        assert!(back.contains("OTHER=1"), "{back}");
        let code = run(&p, false);
        assert_eq!(code, 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
