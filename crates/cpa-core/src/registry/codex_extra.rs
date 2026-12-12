//! `codex-extra-models` (cliproxy-rs only): Codex models declared in `config.yaml`, so a
//! server can offer a model the mirror has not published yet without a rebuild.
//!
//! Each entry is a model object from OpenAI's `/backend-api/codex/models` catalog. Only
//! `slug` is required; `plans` (default `[plus, team, pro]`) picks the plan catalogs that
//! offer it. The registry entry is derived from the catalog fields, and the full entry
//! becomes the client template, with missing fields taken from the template of the same
//! slug or the catalog default. Entries replace remote and bundled models of the same id.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::ModelInfo;
use crate::config::Config;

pub const KEY: &str = "codex-extra-models";
const DEFAULT_PLANS: [&str; 3] = ["plus", "team", "pro"];

#[derive(Debug)]
pub struct ExtraModel {
    /// Lowercase plan names: `free`, `plus`, `team` or `pro`.
    pub plans: Vec<String>,
    pub info: ModelInfo,
    /// The client catalog entry, without `plans`.
    pub template: Map<String, Value>,
}

/// The entries of this config snapshot, parsed once per snapshot. Invalid entries are
/// logged and skipped.
pub fn from_config(cfg: &Config) -> Arc<Vec<ExtraModel>> {
    struct Parsed(Arc<Vec<ExtraModel>>);
    cfg.derived(|cfg| Parsed(Arc::new(parse(cfg)))).0.clone()
}

fn parse(cfg: &Config) -> Vec<ExtraModel> {
    let Some(entries) = cfg.document.get(KEY) else {
        return Vec::new();
    };
    let entries = match serde_json::to_value(entries) {
        Ok(Value::Array(entries)) => entries,
        Ok(Value::Null) => return Vec::new(),
        _ => {
            tracing::warn!("{KEY} must be a list of Codex catalog models; ignoring it");
            return Vec::new();
        }
    };
    entries
        .into_iter()
        .enumerate()
        .filter_map(|(i, entry)| match model(entry) {
            Ok(model) => Some(model),
            Err(reason) => {
                tracing::warn!("{KEY}[{i}] ignored: {reason}");
                None
            }
        })
        .collect()
}

fn model(entry: Value) -> Result<ExtraModel, String> {
    let Value::Object(mut template) = entry else {
        return Err("not a mapping".into());
    };
    let slug = text(&template, "slug");
    if slug.is_empty() {
        return Err("slug is required".into());
    }
    let plans = match template.remove("plans") {
        None | Some(Value::Null) => DEFAULT_PLANS.iter().map(|p| (*p).to_owned()).collect(),
        Some(Value::Array(plans)) => plans
            .iter()
            .map(|p| {
                p.as_str()
                    .map(|p| p.trim().to_ascii_lowercase())
                    .ok_or("plans must be strings")
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err("plans must be a list".into()),
    };
    // Levels may be written as plain effort names; Codex expects objects.
    let levels: Vec<String> = match template.get_mut("supported_reasoning_levels") {
        Some(Value::Array(levels)) => levels
            .iter_mut()
            .filter_map(|level| {
                if let Value::String(effort) = level {
                    *level = json!({"effort": effort, "description": effort});
                }
                level.get("effort")?.as_str().map(str::to_owned)
            })
            .collect(),
        _ => Vec::new(),
    };
    let mut raw = Map::new();
    raw.insert("id".into(), Value::String(slug.clone()));
    raw.insert("object".into(), "model".into());
    raw.insert("owned_by".into(), "openai".into());
    raw.insert("type".into(), "openai".into());
    let display_name = text(&template, "display_name");
    raw.insert(
        "display_name".into(),
        Value::String(if display_name.is_empty() { slug } else { display_name }),
    );
    let description = text(&template, "description");
    if !description.is_empty() {
        raw.insert("description".into(), Value::String(description));
    }
    if let Some(context) = template.get("context_window").and_then(Value::as_i64) {
        raw.insert("context_length".into(), context.into());
    }
    if !levels.is_empty() {
        raw.insert("thinking".into(), json!({"levels": levels}));
    }
    if let Some(modalities @ Value::Array(_)) = template.get("input_modalities") {
        raw.insert("supportedInputModalities".into(), modalities.clone());
    }
    if !text(&template, "web_search_tool_type").is_empty() {
        raw.insert("native_capabilities".into(), json!({"web_search": true}));
    }
    raw.insert("support_configuration_update".into(), true.into());
    let info = ModelInfo::from_raw(raw).map_err(|e| e.to_string())?;
    Ok(ExtraModel { plans, info, template })
}

fn text(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minimal_entry_registers_for_paid_plans() {
        let cfg = Config::parse(
            "codex-extra-models:\n  - slug: gpt-9-test\n    context_window: 400000\n    supported_reasoning_levels: [low, persistent]\n    input_modalities: [text, image]\n    web_search_tool_type: text\n",
        )
        .unwrap();
        let models = from_config(&cfg);
        let [model] = models.as_slice() else {
            panic!("{models:?}")
        };
        assert_eq!(model.plans, ["plus", "team", "pro"]);
        assert_eq!(model.info.id, "gpt-9-test");
        assert_eq!(model.info.raw["display_name"], "gpt-9-test");
        assert_eq!(model.info.raw["context_length"], 400_000);
        assert_eq!(model.info.thinking.as_ref().unwrap().levels, ["low", "persistent"]);
        assert_eq!(model.info.raw["native_capabilities"]["web_search"], true);
        assert_eq!(
            model.template["supported_reasoning_levels"][1],
            json!({"effort": "persistent", "description": "persistent"})
        );
        assert!(!model.template.contains_key("plans"));
    }

    #[test]
    fn entries_without_a_slug_are_skipped() {
        let cfg =
            Config::parse("codex-extra-models:\n  - display_name: nope\n  - slug: ok\n    plans: [Free]\n").unwrap();
        let models = from_config(&cfg);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].plans, ["free"]);
    }
}
