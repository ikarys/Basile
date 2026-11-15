//! Superintendent reviews platform statistics and turns model answers into validated setting proposals.

use basile_domain::proposal::SettingChange;
use basile_domain::settings::SettingDef;
use basile_domain::stats::ComponentStats;
use serde::Deserialize;

/// System prompt for the Superintendent model call.
pub const SYSTEM_PROMPT: &str = r#"
You are the Superintendent of Basile, an SRE investigation platform.
You read aggregate statistics of the agent runs over the window (per component: alert = alert analyst, ask = investigator, discovery = environment mapping) and the current platform settings with their bounds.
Propose at most 3 setting changes, only when the figures justify them; proposing nothing is a valid answer.
Each reason cites the figures (counts, rates) and the expected gain in one or two sentences.
Guidance: many budget_exhausted runs suggest raising the matching run_max_* limit; a low cache hit rate with many tool results may suggest a longer source_cache_*_seconds; a high tool error rate is not fixed by a setting, so do not propose for it.
Never propose a value outside the bounds.
Answer with JSON only: {"proposals": [{"key": "...", "value": 123, "reason": "..."}]}.
"#;

/// Maximum number of setting changes accepted from one model answer.
pub const MAX_PROPOSALS: usize = 3;

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    proposals: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    key: String,
    value: i64,
    reason: String,
}

