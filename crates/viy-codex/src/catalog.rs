//! The models a subscription offers, from Codex's own copy of the list
//! (`models_cache.json`, its `ModelInfo` rows), and the catalog the chat's
//! app-server is started with: the same rows with Codex's own tools taken
//! out of every model ([`stripped`]), since a model's row, not the config,
//! decides whether Codex offers `apply_patch`, a shell, its JavaScript
//! `exec` harness or sub-agents (codex-rs `core/src/tools/spec_plan.rs`).

use serde_json::Value;
use serde_json::json;

/// One model as the pickers show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub slug: String,
    pub name: String,
    pub description: String,
    /// The reasoning efforts it takes, in the catalog's order.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// The tokens a conversation may hold: the window Codex keeps to
    /// (`effective_context_window_percent` of it).
    pub context_window: Option<u64>,
    /// Shown in the picker (Codex hides some).
    pub listed: bool,
}

impl Model {
    /// `wanted` when the model takes it, else its default.
    pub fn effort_for(&self, wanted: &str) -> Option<String> {
        if self.efforts.iter().any(|e| e == wanted) {
            return Some(wanted.to_string());
        }
        self.default_effort.clone()
    }
}

/// The models, in Codex's order (its `priority`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub models: Vec<Model>,
}

impl Catalog {
    /// From `{"models": [ModelInfo, ...]}`; `None` when it holds none.
    pub fn parse(list: &Value) -> Option<Self> {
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
                        slug,
                    },
                ))
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        rows.sort_by_key(|(priority, _)| *priority);
        Some(Self {
            models: rows.into_iter().map(|(_, m)| m).collect(),
        })
    }

    pub fn get(&self, slug: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.slug == slug)
    }

    /// The models the picker offers.
    pub fn listed(&self) -> impl Iterator<Item = &Model> {
        self.models.iter().filter(|m| m.listed)
    }

    /// Codex's first choice: the first listed model.
    pub fn default_model(&self) -> Option<&Model> {
        self.listed().next().or(self.models.first())
    }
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
