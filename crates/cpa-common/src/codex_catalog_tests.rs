//! Replays tests/fixtures/codex_catalog_go.json.gz, written by Go's catalog builder at
//! v8.0.35 with the registry facts it looked up (tests/reference/codex_client/README.md).

use super::*;
use serde_json::Value;

#[test]
fn codex_supplement_templates_keep_upstream_capabilities() {
    let data = include_bytes!("codex_client_models_supplement.json");
    assert!(validate(data).is_ok());
    let templates = templates().unwrap();
    for (slug, context, client) in [
        ("gpt-6.2-sol", 500_000, "0.166.0"),
        ("gpt-6.2-astra", 272_000, "0.166.0"),
        ("gpt-6.3-astra", 272_000, "0.177.0"),
    ] {
        let model = &templates.by_slug[slug];
        assert_eq!(int(model, "context_window"), context);
        assert_eq!(int(model, "max_context_window"), 872_000);
        assert_eq!(string(model, "minimal_client_version"), client);
        assert!(!string(model, "base_instructions").is_empty());
    }
}

struct Paid;

impl Registry for Paid {
    fn lookup(&self, id: &str, _: Option<&str>) -> Option<ModelFacts> {
        let levels = match id {
            "gpt-6.2-sol" => r#"{"levels":["low","medium","high","xhigh","max","ultra"]}"#,
            "gpt-6.3-astra" => r#"{"levels":["low","medium","high","xhigh","max","ultra","persistent"]}"#,
            _ => return None,
        };
        Some(ModelFacts {
            id: id.into(),
            thinking: serde_json::from_str(levels).ok(),
            ..Default::default()
        })
    }
    fn providers(&self, _: &str) -> Vec<String> {
        vec!["codex".into()]
    }
    fn web_search(&self, _: &str) -> Option<bool> {
        None
    }
}

#[test]
fn paid_supplement_reaches_clients_with_reasoning_levels() {
    for (id, client, want) in [
        (
            "gpt-6.2-sol",
            "0.169.0",
            &["low", "medium", "high", "xhigh", "max", "ultra"][..],
        ),
        (
            "gpt-6.3-astra",
            "0.177.1",
            &["low", "medium", "high", "xhigh", "max", "ultra", "persistent"][..],
        ),
    ] {
        let model: Map = GoValue::from_json(&serde_json::json!({"id": id}))
            .into_object()
            .unwrap();
        let out = build_response(&[model], &Paid, None, false, client);
        let out: Value = serde_json::from_slice(&marshal_compact(&out)).unwrap();
        let efforts: Vec<_> = out["models"][0]["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["effort"].as_str().unwrap())
            .collect();
        assert_eq!(efforts, want, "{id}");
    }
}

#[test]
fn config_templates_overlay_the_same_slug() {
    let entry = |v: Value| v.as_object().unwrap().clone();
    set_config_templates(&[
        entry(serde_json::json!({"slug": "gpt-6.3-astra", "display_name": "Configured"})),
        entry(serde_json::json!({"slug": "gpt-9-new", "context_window": 5})),
    ]);
    let templates = templates().unwrap();
    let astra = &templates.by_slug["gpt-6.3-astra"];
    assert_eq!(string(astra, "display_name"), "Configured");
    assert!(!string(astra, "base_instructions").is_empty());
    let new = &templates.by_slug["gpt-9-new"];
    assert_eq!(int(new, "context_window"), 5);
    assert_eq!(
        string(new, "base_instructions"),
        string(&templates.default, "base_instructions")
    );
    set_config_templates(&[]);
    assert!(!super::templates().unwrap().by_slug.contains_key("gpt-9-new"));
}

fn fixture() -> Value {
    use std::io::Read;
    let gz = include_bytes!("../tests/fixtures/codex_catalog_go.json.gz");
    let mut text = String::new();
    flate2::read::GzDecoder::new(&gz[..]).read_to_string(&mut text).unwrap();
    serde_json::from_str(&text).unwrap()
}

struct Recorded<'a>(&'a Value);

