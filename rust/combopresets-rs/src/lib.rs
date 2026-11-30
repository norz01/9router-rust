//! The Rust port of `internal/combopresets`.
//!
//! Builds the Cursor / Claude default combo lists the dashboard offers on the
//! Combos page.

use std::collections::HashMap;
use std::sync::OnceLock;

use providers_rs::port::get_provider_models;
use regex::Regex;

/// ErrUnknownSource is returned by Build for anything that is not a preset
/// family, so the HTTP edge can answer 400 rather than an empty list.
pub const ERR_UNKNOWN_SOURCE: &str = "source must be 'cursor' or 'claude'";

/// CursorAlias and ClaudeAlias are the registry aliases the presets seed from.
pub const CURSOR_ALIAS: &str = "cu";
pub const CLAUDE_ALIAS: &str = "cc";

/// validNamePattern is upstream's VALID_COMBO_NAME_REGEX.
static VALID_NAME_PATTERN: OnceLock<Regex> = OnceLock::new();

fn valid_name_pattern() -> &'static Regex {
    VALID_NAME_PATTERN.get_or_init(|| Regex::new(r"^[a-zA-Z0-9_.\-]+$").unwrap())
}

/// isValidName mirrors isValidComboPresetName.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty() && valid_name_pattern().is_match(name)
}

/// claudeDefaultModels mirrors src/shared/constants/cliTools.js:99-104.
#[derive(Debug, Clone)]
pub struct ClaudeDefaultModel {
    pub alias: &'static str,
    pub default_value: &'static str,
}

pub const CLAUDE_DEFAULT_MODELS: [ClaudeDefaultModel; 4] = [
    ClaudeDefaultModel {
        alias: "fable",
        default_value: "cc/claude-fable-5",
    },
    ClaudeDefaultModel {
        alias: "opus",
        default_value: "cc/claude-opus-5",
    },
    ClaudeDefaultModel {
        alias: "sonnet",
        default_value: "cc/claude-sonnet-5",
    },
    ClaudeDefaultModel {
        alias: "haiku",
        default_value: "cc/claude-haiku-4-5-20251001",
    },
];

/// claudeModelAliases mirrors CLI_TOOLS.claude.modelAliases.
pub const CLAUDE_MODEL_ALIASES: [&str; 6] =
    ["default", "sonnet", "opus", "fable", "haiku", "opusplan"];

/// claudeExtraAliasTargets are the Claude Code aliases defaultModels does not
/// list.
pub const CLAUDE_EXTRA_ALIAS_TARGETS: [(&str, &str); 2] =
    [("default", "cc/claude-sonnet-5"), ("opusplan", "cc/claude-opus-5")];

/// Item is one preset: the combo name to create and the models to seed it with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub models: Vec<String>,
    pub exists: bool,
}

/// IsValidSource reports whether source names a preset family.
pub fn is_valid_source(source: &str) -> bool {
    source == "cursor" || source == "claude"
}

/// pushItem appends an item unless the name is invalid, already taken, or the
/// model list is empty. taken is mutated only when the item is kept.
fn push_item(out: Vec<Item>, name: &str, models: Vec<String>, taken: &mut HashMap<String, bool>) -> Vec<Item> {
    if !is_valid_name(name) || taken.contains_key(name) || models.is_empty() {
        return out;
    }
    taken.insert(name.to_string(), true);
    let mut out = out;
    out.push(Item {
        name: name.to_string(),
        models,
        exists: false,
    });
    out
}

/// itemsFromModels turns a registry model list into `<alias>/<id>` presets.
fn items_from_models(out: Vec<Item>, model_ids: &[String], provider_alias: &str, taken: &mut HashMap<String, bool>) -> Vec<Item> {
    let mut out = out;
    for id in model_ids {
        if id.is_empty() {
            continue;
        }
        let model = format!("{}/{}", provider_alias, id);
        out = push_item(out, id, vec![model], taken);
    }
    out
}

/// buildClaudeItems is buildClaudePresetItems: registry `cc` first, then the
/// CLI default aliases, then the remaining aliases with an explicit target.
fn build_claude_items() -> Vec<Item> {
    let cc_models = get_provider_models(CLAUDE_ALIAS.to_string()).unwrap_or_default();
    let mut taken: HashMap<String, bool> = HashMap::with_capacity(
        cc_models.len() + CLAUDE_DEFAULT_MODELS.len() + CLAUDE_EXTRA_ALIAS_TARGETS.len(),
    );
    let mut out: Vec<Item> = Vec::new();

    out = items_from_models(out, &cc_models, CLAUDE_ALIAS, &mut taken);

    for entry in CLAUDE_DEFAULT_MODELS.iter() {
        if entry.alias.is_empty() || entry.default_value.is_empty() {
            continue;
        }
        out = push_item(out, entry.alias, vec![entry.default_value.to_string()], &mut taken);
    }

    for alias in CLAUDE_MODEL_ALIASES.iter() {
        if taken.contains_key(*alias) {
            continue;
        }
        if let Some((_, target)) = CLAUDE_EXTRA_ALIAS_TARGETS.iter().find(|(a, _)| *a == *alias) {
            out = push_item(out, alias, vec![target.to_string()], &mut taken);
        }
    }
    out
}

