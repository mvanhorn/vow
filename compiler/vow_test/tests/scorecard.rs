use std::collections::BTreeSet;
use std::path::Path;

const VECTORS: [&str; 16] = [
    "agent_success",
    "silent_wrong",
    "agent_turns",
    "agent_tokens",
    "hazard_catch",
    "diagnostic_fix",
    "fresh_build",
    "incremental_rebuild",
    "runtime",
    "peak_memory",
    "binary_size",
    "startup",
    "concurrency_safety",
    "cross_compile",
    "install",
    "effect_fake",
];

fn metrics() -> toml::Table {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scorecard/metrics.toml");
    let text = std::fs::read_to_string(&path).expect("read scorecard/metrics.toml");
    text.parse().expect("parse scorecard/metrics.toml")
}

#[test]
fn every_scorecard_vector_is_defined_once_with_a_metric_workload_and_win_rule() {
    let metrics = metrics();
    let rules = metrics["rules"].as_table().expect("[rules] table");
    let vectors = metrics["vector"].as_array().expect("[[vector]] entries");

    let mut ids = BTreeSet::new();
    for vector in vectors {
        let id = vector["id"].as_str().expect("vector id");
        assert!(ids.insert(id), "vector {id} is defined twice");
        for key in ["name", "metric", "unit", "workload", "source"] {
            let value = vector.get(key).and_then(|v| v.as_str()).unwrap_or("");
            assert!(!value.is_empty(), "vector {id} has no {key}");
        }
        let better = vector["better"].as_str().expect("better");
        assert!(
            better == "higher" || better == "lower",
            "vector {id}: better is {better}"
        );
        let win = vector["win"].as_str().expect("win");
        assert!(
            rules.contains_key(win),
            "vector {id}: unknown win rule {win}"
        );
        assert!(
            vector["os_dependent"].is_bool(),
            "vector {id}: os_dependent"
        );
    }

    for id in ["peak_memory", "binary_size", "startup"] {
        let vector = vectors
            .iter()
            .find(|v| v["id"].as_str() == Some(id))
            .expect("staged vector");
        let margins = vector["margin_by_group"]
            .as_table()
            .unwrap_or_else(|| panic!("vector {id} has no margin_by_group"));
        let last = margins.get("pr10").and_then(|m| m.as_float());
        assert_eq!(last, Some(0.0), "vector {id}: margin must reach zero");
    }

    let expected: BTreeSet<&str> = VECTORS.into_iter().collect();
    assert_eq!(ids, expected);
}
