use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
#[allow(dead_code)] // registry record; fields asserted in tests
pub struct Metric {
    pub id: String,
    pub title: String,
    pub category: String,
    pub unit: String,
    pub grain: String,
    pub disabled: bool,
}

const REQUIRED: &[&str] = &[
    "id", "title", "category", "status", "phase", "priority", "question",
    "archetype", "axes", "metrics", "default_metric", "series", "variants",
    "controls", "expected", "acceptance",
];

fn chart_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9_]+(\.[a-z0-9_]+)+$").unwrap())
}

fn block_field(block: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r##"(?s){name}:\s*r#"(.*?)"#"##)).ok()?;
    re.captures(block).map(|c| c[1].to_string())
}

pub fn registry_metrics(src: &str) -> HashMap<String, Metric> {
    let block_re = Regex::new(r"(?s)Metric\s*\{(.*?)\n\s*\}").unwrap();
    let dis_re = Regex::new(r"disabled:\s*(true|false)").unwrap();
    let mut out = HashMap::new();
    for cap in block_re.captures_iter(src) {
        let block = &cap[1];
        let Some(mid) = block_field(block, "id") else { continue };
        let disabled = dis_re.captures(block).map(|c| &c[1] == "true").unwrap_or(false);
        out.insert(mid.clone(), Metric {
            id: mid,
            title: block_field(block, "title").unwrap_or_default(),
            category: block_field(block, "category").unwrap_or_else(|| "other".into()),
            unit: block_field(block, "unit").unwrap_or_else(|| "value".into()),
            grain: block_field(block, "grain").unwrap_or_else(|| "none".into()),
            disabled,
        });
    }
    out
}

fn str_list(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(|x| x.as_array()).map(|a| {
        a.iter().filter_map(|e| e.as_str().map(|s| s.to_string())).collect()
    }).unwrap_or_default()
}