/// buildCursorItems prefers a live catalog (already-resolved model ids) and
/// falls back to the static `cu` registry row when there is none.
fn build_cursor_items(live_models: &[String]) -> Vec<Item> {
    let mut taken: HashMap<String, bool> = HashMap::with_capacity(live_models.len());
    if !live_models.is_empty() {
        return items_from_models(Vec::new(), live_models, CURSOR_ALIAS, &mut taken);
    }
    let cu_models = get_provider_models(CURSOR_ALIAS.to_string()).unwrap_or_default();
    items_from_models(Vec::new(), &cu_models, CURSOR_ALIAS, &mut taken)
}

/// Build returns the presets for one source, each flagged with whether a combo
/// of that name is already stored. An unknown source returns an error so the
/// caller can answer 400 instead of an empty list.
///
/// live_models is the Cursor catalog resolved from an active connection, or nil
/// when there is none; it is ignored for the Claude source.
pub fn build(source: &str, live_models: &[String], existing_names: &[String]) -> Result<Vec<Item>, String> {
    if !is_valid_source(source) {
        return Err(ERR_UNKNOWN_SOURCE.to_string());
    }
    let mut items = build_claude_items();
    if source == "cursor" {
        items = build_cursor_items(live_models);
    }

    let mut existing: HashMap<String, bool> = HashMap::with_capacity(existing_names.len());
    for name in existing_names {
        existing.insert(name.trim().to_string(), true);
    }
    for item in &mut items {
        item.exists = existing.contains_key(&item.name);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_valid_source() {
        assert!(is_valid_source("claude"));
        assert!(is_valid_source("cursor"));
        assert!(!is_valid_source(""));
        assert!(!is_valid_source("unknown"));
        assert!(!is_valid_source("Claude"));
    }

    #[test]
    fn test_build_claude() {
        let items = build("claude", &[], &[]).expect("Build(claude)");
        let cc_models = providers_rs::port::get_provider_models(CLAUDE_ALIAS.to_string()).unwrap_or_default();
        assert_eq!(
            items.len(),
            cc_models.len() + CLAUDE_DEFAULT_MODELS.len() + CLAUDE_EXTRA_ALIAS_TARGETS.len()
        );

        for id in &cc_models {
            let item = items.iter().find(|i| i.name == *id);
            assert!(item.is_some(), "registry model {} has no preset", id);
            let item = item.unwrap();
            assert_eq!(item.models.len(), 1);
            assert_eq!(item.models[0], format!("{}/{}", CLAUDE_ALIAS, id));
        }

        let want_aliases: [(&str, &str); 6] = [
            ("fable", "cc/claude-fable-5"),
            ("opus", "cc/claude-opus-5"),
            ("sonnet", "cc/claude-sonnet-5"),
            ("haiku", "cc/claude-haiku-4-5-20251001"),
            ("default", "cc/claude-sonnet-5"),
            ("opusplan", "cc/claude-opus-5"),
        ];
        for (name, model) in want_aliases.iter() {
            let item = items.iter().find(|i| i.name == *name);
            assert!(item.is_some(), "alias preset {} missing", name);
            let item = item.unwrap();
            assert_eq!(item.models.len(), 1);
            assert_eq!(item.models[0], *model);
        }

        for item in &items {
            assert!(is_valid_name(&item.name), "preset name {} is not addressable", item.name);
        }
    }

    #[test]
    fn test_build_claude_flags_existing_names() {
        let items = build("claude", &[], &[" sonnet ".to_string(), "not-a-preset".to_string()]).expect("Build(claude)");
        let flagged: Vec<&Item> = items.iter().filter(|i| i.exists).collect();
        assert_eq!(flagged.len(), 1);
        assert_eq!(flagged[0].name, "sonnet");
    }

    #[test]
    fn test_build_cursor_uses_live_catalog() {
        let live = vec!["default".to_string(), "gpt-5.3-codex".to_string()];
        let items = build("cursor", &live, &[]).expect("Build(cursor)");
        assert_eq!(items.len(), live.len());
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item.name, live[i]);
            assert_eq!(item.models[0], format!("cu/{}", live[i]));
        }
    }

    #[test]
    fn test_build_cursor_falls_back_to_registry() {
        let static_models = providers_rs::port::get_provider_models(CURSOR_ALIAS.to_string()).unwrap_or_default();
        let items = build("cursor", &[], &[]).expect("Build(cursor)");
        assert_eq!(items.len(), static_models.len());
        for item in &items {
            assert!(is_valid_name(&item.name), "cursor preset name {} is not addressable", item.name);
        }
    }

    #[test]
    fn test_build_rejects_unknown_source() {
        for source in ["", "unknown", "Claude", "cursor "] {
            assert!(build(source, &[], &[]).is_err(), "Build({:?}) should error", source);
        }
    }
}