/// Build the pretty JSON brief sent to the model.
pub fn brief(window_days: u32, stats: &[ComponentStats], settings: &[(SettingDef, i64)]) -> String {
    let components: Vec<serde_json::Value> = stats
        .iter()
        .map(|stat| serde_json::to_value(stat).unwrap_or_default())
        .collect();
    let setting_values: Vec<serde_json::Value> = settings
        .iter()
        .map(|(def, current)| {
            serde_json::json!({
                "key": def.key,
                "value": *current,
                "default": def.default,
                "min": def.min,
                "max": def.max
            })
        })
        .collect();
    let value = serde_json::json!({
        "window_days": window_days,
        "components": components,
        "settings": setting_values
    });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// Parse a model answer into validated, deduplicated setting changes.
pub fn proposals(content: &str, settings: &[(SettingDef, i64)]) -> Vec<SettingChange> {
    let Some(start) = content.find('{') else {
        return Vec::new();
    };
    let Some(end) = content.rfind('}') else {
        return Vec::new();
    };
    if start > end {
        return Vec::new();
    }

    let Ok(answer) = serde_json::from_str::<Answer>(&content[start..=end]) else {
        return Vec::new();
    };

    let mut kept: Vec<SettingChange> = Vec::new();
    for item in answer.proposals {
        if kept.len() >= MAX_PROPOSALS {
            break;
        }

        let Some(current) = settings
            .iter()
            .find(|(def, _)| def.key == item.key)
            .map(|(_, current)| *current)
        else {
            continue;
        };

        if kept.iter().any(|change| change.key == item.key) {
            continue;
        }

        let change = SettingChange {
            key: item.key,
            value: item.value,
            current,
            reason: item.reason.trim().to_string(),
        };
        if change.check().is_ok() {
            kept.push(change);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use basile_domain::settings::DEFS;

    fn fixture() -> Vec<(SettingDef, i64)> {
        DEFS.iter()
            .filter(|def| {
                def.key == "run_max_tool_calls" || def.key == "source_cache_closed_seconds"
            })
            .map(|def| {
                let current = if def.key == "run_max_tool_calls" {
                    40
                } else {
                    10800
                };
                (*def, current)
            })
            .collect()
    }

    fn setting_def(key: &str) -> SettingDef {
        fixture()
            .into_iter()
            .find(|(def, _)| def.key == key)
            .map(|(def, _)| def)
            .unwrap()
    }

    fn valid_value(def: &SettingDef, current: i64) -> i64 {
        if current < def.max {
            current + 1
        } else {
            current - 1
        }
    }

    fn two_valid_values(def: &SettingDef, current: i64) -> [i64; 2] {
        let mut values: Vec<i64> = Vec::with_capacity(2);
        if current < def.max {
            values.push(current + 1);
            if current + 1 < def.max {
                values.push(current + 2);
            }
        }
        if values.len() < 2 && current > def.min {
            values.push(current - 1);
            if current - 1 > def.min {
                values.push(current - 2);
            }
        }
        [values[0], values[1]]
    }

    #[test]
    fn brief_contains_window_components_and_settings() {
        let stats = vec![ComponentStats {
            component: "ask".into(),
            runs: 10,
            succeeded: 8,
            failed: 1,
            budget_exhausted: 1,
            cancelled: 0,
            avg_tokens: 100,
            avg_tool_calls: 2,
            tool_results: 5,
            tool_errors: 0,
            cache_hits: 4,
        }];
        let settings = fixture();
        let brief = super::brief(7, &stats, &settings);
        let value: serde_json::Value = serde_json::from_str(&brief).unwrap();
        assert_eq!(value["window_days"], serde_json::json!(7));
        assert_eq!(
            value["components"][0]["component"],
            serde_json::json!("ask")
        );
        let setting = value["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|setting| setting["key"] == serde_json::json!("run_max_tool_calls"))
            .unwrap();
        assert_eq!(setting["value"], serde_json::json!(40));
        assert!(setting["default"].is_i64());
        assert!(setting["min"].is_i64());
        assert!(setting["max"].is_i64());
    }

    #[test]
    fn proposals_parse_fenced_valid_answer() {
        let settings = fixture();
        let run = setting_def("run_max_tool_calls");
        let value = valid_value(&run, 40);
        let content = format!(
            "```json\n{{\"proposals\": [{{\"key\": \"run_max_tool_calls\", \"value\": {value}, \"reason\": \"budget exhausted\"}}]}}\n```"
        );
        let changes = super::proposals(&content, &settings);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].key, "run_max_tool_calls");
        assert_eq!(changes[0].value, value);
        assert_eq!(changes[0].current, 40);
        assert_eq!(changes[0].reason, "budget exhausted");
    }

    #[test]
    fn proposals_drop_invalid_items() {
        let settings = fixture();
        let run = setting_def("run_max_tool_calls");
        let cache = setting_def("source_cache_closed_seconds");
        let out_of_bounds = run.min - 1;
        let unchanged = 40;
        let empty_reason_value = valid_value(&cache, 10800);
        let content = serde_json::json!({
            "proposals": [
                { "key": "run_max_tool_calls", "value": out_of_bounds, "reason": "too low" },
                { "key": "unknown", "value": 1, "reason": "unknown" },
                { "key": "run_max_tool_calls", "value": unchanged, "reason": "same" },
                {
                    "key": "source_cache_closed_seconds",
                    "value": empty_reason_value,
                    "reason": ""
                }
            ]
        })
        .to_string();
        assert!(super::proposals(&content, &settings).is_empty());
    }

    #[test]
    fn proposals_duplicate_key_keeps_first() {
        let settings = fixture();
        let run = setting_def("run_max_tool_calls");
        let [first, second] = two_valid_values(&run, 40);
        let content = serde_json::json!({
            "proposals": [
                { "key": "run_max_tool_calls", "value": first, "reason": "first" },
                { "key": "run_max_tool_calls", "value": second, "reason": "second" }
            ]
        })
        .to_string();
        let changes = super::proposals(&content, &settings);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].value, first);
    }

    #[test]
    fn proposals_respect_cap() {
        let settings = fixture();
        let run = setting_def("run_max_tool_calls");
        let cache = setting_def("source_cache_closed_seconds");
        let run_values = two_valid_values(&run, 40);
        let cache_values = two_valid_values(&cache, 10800);
        let content = serde_json::json!({
            "proposals": [
                { "key": "run_max_tool_calls", "value": run_values[0], "reason": "r1" },
                {
                    "key": "source_cache_closed_seconds",
                    "value": cache_values[0],
                    "reason": "c1"
                },
                { "key": "run_max_tool_calls", "value": run_values[1], "reason": "r2" },
                {
                    "key": "source_cache_closed_seconds",
                    "value": cache_values[1],
                    "reason": "c2"
                },
                { "key": "run_max_tool_calls", "value": run_values[0], "reason": "r3" }
            ]
        })
        .to_string();
        let changes = super::proposals(&content, &settings);
        assert!(changes.len() <= MAX_PROPOSALS);
    }

    #[test]
    fn proposals_reject_garbage_and_bad_shape() {
        let settings = fixture();
        assert!(super::proposals("no json here", &settings).is_empty());
        assert!(super::proposals("{\"proposals\": \"x\"}", &settings).is_empty());
    }
}
