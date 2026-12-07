use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

/// `GET /v1/models` as abliteration.ai answered it on 2026-12-06 (kb
/// f222), less the fields viy does not read.
fn listed() -> Value {
    let model = |id: &str,
                 name: &str,
                 window: u64,
                 output: u64,
                 images: bool,
                 prices: (&str, &str),
                 created: i64| {
        let kinds = if images {
            json!(["text", "image"])
        } else {
            json!(["text"])
        };
        json!({
            "id": id, "object": "model", "name": name, "display_name": name,
            "access": {"required_checks": [], "available": true, "locked": false, "missing_requirements": []},
            "created": created, "input_modalities": kinds, "output_modalities": ["text"],
            "pricing": {"prompt": prices.0, "completion": prices.1, "image": "0", "request": "0", "input_cache_read": "0.0000001"},
            "supported_features": ["tools", "reasoning"], "is_ready": true,
            "context_length": window, "max_output_length": output, "root": "abliterated-model",
        })
    };
    json!({"object": "list", "data": [
        model("abliterated-model", "Abliterated Model", 262_144, 262_134, true, ("0.000001", "0.000003"), 1_772_252_687),
        model("abliterated-model-large", "Abliterated Large", 1_000_000, 999_990, false, ("0.000003", "0.000005"), 1_772_252_687),
        model("abliterated-model-large-v2", "Abliterated Large v2", 1_000_000, 999_990, false, ("0.000003", "0.000005"), 1_778_889_600),
        model("abliterated-model-large-flash", "Abliterated Large Flash", 1_048_576, 262_144, true, ("0.000001", "0.000002"), 1_783_382_400),
    ]})
}

#[test]
fn the_catalog_offers_the_three_current_models_flash_first() {
    let c = parse(&listed()).unwrap();
    let offered: Vec<(&str, &str, Option<u64>, bool)> = c
        .listed()
        .map(|m| (m.slug.as_str(), m.name.as_str(), m.context_window, m.images))
        .collect();
    assert_eq!(
        offered,
        [
            (
                "abliterated-model-large-flash",
                "Abliterated Large Flash",
                Some(1_048_576),
                true
            ),
            (
                "abliterated-model-large-v2",
                "Abliterated Large v2",
                Some(1_000_000),
                false
            ),
            (
                "abliterated-model",
                "Abliterated Model",
                Some(262_144),
                true
            ),
        ]
    );
    assert_eq!(
        c.default_model().unwrap().slug,
        "abliterated-model-large-flash"
    );
    // The deprecated one is not offered, but a chat on it goes on.
    let large = c.get("abliterated-model-large").unwrap();
    assert!(!large.listed);
    assert_eq!(large.efforts, ["none", "high", "max"]);
    let flash = c.get("abliterated-model-large-flash").unwrap();
    assert_eq!(
        flash.description,
        "1M tokens, text and images, $1.00 in, $2.00 out per 1M"
    );
    assert_eq!(flash.efforts, ["none", "low", "high", "max"]);
    assert_eq!(flash.default_effort.as_deref(), Some("high"));
    assert_eq!(flash.max_output, Some(262_144));
    let v2 = c.get("abliterated-model-large-v2").unwrap();
    assert_eq!(
        v2.description,
        "1M tokens, text only, $3.00 in, $5.00 out per 1M"
    );
    assert_eq!(
        (v2.efforts.len(), v2.default_effort.as_deref()),
        (3, Some("max"))
    );
    assert_eq!(
        c.get("abliterated-model").unwrap().description,
        "262K tokens, text and images, $1.00 in, $3.00 out per 1M"
    );
}

#[test]
fn a_new_or_unready_model_is_listed_after_the_known_ones_or_not_at_all() {
    let mut list = listed();
    let data = list["data"].as_array_mut().unwrap();
    data.push(
        json!({"id": "abliterated-model-next", "display_name": "Next", "created": 1_800_000_000,
                     "context_length": 2_000_000, "is_ready": true}),
    );
    data.push(
        json!({"id": "abliterated-model-locked", "created": 1_900_000_000,
                     "access": {"available": false, "locked": true}}),
    );
    let c = parse(&list).unwrap();
    let slugs: Vec<&str> = c.models.iter().map(|m| m.slug.as_str()).collect();
    assert_eq!(
        slugs,
        [
            "abliterated-model-large-flash",
            "abliterated-model-large-v2",
            "abliterated-model",
            "abliterated-model-locked",
            "abliterated-model-next",
            "abliterated-model-large",
        ]
    );
    let next = c.get("abliterated-model-next").unwrap();
    assert!(next.listed);
    assert_eq!(next.efforts, ["low", "medium", "high"]);
    assert_eq!(next.description, "2M tokens, text only");
    assert!(!next.images);
    assert!(!c.get("abliterated-model-locked").unwrap().listed);
    assert_eq!(parse(&json!({"data": []})), None);
    assert_eq!(parse(&json!({"error": {}})), None);
}
