use serde_json::Value;
use std::path::Path;

pub const STALE_HINT: &str = "is out of date; run cargo run -p tooling -- chart-docs";

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn list(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(|x| x.as_array()).map(|a| {
        a.iter().filter_map(|e| e.as_str().map(|x| x.to_string())).collect()
    }).unwrap_or_default()
}

pub fn render(catalog: &Value) -> String {
    let mut lines: Vec<String> = vec![];
    lines.push("# Chart-by-chart design contract".into());
    lines.push(String::new());
    lines.push(
        "Generated from `docs/charts/chart-catalog.yaml` on 2026-11-24. \
         Do not hand-edit this file; edit the catalog and regenerate with \
         `cargo run -p tooling -- chart-docs`.".into(),
    );
    lines.push(String::new());
    let counts = catalog.get("counts").cloned().unwrap_or(Value::Null);
    let n = |k: &str| counts.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
    lines.push(format!(
        "Catalog: **{} charts**, **{} existing**, **{} new**, covering **{} metrics**.",
        n("charts"), n("existing_charts"), n("new_charts"), n("metrics")
    ));
    lines.push(String::new());
    lines.push(
        "Each section is the implementation contract for one chart. Shared archetype rules \
         live in the design spec; the acceptance list here is the chart-specific gate.".into(),
    );
    lines.push(String::new());

    let charts = catalog.get("charts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    for c in &charts {
        lines.push(format!("## {} — {}", s(c, "id"), s(c, "title")));
        lines.push(String::new());
        lines.push(format!("- **Status:** {}", s(c, "status")));
        lines.push(format!("- **Implementation:** {}", s(c, "implementation")));
        lines.push(format!("- **Phase:** {}", s(c, "phase")));
        lines.push(format!("- **Priority:** {}", s(c, "priority")));
        lines.push(format!("- **Archetype:** {}", s(c, "archetype")));
        lines.push(format!("- **Question:** {}", s(c, "question")));
        let parity = list(c, "parity");
        lines.push(format!("- **Competitor parity:** {}", if parity.is_empty() { "none".into() } else { parity.join(", ") }));
        let metrics = list(c, "metrics");
        lines.push(format!("- **Metrics:** {}", if metrics.is_empty() { "new derived series only".into() } else { metrics.join(", ") }));
        let legacy = list(c, "legacy_metrics");
        if !legacy.is_empty() { lines.push(format!("- **Legacy aliases:** {}", legacy.join(", "))); }
        let disabled = list(c, "disabled_metrics");
        if !disabled.is_empty() { lines.push(format!("- **Disabled metrics:** {}", disabled.join(", "))); }
        let newm = list(c, "new_metrics");
        if !newm.is_empty() { lines.push(format!("- **New metrics required:** {}", newm.join(", "))); }
        lines.push(format!("- **Default metric:** {}", c.get("default_metric").and_then(|v| v.as_str()).unwrap_or("n/a")));
        lines.push(format!("- **Chart types:** {}", list(c, "chart_types").join(", ")));
        lines.push(format!("- **Panes:** {}", list(c, "panes").join(", ")));
        let axes = c.get("axes").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if axes.is_empty() {
            lines.push("- **Axes:** none (composite/table)".into());
        } else {
            let desc: Vec<String> = axes.iter().map(|a| {
                format!("{}: {} ({})", s(a, "id"), s(a, "unit"), s(a, "scale"))
            }).collect();
            lines.push(format!("- **Axes:** {}", desc.join("; ")));
        }
        let variants = c.get("variants").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if variants.is_empty() {
            lines.push("- **Variants:** grain only".into());
        } else {
            let desc: Vec<String> = variants.iter().map(|x| {
                format!("{} ({}: {})", s(x, "id"), s(x, "label"), list(x, "series").join(", "))
            }).collect();
            lines.push(format!("- **Variants:** {}", desc.join("; ")));
        }
        let series = c.get("series").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if series.is_empty() {
            lines.push("- **Default series:** composite/dashboard (see expected)".into());
        } else {
            let desc: Vec<String> = series.iter().map(|x| {
                if x.get("type").and_then(|v| v.as_str()) == Some("ohlc") {
                    format!("OHLC({}, {}, {}, {}, volume {}) on {}",
                        s(x, "open"), s(x, "high"), s(x, "low"), s(x, "close"), s(x, "volume"), s(x, "axis"))
                } else {
                    let label = x.get("label").and_then(|v| v.as_str())
                        .or_else(|| x.get("metric").and_then(|v| v.as_str())).unwrap_or("");
                    format!("{label} [{}] on {} as {}",
                        s(x, "metric"), s(x, "axis"), s(x, "style"))
                }
            }).collect();
            lines.push(format!("- **Default series:** {}", desc.join("; ")));
        }
        lines.push(format!("- **Controls:** {}", list(c, "controls").join(", ")));
        lines.push(format!("- **Annotations:** {}", list(c, "annotations").join(", ")));
        lines.push(format!("- **Data freshness:** {}", s(c, "data_freshness")));
        if let Some(req) = c.get("data_requirements").and_then(|v| v.as_str()) {
            lines.push(format!("- **Data requirements:** {req}"));
        }
        lines.push(String::new());
        lines.push("**Expected:**".into());
        for item in list(c, "expected") { lines.push(format!("- {item}")); }
        lines.push(String::new());
        lines.push("**Acceptance:**".into());
        for item in list(c, "acceptance") { lines.push(format!("- [ ] {item}")); }
        lines.push(String::new());
        lines.push("---".into());
        lines.push(String::new());
    }
    lines.join("\n")
}

