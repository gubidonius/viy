//! The models, from `GET /v1/models` (kb f222): each one's id, name,
//! window, longest reply, whether it reads images, and its prices. The
//! list does not say which reasoning levels a model has or which models
//! are deprecated; the docs do, and [`EFFORTS`] and [`DEPRECATED`] keep
//! what they said on 2026-12-06.

use serde_json::Value;
use viy_reply::Catalog;
use viy_reply::Model;

/// Each model's reasoning levels on Chat Completions (`reasoning_effort`)
/// and its default, from the docs' thinking page (kb f222). The API takes
/// every level of the ladder on every model and maps the others onto
/// these; `none` turns the reasoning off.
const EFFORTS: [(&str, &[&str], &str); 4] = [
    (
        "abliterated-model-large-flash",
        &["none", "low", "high", "max"],
        "high",
    ),
    ("abliterated-model-large-v2", &["low", "high", "max"], "max"),
    (
        "abliterated-model",
        &["none", "low", "medium", "high", "xhigh"],
        "medium",
    ),
    ("abliterated-model-large", &["none", "high", "max"], "high"),
];

/// A model the docs did not list: the middle of the ladder.
const OTHER_EFFORTS: (&[&str], &str) = (&["low", "medium", "high"], "medium");

/// Still served for older integrations, so a chat on one goes on, but not
/// offered (the docs' models page).
const DEPRECATED: [&str; 1] = ["abliterated-model-large"];

/// The picker's order; a model not here comes after them, newest first.
const ORDER: [&str; 3] = [
    "abliterated-model-large-flash",
    "abliterated-model-large-v2",
    "abliterated-model",
];

/// The catalog in `{"data": [model, ...]}`; `None` when it holds none.
pub fn parse(list: &Value) -> Option<Catalog> {
    let mut rows: Vec<(usize, i64, Model)> = list["data"]
        .as_array()?
        .iter()
        .filter_map(|m| {
            let slug = m["id"].as_str().filter(|id| !id.is_empty())?.to_string();
            let (efforts, default) = EFFORTS
                .iter()
                .find(|(id, _, _)| *id == slug)
                .map_or(OTHER_EFFORTS, |(_, efforts, default)| (*efforts, *default));
            let usable = m["is_ready"].as_bool().unwrap_or(true)
                && m["access"]["available"].as_bool().unwrap_or(true)
                && !m["access"]["locked"].as_bool().unwrap_or(false);
            let rank = ORDER
                .iter()
                .position(|id| *id == slug)
                .unwrap_or(ORDER.len());
            let created = m["created"].as_i64().unwrap_or(0);
            let name = m["display_name"]
                .as_str()
                .or(m["name"].as_str())
                .filter(|n| !n.is_empty())
                .unwrap_or(&slug)
                .to_string();
            let model = Model {
                name,
                description: describe(m),
                efforts: efforts.iter().map(|e| (*e).to_string()).collect(),
                default_effort: Some(default.to_string()),
                context_window: m["context_length"].as_u64().filter(|n| *n > 0),
                listed: usable && !DEPRECATED.contains(&slug.as_str()),
                images: reads_images(m),
                max_output: m["max_output_length"].as_u64().filter(|n| *n > 0),
                slug,
            };
            Some((rank, -created, model))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|(rank, newest, _)| (*rank, *newest));
    Some(Catalog {
        models: rows.into_iter().map(|(_, _, m)| m).collect(),
        ids_with_prefix: None,
        id_windows: Vec::new(),
    })
}

fn reads_images(m: &Value) -> bool {
    m["input_modalities"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|kind| kind == "image")
}

/// `1M tokens, text and images, $1.00 in, $2.00 out per 1M`: what the
/// picker says of a model, its prices per million tokens.
fn describe(m: &Value) -> String {
    let mut said = Vec::new();
    if let Some(window) = m["context_length"].as_u64().filter(|n| *n > 0) {
        said.push(format!("{} tokens", tokens(window)));
    }
    said.push(
        if reads_images(m) {
            "text and images"
        } else {
            "text only"
        }
        .to_string(),
    );
    let per_million = |key: &str| {
        m["pricing"][key]
            .as_str()
            .and_then(|p| p.trim().parse::<f64>().ok())
            .map(|p| format!("${:.2}", p * 1e6))
    };
    if let (Some(input), Some(output)) = (per_million("prompt"), per_million("completion")) {
        said.push(format!("{input} in, {output} out per 1M"));
    }
    said.join(", ")
}

/// `1M`, `262K`.
fn tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{}M", n / 1_000_000)
    } else if n >= 1000 {
        format!("{}K", n / 1000)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
