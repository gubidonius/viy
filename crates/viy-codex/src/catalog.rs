//! The models a subscription offers, from Codex's own copy of the list
//! (`models_cache.json`, its `ModelInfo` rows), and the catalog the chat's
//! app-server is started with: the same rows with Codex's own tools taken
//! out of every model ([`stripped`]), since a model's row, not the config,
//! decides whether Codex offers `apply_patch`, a shell, its JavaScript
//! `exec` harness or sub-agents (codex-rs `core/src/tools/spec_plan.rs`).

use serde_json::Value;
use serde_json::json;

pub use viy_reply::Catalog;
pub use viy_reply::Model;

/// The catalog in `{"models": [ModelInfo, ...]}`, in Codex's order (its
/// `priority`), with the window Codex keeps to
/// (`effective_context_window_percent` of each model's); `None` when it
/// holds none.
pub fn parse(list: &Value) -> Option<Catalog> {
    let mut rows: Vec<(i64, Model)> = list["models"]
        .as_array()?
        .iter()
        .filter_map(|m| {
            let slug = m["slug"].as_str()?.to_string();
            let window = m["context_window"].as_u64().map(|w| {
                let percent = m["effective_context_window_percent"]
                    .as_u64()
                    .unwrap_or(100)
                    .min(100);
                w * percent / 100
            });
            Some((
                m["priority"].as_i64().unwrap_or(i64::MAX),
                Model {
                    name: m["display_name"].as_str().unwrap_or(&slug).to_string(),
                    description: m["description"].as_str().unwrap_or_default().to_string(),
                    efforts: m["supported_reasoning_levels"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|l| l["effort"].as_str().map(str::to_string))
                        .collect(),
                    default_effort: m["default_reasoning_level"].as_str().map(str::to_string),
                    context_window: window,
                    listed: m["visibility"].as_str() == Some("list"),
                    images: true,
                    max_output: None,
                    slug,
                },
            ))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|(priority, _)| *priority);
    Some(Catalog {
        models: rows.into_iter().map(|(_, m)| m).collect(),
        ids_with_prefix: None,
        id_windows: Vec::new(),
    })
}

/// The catalog the app-server is started with: Codex's rows with none of
/// its own tools, so a thread offers the model only the chat's (kb d204).
/// `None` when `cache` holds no model.
pub fn stripped(cache: &Value) -> Option<Value> {
    let models: Vec<Value> = cache["models"]
        .as_array()?
        .iter()
        .filter(|m| m.is_object())
        .map(|m| {
            let mut m = m.clone();
            for (key, value) in [
                ("apply_patch_tool_type", Value::Null),
                ("shell_type", json!("disabled")),
                ("experimental_supported_tools", json!([])),
                ("tool_mode", json!("direct")),
                ("multi_agent_version", Value::Null),
                ("supports_search_tool", json!(false)),
                ("include_skills_usage_instructions", json!(false)),
                ("include_plugin_usage_instructions", json!(false)),
                ("include_apps_usage_instructions", json!(false)),
            ] {
                m[key] = value;
            }
            m
        })
        .collect();
    (!models.is_empty()).then(|| json!({"models": models}))
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