pub fn render_tracker(catalog: &Value) -> String {
    let mut out = vec![
        "# Chart implementation tracker".to_string(),
        String::new(),
        "Generated from the catalog. Update `implementation` in `chart-catalog.yaml` as work lands.".to_string(),
        String::new(),
        "| Chart | Title | Phase | Priority | Status | Implementation |".to_string(),
        "|---|---|---|---|---|---|".to_string(),
    ];
    let charts = catalog.get("charts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    for c in &charts {
        out.push(format!("| `{}` | {} | {} | {} | {} | {} |",
            s(c, "id"), s(c, "title"), s(c, "phase"), s(c, "priority"), s(c, "status"), s(c, "implementation")));
    }
    out.join("\n") + "\n"
}

fn load(root: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(root.join("docs/charts/chart-catalog.yaml"))
        .map_err(|e| format!("read catalog: {e}"))?;
    let raw: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|e| format!("parse catalog: {e}"))?;
    Ok(crate::catalog_generate::yaml_to_json(raw))
}

pub fn run_in(root: &Path, check: bool) -> i32 {
    let catalog = match load(root) {
        Ok(c) => c,
        Err(e) => { eprintln!("{e}"); return 1; }
    };
    let rendered = render(&catalog);
    let tracker = render_tracker(&catalog);
    let out_path = root.join("docs/charts/chart-by-chart.md");
    let tracker_path = root.join("docs/charts/implementation-tracker.md");

    if check {
        if !out_path.exists() {
            eprintln!("{} does not exist", out_path.display());
            return 1;
        }
        if std::fs::read_to_string(&out_path).unwrap_or_default() != rendered {
            eprintln!("chart-by-chart.md {STALE_HINT}");
            return 1;
        }
        if std::fs::read_to_string(&tracker_path).unwrap_or_default() != tracker {
            eprintln!("implementation-tracker.md {STALE_HINT}");
            return 1;
        }
        println!("chart docs OK");
        return 0;
    }

    if std::fs::write(&out_path, &rendered).is_err() || std::fs::write(&tracker_path, &tracker).is_err() {
        eprintln!("write docs failed");
        return 1;
    }
    println!("wrote {} ({} lines)", out_path.display(), rendered.lines().count());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_chart() -> serde_json::Value {
        serde_json::json!({
            "counts": {"charts": 1, "existing_charts": 1, "new_charts": 0, "metrics": 2},
            "charts": [{
                "id": "a.b",
                "title": "AB",
                "status": "existing",
                "implementation": "shipped",
                "phase": "p",
                "priority": "P0",
                "archetype": "line_single",
                "question": "Q?",
                "parity": ["x"],
                "metrics": ["m1", "m2"],
                "default_metric": "m1",
                "chart_types": ["line"],
                "panes": ["metric"],
                "axes": [{"id": "left", "unit": "USD", "scale": "linear"}],
                "variants": [{"id": "v", "label": "V", "series": ["m1"]}],
                "series": [
                    {"metric": "m1", "label": "L1", "axis": "left", "style": "line"},
                    {"type": "ohlc", "open": "m1", "high": "m1", "low": "m2", "close": "m1", "volume": "m2", "axis": "left"}
                ],
                "controls": ["range"],
                "annotations": ["crosshair"],
                "data_freshness": "daily",
                "expected": ["E1"],
                "acceptance": ["A1"],
            }],
        })
    }

    #[test]
    fn render_section_labels() {
        let md = render(&one_chart());
        for want in [
            "## a.b — AB",
            "- **Metrics:** m1, m2",
            "- **Default metric:** m1",
            "OHLC(m1, m1, m2, m1, volume m2) on left",
            "L1 [m1] on left as line",
            "**Expected:**",
            "- E1",
            "**Acceptance:**",
            "- [ ] A1",
        ] {
            assert!(md.contains(want), "missing {want}\n{md}");
        }
        assert!(md.contains("`cargo run -p tooling -- chart-docs`"), "{md}");
    }

    #[test]
    fn tracker_row() {
        let t = render_tracker(&one_chart());
        assert!(t.contains("| `a.b` | AB | p | P0 | existing | shipped |"), "{t}");
    }

    #[test]
    fn check_stale_returns_1() {
        let dir = std::env::temp_dir().join("tooling-test-stale-docs");
        std::fs::create_dir_all(&dir).unwrap();
        let code = run_in(&dir, true);
        assert_eq!(code, 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
