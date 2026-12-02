use serde_json::Value;
use std::path::{Path, PathBuf};

const CHART_KEYS: &[(&str, &str)] = &[
    ("id", "id"),
    ("title", "title"),
    ("category", "category"),
    ("status", "status"),
    ("implementation", "implementation"),
    ("phase", "phase"),
    ("priority", "priority"),
    ("question", "question"),
    ("parity", "parity"),
    ("archetype", "archetype"),
    ("chart_types", "chartTypes"),
    ("panes", "panes"),
    ("axes", "axes"),
    ("metrics", "metrics"),
    ("legacy_metrics", "legacyMetrics"),
    ("disabled_metrics", "disabledMetrics"),
    ("new_metrics", "newMetrics"),
    ("default_metric", "defaultMetric"),
    ("series", "series"),
    ("variants", "variants"),
    ("controls", "controls"),
    ("annotations", "annotations"),
    ("expected", "expected"),
    ("acceptance", "acceptance"),
    ("data_freshness", "dataFreshness"),
    ("data_requirements", "dataRequirements"),
];

const SERIES_KEYS: &[(&str, &str)] = &[
    ("type", "type"),
    ("open", "open"),
    ("high", "high"),
    ("low", "low"),
    ("close", "close"),
    ("volume", "volume"),
    ("metric", "metric"),
    ("label", "label"),
    ("axis", "axis"),
    ("style", "style"),
    ("color", "color"),
    ("width", "width"),
    ("dash", "dash"),
    ("hidden_by_default", "hiddenByDefault"),
    ("transform", "transform"),
];

const VARIANT_KEYS: &[(&str, &str)] = &[
    ("id", "id"),
    ("label", "label"),
    ("series", "series"),
    ("cohort", "cohort"),
    ("unit", "unit"),
    ("note", "note"),
];

const AXIS_KEYS: &[(&str, &str)] = &[
    ("id", "id"),
    ("unit", "unit"),
    ("scale", "scale"),
    ("min", "min"),
    ("max", "max"),
    ("decimals", "decimals"),
    ("color", "color"),
    ("title", "title"),
];

fn normalise(mapping: &Value, keys: &[(&str, &str)]) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(obj) = mapping.as_object() {
        for (src, dest) in keys {
            if let Some(v) = obj.get(*src) {
                out.insert((*dest).to_string(), v.clone());
            }
        }
    }
    Value::Object(out)
}

pub fn normalise_chart(chart: &Value) -> Value {
    let mut out = normalise(chart, CHART_KEYS).as_object().cloned().unwrap_or_default();
    out.insert(
        "axes".to_string(),
        Value::Array(
            chart.get("axes").and_then(|v| v.as_array()).map(|axes| {
                axes.iter().map(|a| normalise(a, AXIS_KEYS)).collect()
            }).unwrap_or_default(),
        ),
    );
    let mut series: Vec<Value> = chart.get("series").and_then(|v| v.as_array()).map(|ss| {
        ss.iter().map(|s| normalise(s, SERIES_KEYS)).collect()
    }).unwrap_or_default();
    for s in &mut series {
        if let Some(obj) = s.as_object_mut() {
            obj.entry("axis").or_insert(Value::String("left".into()));
            if obj.get("type").and_then(|v| v.as_str()) == Some("ohlc") {
                obj.entry("style").or_insert(Value::String("candle".into()));
            }
        }
    }
    out.insert("series".to_string(), Value::Array(series));
    out.insert(
        "variants".to_string(),
        Value::Array(
            chart.get("variants").and_then(|v| v.as_array()).map(|vs| {
                vs.iter().map(|v| normalise(v, VARIANT_KEYS)).collect()
            }).unwrap_or_default(),
        ),
    );
    for key in [
        "parity", "panes", "metrics", "legacyMetrics", "disabledMetrics",
        "newMetrics", "series", "variants", "controls", "annotations",
        "expected", "acceptance",
    ] {
        out.entry(key).or_insert(Value::Array(vec![]));
    }
    for key in ["chartTypes", "axes"] {
        out.entry(key).or_insert(Value::Array(vec![]));
    }
    out.entry("implementation").or_insert(Value::String("not_started".into()));
    out.entry("defaultMetric").or_insert(Value::Null);
    out.entry("dataFreshness").or_insert(Value::String("unknown".into()));
    Value::Object(out)
}