fn facts(v: &Value) -> Option<ModelFacts> {
    if v.is_null() {
        return None;
    }
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let strings = |k: &str| {
        v[k].as_array()
            .map(|a| a.iter().map(|x| x.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    };
    Some(ModelFacts {
        id: s("id"),
        kind: s("type"),
        owned_by: s("owned_by"),
        display_name: s("display_name"),
        description: s("description"),
        context_length: v["context_length"].as_i64().unwrap_or_default(),
        metadata_model_id: s("metadata_model_id"),
        thinking: (!v["thinking"].is_null()).then(|| serde_json::from_value(v["thinking"].clone()).unwrap()),
        explicit_thinking: v["explicit_thinking"].as_bool().unwrap_or_default(),
        input_modalities: strings("input_modalities"),
        explicit_input_modalities: v["explicit_input_modalities"].as_bool().unwrap_or_default(),
    })
}

impl Registry for Recorded<'_> {
    fn lookup(&self, id: &str, provider: Option<&str>) -> Option<ModelFacts> {
        let key = match provider {
            Some(p) => format!("{id}|{p}"),
            None => id.to_owned(),
        };
        let recorded = self.0["lookups"]
            .get(&key)
            .unwrap_or_else(|| panic!("Go never looked up {key:?}"));
        facts(recorded)
    }

    fn providers(&self, id: &str) -> Vec<String> {
        self.0["providers"][id]
            .as_array()
            .map(|a| a.iter().map(|p| p.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    }

    fn web_search(&self, id: &str) -> Option<bool> {
        self.0["web_search"][id].as_bool()
    }
}

#[test]
fn catalogs_match_go() {
    let fixture = fixture();
    let available: Vec<Map> = fixture["available"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| GoValue::from_json(m).into_object().expect("an object"))
        .collect();
    let registry = Recorded(&fixture);
    let patch_table = &fixture["apply_patch"];
    let patch = |id: &str| patch_table[id].as_bool().unwrap_or(false);
    let vectors = fixture["vectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 5);
    for v in vectors {
        let capability: Option<&dyn Fn(&str) -> bool> = if v["apply_patch"] == true { Some(&patch) } else { None };
        let out = build_response(
            &available,
            &registry,
            capability,
            v["optimize"].as_bool().unwrap(),
            v["version"].as_str().unwrap(),
        );
        let got = String::from_utf8(marshal_compact(&out)).unwrap();
        let want = v["out"].as_str().unwrap();
        if got != want {
            let (g, w): (Value, Value) = (serde_json::from_str(&got).unwrap(), serde_json::from_str(want).unwrap());
            for (gm, wm) in g["models"]
                .as_array()
                .unwrap()
                .iter()
                .zip(w["models"].as_array().unwrap())
            {
                assert_eq!(gm, wm, "version {:?}: model {}", v["version"], wm["slug"]);
            }
            assert_eq!(got, want, "version {:?}", v["version"]);
        }
    }
}

#[test]
fn validation_matches_go() {
    let fixture = fixture();
    for case in fixture["validation"].as_array().unwrap() {
        let want = case["err"].as_str().unwrap();
        let got = validate(case["in"].as_str().unwrap().as_bytes())
            .err()
            .unwrap_or_default();
        if want.starts_with("decode Codex client model catalog:") {
            // encoding/json's wording differs; the prefix and the failure match.
            assert!(got.starts_with("decode Codex client model catalog:"), "{got}");
        } else {
            assert_eq!(got, want, "{}", case["in"]);
        }
    }
    assert!(validate(crate::codex_client::CLIENT_MODELS_JSON.as_bytes()).is_ok());
    // Since e240bd84 a catalog without `gpt-5.5` is valid; its first model becomes the
    // default template.
    let other = r#"{"models":[{"slug":"other","display_name":"a","description":"b","base_instructions":"c","minimal_client_version":"0","visibility":"list","default_reasoning_level":"low","context_window":1,"max_context_window":5,"priority":0,"supported_reasoning_levels":[{"effort":"low"}]}]}"#;
    assert_eq!(validate(other.as_bytes()), Ok(()));
}

#[test]
fn versions_compare_like_go() {
    assert!(extended_levels(""));
    assert!(extended_levels("garbage"));
    assert!(extended_levels("0.144.0"));
    assert!(extended_levels("V0.144.0-rc1"));
    assert!(!extended_levels("0.143.99"));
    assert!(!extended_levels("0.143"));
    assert!(extended_levels("0.144"));
    // Go cuts at the first `-` or `+` before parsing, so only a bad part fails.
    assert_eq!(compare_versions("1.-2", "1"), Some(0));
    assert_eq!(compare_versions("1.x", "1"), None);
}
