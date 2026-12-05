use pretty_assertions::assert_eq;

use super::*;

fn cache() -> Value {
    json!({"client_version": "0.174.0", "models": [
        {"slug": "b", "display_name": "B", "priority": 5, "visibility": "list",
         "context_window": 200000, "effective_context_window_percent": 95,
         "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}],
         "default_reasoning_level": "high", "apply_patch_tool_type": "freeform",
         "shell_type": "unified_exec", "experimental_supported_tools": ["clock"],
         "tool_mode": "code_mode_only", "multi_agent_version": "v2",
         "supports_search_tool": true, "include_skills_usage_instructions": true,
         "model_messages": {"instructions_template": "kept"}},
        {"slug": "a", "display_name": "A", "priority": 1, "visibility": "list",
         "context_window": 100000},
        {"slug": "hidden", "priority": 0, "visibility": "hide"},
    ]})
}

#[test]
fn the_catalog_is_in_codex_order_with_the_window_codex_keeps() {
    let c = Catalog::parse(&cache()).unwrap();
    let slugs: Vec<&str> = c.models.iter().map(|m| m.slug.as_str()).collect();
    assert_eq!(slugs, vec!["hidden", "a", "b"]);
    assert_eq!(c.default_model().unwrap().slug, "a");
    let b = c.get("b").unwrap();
    assert_eq!(b.context_window, Some(190000));
    assert_eq!(b.efforts, vec!["low", "high"]);
    assert_eq!(b.effort_for("low"), Some("low".into()));
    assert_eq!(b.effort_for("xhigh"), Some("high".into()));
    assert_eq!(c.get("a").unwrap().context_window, Some(100000));
    assert_eq!(c.listed().count(), 2);
    assert_eq!(Catalog::parse(&json!({"models": []})), None);
}

#[test]
fn the_stripped_catalog_names_no_tool_of_codexs_own() {
    let s = stripped(&cache()).unwrap();
    let b = &s["models"][0];
    assert_eq!(b["apply_patch_tool_type"], Value::Null);
    assert_eq!(b["shell_type"], "disabled");
    assert_eq!(b["experimental_supported_tools"], json!([]));
    assert_eq!(b["tool_mode"], "direct");
    assert_eq!(b["multi_agent_version"], Value::Null);
    assert_eq!(b["supports_search_tool"], false);
    assert_eq!(b["include_skills_usage_instructions"], false);
    // The rest is Codex's.
    assert_eq!(b["model_messages"]["instructions_template"], "kept");
    assert_eq!(b["context_window"], 200000);
    assert!(s.get("client_version").is_none());
    assert_eq!(s["models"].as_array().unwrap().len(), 3);
}