pub fn validate(catalog: &Value, metrics: &HashMap<String, Metric>) -> Vec<String> {
    let mut errors: Vec<String> = vec![];
    let charts = catalog.get("charts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    if charts.is_empty() {
        return vec!["catalog has no charts".to_string()];
    }
    let mut covered: HashSet<String> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();
    let archetypes: HashSet<String> = catalog.get("archetypes").and_then(|v| v.as_object())
        .map(|o| o.keys().cloned().collect()).unwrap_or_default();

    for chart in &charts {
        let cid = chart.get("id").and_then(|v| v.as_str()).unwrap_or("<missing>").to_string();
        for key in REQUIRED {
            if chart.get(*key).is_none() {
                errors.push(format!("{cid}: missing field {key}"));
            }
        }
        if !seen.insert(cid.clone()) {
            errors.push(format!("{cid}: duplicate chart id"));
        }
        if cid != "<missing>" && !chart_id_re().is_match(&cid) {
            errors.push(format!("{cid}: chart id must be dotted lower_snake, e.g. valuation.mvrv"));
        }
        let arch = chart.get("archetype").and_then(|v| v.as_str()).unwrap_or("");
        if !archetypes.contains(arch) {
            errors.push(format!("{cid}: unknown archetype {arch}"));
        }
        match chart.get("status").and_then(|v| v.as_str()) {
            Some("existing") | Some("new") => {},
            _ => errors.push(format!("{cid}: status must be existing or new")),
        }
        match chart.get("implementation").and_then(|v| v.as_str()).unwrap_or("not_started") {
            "not_started" | "in_progress" | "shipped" | "blocked" => {},
            other => errors.push(format!("{cid}: invalid implementation status {other}")),
        }

        let chart_metrics = str_list(chart, "metrics");
        covered.extend(chart_metrics.iter().cloned());
        for mid in &chart_metrics {
            if !metrics.contains_key(mid) {
                errors.push(format!("{cid}: unknown metric {mid}"));
            }
        }
        for mid in str_list(chart, "legacy_metrics") {
            if !metrics.contains_key(&mid) {
                errors.push(format!("{cid}: unknown legacy metric {mid}"));
            }
        }
        for mid in str_list(chart, "disabled_metrics") {
            if !metrics.contains_key(&mid) {
                errors.push(format!("{cid}: unknown disabled metric {mid}"));
            }
        }

        let axes = chart.get("axes").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let axis_ids: Vec<String> = axes.iter().filter_map(|a| a.get("id").and_then(|v| v.as_str()).map(|s| s.to_string())).collect();
        if axis_ids.len() != axis_ids.iter().collect::<HashSet<_>>().len() {
            errors.push(format!("{cid}: duplicate axis id"));
        }
        for a in &axes {
            let aid = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if aid.is_empty() {
                errors.push(format!("{cid}: axis missing id"));
            }
            if a.get("unit").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                errors.push(format!("{cid}: axis {aid} missing unit"));
            }
            if !matches!(a.get("scale").and_then(|v| v.as_str()), Some("linear") | Some("log")) {
                errors.push(format!("{cid}: axis {aid} has invalid scale"));
            }
        }
        let series = chart.get("series").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if !series.is_empty() && axis_ids.is_empty() {
            errors.push(format!("{cid}: has series but no axes"));
        }

        if let Some(def) = chart.get("default_metric").and_then(|v| v.as_str()) {
            if !metrics.contains_key(def) {
                errors.push(format!("{cid}: unknown default metric {def}"));
            } else if !chart_metrics.contains(&def.to_string()) {
                errors.push(format!("{cid}: default metric {def} is not in metrics list"));
            }
        }

        for s in &series {
            if s.get("type").and_then(|v| v.as_str()) == Some("ohlc") {
                for key in ["open", "high", "low", "close"] {
                    if let Some(mid) = s.get(key).and_then(|v| v.as_str()) {
                        if !metrics.contains_key(mid) {
                            errors.push(format!("{cid}: OHLC {key} references unknown metric {mid}"));
                        }
                    }
                }
                if let Some(vol) = s.get("volume").and_then(|v| v.as_str()) {
                    if !metrics.contains_key(vol) {
                        errors.push(format!("{cid}: OHLC volume references unknown metric {vol}"));
                    }
                }
            } else if let Some(mid) = s.get("metric").and_then(|v| v.as_str()) {
                if !metrics.contains_key(mid) {
                    errors.push(format!("{cid}: series references unknown metric {mid}"));
                }
            }
            if let Some(axis) = s.get("axis").and_then(|v| v.as_str()) {
                if !axis_ids.is_empty() && !axis_ids.contains(&axis.to_string()) {
                    errors.push(format!("{cid}: series axis {axis} is not declared in axes"));
                }
            }
        }

        for var in chart.get("variants").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
            let vid = var.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let vlabel = var.get("label").and_then(|v| v.as_str()).unwrap_or("");
            if vid.is_empty() || vlabel.is_empty() {
                errors.push(format!("{cid}: variant missing id/label"));
            }
            for mid in var.get("series").and_then(|v| v.as_array()).map(|a| {
                a.iter().filter_map(|e| e.as_str().map(|s| s.to_string())).collect::<Vec<_>>()
            }).unwrap_or_default() {
                if !metrics.contains_key(&mid) {
                    errors.push(format!("{cid}: variant {vid} references unknown metric {mid}"));
                } else if !chart_metrics.contains(&mid) {
                    errors.push(format!("{cid}: variant {vid} metric {mid} is not in chart metrics"));
                }
            }
        }

        for key in ["expected", "acceptance", "controls"] {
            match chart.get(key).and_then(|v| v.as_array()) {
                Some(a) if !a.is_empty() => {},
                _ => errors.push(format!("{cid}: {key} must be a non-empty list")),
            }
        }
    }

    let mut missing: Vec<String> = metrics.keys().filter(|k| !covered.contains(*k)).cloned().collect();
    missing.sort();
    if !missing.is_empty() {
        errors.push(format!("{} registry metrics not covered by any chart: {}", missing.len(), missing.join(", ")));
    }

    if let Some(counts) = catalog.get("counts") {
        if let Some(m) = counts.get("metrics").and_then(|v| v.as_u64()) {
            if m as usize != metrics.len() {
                errors.push(format!("catalog counts.metrics={m} but registry has {}", metrics.len()));
            }
        }
        if let Some(c) = counts.get("charts").and_then(|v| v.as_u64()) {
            if c as usize != charts.len() {
                errors.push(format!("catalog counts.charts={c} but catalog has {}", charts.len()));
            }
        }
    }
    errors
}