pub(crate) fn yaml_to_json(v: serde_yaml::Value) -> Value {
    match v {
        serde_yaml::Value::Null => Value::Null,
        serde_yaml::Value::Bool(b) => Value::Bool(b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() { Value::from(i) }
            else if let Some(u) = n.as_u64() { Value::from(u) }
            else if let Some(f) = n.as_f64() {
                serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null)
            } else { Value::Null }
        }
        serde_yaml::Value::String(s) => Value::String(s),
        serde_yaml::Value::Sequence(s) => Value::Array(s.into_iter().map(yaml_to_json).collect()),
        serde_yaml::Value::Mapping(m) => Value::Object(
            m.into_iter().map(|(k, v)| {
                let ks = match k {
                    serde_yaml::Value::String(s) => s,
                    serde_yaml::Value::Bool(b) => b.to_string(),
                    serde_yaml::Value::Number(n) => n.to_string(),
                    serde_yaml::Value::Null => "null".to_string(),
                    _ => serde_yaml::to_string(&k).unwrap_or_default(),
                };
                (ks, yaml_to_json(v))
            }).collect(),
        ),
        serde_yaml::Value::Tagged(t) => yaml_to_json(t.value),
    }
}

fn load(root: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(root.join("docs/charts/chart-catalog.yaml"))
        .map_err(|e| format!("read catalog: {e}"))?;
    let raw: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|e| format!("parse catalog: {e}"))?;
    let raw = yaml_to_json(raw);
    let charts: Vec<Value> = raw.get("charts").and_then(|v| v.as_array()).map(|cs| {
        cs.iter().map(normalise_chart).collect()
    }).unwrap_or_default();
    let counts = raw.get("counts").cloned().unwrap_or(Value::Null);
    let metrics = counts.get("metrics").and_then(|v| v.as_u64()).unwrap_or(0);
    let existing = charts.iter().filter(|c| c.get("status").and_then(|v| v.as_str()) == Some("existing")).count();
    let new = charts.iter().filter(|c| c.get("status").and_then(|v| v.as_str()) == Some("new")).count();
    Ok(serde_json::json!({
        "version": raw.get("version").cloned().unwrap_or(Value::from(1)),
        "generated": raw.get("generated").cloned().unwrap_or(Value::Null),
        "target": raw.get("target").cloned().unwrap_or(Value::Null),
        "counts": {
            "charts": charts.len(),
            "existingCharts": existing,
            "newCharts": new,
            "metrics": metrics,
        },
        "archetypes": raw.get("archetypes").cloned().unwrap_or(Value::Null),
        "charts": charts,
    }))
}

pub fn escape_non_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let n = c as u32;
        if n <= 0x7f {
            out.push(c);
        } else if n <= 0xffff {
            out.push_str(&format!("\\u{n:04x}"));
        } else {
            let v = n - 0x10000;
            out.push_str(&format!("\\u{:04x}\\u{:04x}", 0xd800 + (v >> 10), 0xdc00 + (v & 0x3ff)));
        }
    }
    out
}

pub fn render_ts(version: i64, charts: &Value) -> String {
    let payload = escape_non_ascii(&serde_json::to_string(charts).unwrap_or_default());
    format!("/* Generated by cargo run -p tooling -- catalog-generate \u{2014} do not edit.\n * Source: docs/charts/chart-catalog.yaml\n */\nimport type {{ ChartSpec }} from \"../types\";\n\nexport const CATALOG_VERSION = {version};\nexport const CATALOG: ChartSpec[] = {payload};\n")
}

fn render_json(catalog: &Value) -> String {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    use serde::Serialize;
    catalog.serialize(&mut ser).unwrap();
    let mut s = String::from_utf8(buf).unwrap_or_default();
    s.push('\n');
    s
}

pub fn run_in(root: &Path, check: bool) -> i32 {
    let catalog = match load(root) {
        Ok(c) => c,
        Err(e) => { eprintln!("{e}"); return 1; }
    };
    let charts = catalog.get("charts").cloned().unwrap_or(Value::Null);
    let version = catalog.get("version").and_then(|v| v.as_i64()).unwrap_or(1);
    let ts = render_ts(version, &charts);
    let js = render_json(&catalog);
    let ts_path: PathBuf = root.join("frontend/src/charts/generated/catalog.ts");
    let js_path: PathBuf = root.join("backend-rs/src/charts/catalog.json");

    if check {
        let mut problems = vec![];
        let cur_ts = std::fs::read_to_string(&ts_path).unwrap_or_default();
        let cur_js = std::fs::read_to_string(&js_path).unwrap_or_default();
        if cur_ts != ts { problems.push("frontend/src/charts/generated/catalog.ts"); }
        if cur_js != js { problems.push("backend-rs/src/charts/catalog.json"); }
        if !problems.is_empty() {
            eprintln!(
                "chart catalog generated files are out of date: {}; run cargo run -p tooling -- catalog-generate",
                problems.join(", ")
            );
            return 1;
        }
        println!(
            "chart catalog OK: {} charts, {} metrics",
            catalog["counts"]["charts"], catalog["counts"]["metrics"]
        );
        return 0;
    }

    if let Some(p) = ts_path.parent() { std::fs::create_dir_all(p).ok(); }
    if let Some(p) = js_path.parent() { std::fs::create_dir_all(p).ok(); }
    if std::fs::write(&ts_path, &ts).is_err() || std::fs::write(&js_path, &js).is_err() {
        eprintln!("write outputs failed");
        return 1;
    }
    println!(
        "wrote frontend/src/charts/generated/catalog.ts and backend-rs/src/charts/catalog.json ({} charts)",
        catalog["counts"]["charts"]
    );
    0
}

pub fn repo_root() -> PathBuf {
    let mut dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    loop {
        if dir.join("docs/charts/chart-catalog.yaml").exists() {
            return dir;
        }
        if !dir.pop() {
            return PathBuf::from(".");
        }
    }
}

pub fn run(root: &Path, check: bool) -> i32 {
    run_in(root, check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise_defaults() {
        let chart = serde_json::json!({"id": "x.y"});
        let out = normalise_chart(&chart);
        assert_eq!(out["implementation"], "not_started");
        assert!(out["defaultMetric"].is_null());
        assert_eq!(out["dataFreshness"], "unknown");
        assert_eq!(out["series"], serde_json::json!([]));
    }

    #[test]
    fn camel_keys() {
        let chart = serde_json::json!({
            "id": "x.y",
            "chart_types": ["line"],
            "default_metric": "m",
            "series": [{"metric": "m", "hidden_by_default": true}],
        });
        let out = normalise_chart(&chart);
        assert_eq!(out["chartTypes"], serde_json::json!(["line"]));
        assert_eq!(out["defaultMetric"], "m");
        assert_eq!(out["series"][0]["hiddenByDefault"], true);
        assert_eq!(out["series"][0]["axis"], "left");
    }

    #[test]
    fn render_ts_header() {
        let ts = render_ts(1, &serde_json::json!([]));
        assert!(ts.contains("cargo run -p tooling -- catalog-generate"), "{ts}");
        assert!(ts.contains("CATALOG_VERSION"), "{ts}");
        assert!(ts.contains("ChartSpec"), "{ts}");
    }

    #[test]
    fn render_ts_exact_header() {
        let ts = render_ts(1, &serde_json::json!([]));
        let mut lines = ts.lines();
        assert_eq!(lines.next().unwrap(), "/* Generated by cargo run -p tooling -- catalog-generate \u{2014} do not edit.");
        assert_eq!(lines.next().unwrap(), " * Source: docs/charts/chart-catalog.yaml");
        assert_eq!(lines.next().unwrap(), " */");
    }

    #[test]
    fn json_key_order_matches_yaml() {
        let yaml = "b: 1\na: 2\n";
        let raw: serde_yaml::Value = serde_yaml::from_str(yaml).unwrap();
        let v = yaml_to_json(raw);
        let s = serde_json::to_string(&v).unwrap();
        assert_eq!(s, r#"{"b":1,"a":2}"#);
    }

    #[test]
    fn ts_escapes_non_ascii_like_python() {
        let s = escape_non_ascii("R² ✓ 𝕏");
        assert_eq!(s, "R\\u00b2 \\u2713 \\ud835\\udd4f");
    }

    #[test]
    fn check_detects_stale() {
        let dir = std::env::temp_dir().join("tooling-test-stale-catalog");
        std::fs::create_dir_all(&dir).unwrap();
        let code = run_in(&dir, true);
        assert_eq!(code, 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