pub fn validate_ledger(catalog: &Value, ledger: &str) -> Vec<String> {
    let chart_ids: HashSet<String> = catalog.get("charts").and_then(|v| v.as_array())
        .map(|cs| cs.iter().filter_map(|c| c.get("id").and_then(|v| v.as_str()).map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let token_re = Regex::new(r"`([^`]+)`").unwrap();
    let mut errors = vec![];
    for line in ledger.lines() {
        if !line.starts_with("| P") { continue; }
        for cap in token_re.captures_iter(line) {
            let tok = &cap[1];
            if chart_id_re().is_match(tok) && !chart_ids.contains(tok) {
                errors.push(format!("ledger references unknown chart id {tok}"));
            }
        }
    }
    errors
}

fn load_catalog(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read catalog: {e}"))?;
    let raw: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|e| format!("parse catalog: {e}"))?;
    Ok(crate::catalog_generate::yaml_to_json(raw))
}

pub fn run(catalog_path: &Path, ledger_path: &Path, self_test: bool) -> i32 {
    let root = crate::catalog_generate::repo_root();
    let reg_src = match std::fs::read_to_string(root.join("backend-rs/src/metrics/registry.rs")) {
        Ok(s) => s,
        Err(e) => { eprintln!("read registry: {e}"); return 1; }
    };
    let metrics = registry_metrics(&reg_src);
    let catalog = match load_catalog(catalog_path) {
        Ok(c) => c,
        Err(e) => { eprintln!("{e}"); return 1; }
    };

    if self_test {
        let mut broken = catalog.clone();
        let removed = broken.get_mut("charts").and_then(|v| v.as_array_mut())
            .and_then(|cs| cs.first_mut()).and_then(|c| c.get_mut("metrics"))
            .and_then(|v| v.as_array_mut()).and_then(|a| a.pop())
            .and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_default();
        let errs = validate(&broken, &metrics);
        if !errs.iter().any(|e| e.contains(&removed)) {
            eprintln!("self-test FAIL: removing {removed} did not fail validation");
            return 1;
        }
        println!("self-test OK: broken catalog rejected");
    }

    let mut errors = validate(&catalog, &metrics);
    if ledger_path.exists() {
        let ledger = std::fs::read_to_string(ledger_path).unwrap_or_default();
        errors.extend(validate_ledger(&catalog, &ledger));
    }

    if !errors.is_empty() {
        eprintln!("catalog FAIL: {} error(s)", errors.len());
        for err in &errors {
            eprintln!("  - {err}");
        }
        return 1;
    }
    let n_charts = catalog.get("charts").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
    let n_metrics = metrics.len();
    println!("catalog OK: {n_charts} charts, {n_metrics}/{n_metrics} metrics, 0 unknown");
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const REG: &str = r##"
        Metric {
            id: r#"m1"#,
            title: r#"M One"#,
            category: r#"price"#,
            unit: r#"USD"#,
            grain: r#"daily"#,
            disabled: false,
        },
        Metric {
            id: r#"m2"#,
            title: r#"M Two"#,
            category: r#"price"#,
            unit: r#"USD"#,
            grain: r#"daily"#,
            disabled: true,
        },
    "##;

    fn metrics() -> HashMap<String, Metric> {
        registry_metrics(REG)
    }

    fn chart(id: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "title": "T",
            "category": "price",
            "status": "existing",
            "phase": "p",
            "priority": "P0",
            "question": "Q?",
            "archetype": "line_single",
            "axes": [{"id": "left", "unit": "USD", "scale": "linear"}],
            "metrics": ["m1", "m2"],
            "default_metric": "m1",
            "series": [{"metric": "m1", "axis": "left"}, {"metric": "m2", "axis": "left"}],
            "variants": [{"id": "v", "label": "V", "series": ["m1", "m2"]}],
            "controls": ["range"],
            "expected": ["E"],
            "acceptance": ["A"],
        })
    }

    fn catalog(charts: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "counts": {"charts": charts.len(), "metrics": 2},
            "archetypes": {"line_single": {}},
            "charts": charts,
        })
    }

    #[test]
    fn parses_registry_metrics() {
        let m = metrics();
        assert_eq!(m.len(), 2);
        assert_eq!(m["m1"].title, "M One");
        assert!(!m["m1"].disabled);
        assert!(m["m2"].disabled);
    }

    #[test]
    fn accepts_valid_catalog() {
        let errs = validate(&catalog(vec![chart("a.b")]), &metrics());
        assert!(errs.is_empty(), "{errs:?}");
    }

    #[test]
    fn rejects_unknown_metric() {
        let mut c = chart("a.b");
        c["metrics"] = serde_json::json!(["nope"]);
        let errs = validate(&catalog(vec![c]), &metrics());
        assert!(errs.iter().any(|e| e.contains("unknown metric nope")), "{errs:?}");
    }

    #[test]
    fn rejects_duplicate_id() {
        let errs = validate(&catalog(vec![chart("a.b"), chart("a.b")]), &metrics());
        assert!(errs.iter().any(|e| e.contains("duplicate chart id")), "{errs:?}");
    }

    #[test]
    fn rejects_bad_id_shape() {
        let errs = validate(&catalog(vec![chart("Foo-Bar")]), &metrics());
        assert!(errs.iter().any(|e| e.contains("dotted lower_snake")), "{errs:?}");
    }

    #[test]
    fn self_test_mutation_caught() {
        let mut cat = catalog(vec![chart("a.b")]);
        let removed = cat.get_mut("charts").and_then(|v| v.as_array_mut()).and_then(|a| a.first_mut())
            .and_then(|c| c.get_mut("metrics")).and_then(|v| v.as_array_mut())
            .and_then(|a| a.pop()).and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_default();
        let errs = validate(&cat, &metrics());
        assert!(!removed.is_empty());
        assert!(errs.iter().any(|e| e.contains(&removed)), "{errs:?}");
    }

    #[test]
    fn ledger_unknown_chart() {
        let cat = catalog(vec![chart("a.b")]);
        let errs = validate_ledger(&cat, "| P1 | `nope.chart` |\n");
        assert!(errs.iter().any(|e| e.contains("nope.chart")), "{errs:?}");
    }

    #[test]
    fn accepts_real_tree() {
        let root = crate::catalog_generate::repo_root();
        let reg_src = std::fs::read_to_string(root.join("backend-rs/src/metrics/registry.rs")).unwrap();
        let cat_src = std::fs::read_to_string(root.join("docs/charts/chart-catalog.yaml")).unwrap();
        let cat: serde_yaml::Value = serde_yaml::from_str(&cat_src).unwrap();
        let cat = crate::catalog_generate::yaml_to_json(cat);
        let errs = validate(&cat, &registry_metrics(&reg_src));
        assert!(errs.is_empty(), "{errs:?}");
    }
}
