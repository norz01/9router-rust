//! The Rust port of `internal/db/jailbreak.go`.
//! Jailbreak prompt management on Repo.

use crate::Error;
use crate::Repo;

use crate::jailbreak_keywords::JailbreakRuleSet;
use crate::jailbreak_keywords::{new_jailbreak_keyword_rule, normalize_jailbreak_keywords};

const JAILBREAK_SCOPE: &str = "jailbreak";
const JAILBREAK_DOC_KEY: &str = "default";
const JAILBREAK_DOC_PREFIX: &str = "doc:";
const JAILBREAK_MODEL_PREFIX: &str = "model:";
const JAILBREAK_EXCLUDE_KEY: &str = "exclude";

// JailbreakDoc is the agents.md-style injection document: one system prompt
// prepended to every request routed through a model whose toggle is on.
// geminiSafety additionally switches the Gemini-native safety filters off via
// the official safetySettings field, from the same switch.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct JailbreakDoc {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub gemini_safety: bool,
    pub source: String,
    pub kind: String,
    pub keywords: Vec<crate::jailbreak_keywords::JailbreakKeyword>,
    pub excludes: Vec<crate::jailbreak_keywords::JailbreakKeyword>,
    pub order: i32,
    pub created_at: String,
    pub updated_at: String,
}

// JailbreakModelConfig holds the binding between a model and a preset.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct JailbreakModelConfig {
    pub enabled: bool,
    pub preset_id: String,
}

impl Repo {
    /// GetJailbreakDoc returns the default saved document, or zero values when none was
    // saved yet — no doc means no injection anywhere.
    pub fn get_jailbreak_doc(&self) -> crate::Result<Option<JailbreakDoc>> {
        self.get_jailbreak_preset("default")
    }

    /// SaveJailbreakDoc saves or updates a preset.
    pub fn save_jailbreak_doc(&self, d: &JailbreakDoc) -> crate::Result<()> {
        let mut d = d.clone();
        if d.id.is_empty() {
            d.id = JAILBREAK_DOC_KEY.to_string();
        }
        self.save_jailbreak_preset(&d)
    }

    /// GetJailbreakPreset loads a preset by ID. "default" checks both doc:default and default.
    pub fn get_jailbreak_preset(&self, id: &str) -> crate::Result<Option<JailbreakDoc>> {
        if id.is_empty() || id == "default" {
            let doc = self.get_jailbreak_doc_by_key(JAILBREAK_DOC_KEY)?;
            if let Some(doc) = doc
                && !doc.prompt.is_empty()
            {
                let mut doc = doc;
                doc.id = "default".to_string();
                if doc.name.is_empty() {
                    doc.name = "Default".to_string();
                }
                return Ok(Some(doc));
            }
            let doc = self.get_jailbreak_doc_by_key(&format!("{}default", JAILBREAK_DOC_PREFIX))?;
            if let Some(doc) = doc {
                let mut doc = doc;
                doc.id = "default".to_string();
                if doc.name.is_empty() {
                    doc.name = "Default".to_string();
                }
                return Ok(Some(doc));
            }
            return Ok(Some(JailbreakDoc {
                id: "default".to_string(),
                name: "Default".to_string(),
                ..Default::default()
            }));
        }

        let doc = self.get_jailbreak_doc_by_key(&format!("{}{}", JAILBREAK_DOC_PREFIX, id))?;
        if doc.is_none() {
            return Ok(None);
        }
        let mut doc = doc.unwrap();
        doc.id = id.to_string();
        Ok(Some(doc))
    }

    fn get_jailbreak_doc_by_key(&self, key: &str) -> crate::Result<Option<JailbreakDoc>> {
        let result = self.db().query_params(
            "SELECT value FROM kv WHERE scope = ? AND key = ? LIMIT 1",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(key.to_string()),
            ],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap()[0];
        let raw = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let d: JailbreakDoc = serde_json::from_str(&raw)
            .map_err(|e| Error::Db(format!("parse jailbreak doc {key}: {e}")))?;
        Ok(Some(d))
    }

    /// SaveJailbreakPreset saves or updates a preset.
    pub fn save_jailbreak_preset(&self, d: &JailbreakDoc) -> crate::Result<()> {
        if d.id.is_empty() {
            return Err(crate::Error::Db("nil jailbreak doc".to_string()));
        }
        // Timestamps are store-owned: a caller that sends none gets "now", and an
        // existing preset keeps its original CreatedAt so "newest" stays truthful.
        let now = crate::repos::now_utc();
        let mut d = d.clone();
        if d.created_at.is_empty() {
            let existing = self.get_jailbreak_doc_by_key(JAILBREAK_DOC_KEY)?;
            if let Some(existing) = existing {
                if !existing.created_at.is_empty() {
                    d.created_at = existing.created_at.clone();
                } else {
                    d.created_at = now.clone();
                }
            } else {
                d.created_at = now.clone();
            }
        }
        d.updated_at = now.clone();
        let mut id = d.id.clone();
        if id.is_empty() {
            id = "default".to_string();
            d.id = id.clone();
        }
        if d.name.is_empty() {
            if !d.source.is_empty() {
                d.name = d.source.clone();
            } else {
                d.name = id.clone();
            }
        }
        let keywords = normalize_jailbreak_keywords(&d.keywords)
            .map_err(|e| Error::Db(format!("normalize jailbreak keywords: {e}")))?;
        d.keywords = keywords;
        let raw = serde_json::to_string(&d)
            .map_err(|e| Error::Db(format!("parse jailbreak doc {}: {e}", d.id)))?;
        let key = if id == "default" {
            JAILBREAK_DOC_KEY.to_string()
        } else {
            format!("{}{}", JAILBREAK_DOC_PREFIX, id)
        };
        self.db().execute_params(
            "INSERT INTO kv (scope, key, value) VALUES (?, ?, ?)\n             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(key),
                crate::JsonValue::String(raw),
            ],
        )?;
        self.invalidate_jailbreak_ruleset();
        Ok(())
    }

    /// DeleteJailbreakPreset removes a preset by ID and unbinds every model armed to it.
    pub fn delete_jailbreak_preset(&self, id: &str) -> crate::Result<()> {
        if id.is_empty() {
            return Ok(());
        }
        let mut keys = vec![format!("{}{}", JAILBREAK_DOC_PREFIX, id)];
        if id == "default" {
            keys.push(JAILBREAK_DOC_KEY.to_string());
        }
        for k in keys {
            self.db().execute_params(
                "DELETE FROM kv WHERE scope = ? AND key = ?",
                &[
                    crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                    crate::JsonValue::String(k.clone()),
                ],
            )?;
        }

        // Automatically unbind every model armed to this preset.
        let rows = self.db().query_params(
            "SELECT key, value FROM kv WHERE scope = ? AND key LIKE ?",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}%", JAILBREAK_MODEL_PREFIX)),
            ],
        )?;
        let mut to_delete = Vec::new();
        for row in rows.rows() {
            let k = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw = match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let mut cfg: JailbreakModelConfig = serde_json::from_str(&raw).unwrap_or_default();
            if cfg.preset_id.is_empty() {
                cfg.preset_id = JAILBREAK_DOC_KEY.to_string();
            }
            if cfg.enabled && cfg.preset_id == id {
                to_delete.push(k);
            }
        }
        for k in to_delete {
            self.db().execute_params(
                "DELETE FROM kv WHERE scope = ? AND key = ?",
                &[
                    crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                    crate::JsonValue::String(k.clone()),
                ],
            )?;
        }

        self.invalidate_jailbreak_ruleset();
        Ok(())
    }

    /// GetJailbreakExcludes returns the global exclude list: model ids matching one
    // of these rules are never injected, whatever any preset or exact binding
    // says. An empty list means nothing is excluded.
    pub fn get_jailbreak_excludes(
        &self,
    ) -> crate::Result<Vec<crate::jailbreak_keywords::JailbreakKeyword>> {
        let result = self.db().query_params(
            "SELECT value FROM kv WHERE scope = ? AND key = ? LIMIT 1",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(JAILBREAK_EXCLUDE_KEY.to_string()),
            ],
        )?;
        if result.row_count() == 0 {
            return Ok(Vec::new());
        }
        let row = &result.rows().next().unwrap()[0];
        let raw = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return Ok(Vec::new()),
        };
        let rules: Vec<crate::jailbreak_keywords::JailbreakKeyword> =
            serde_json::from_str(&raw).unwrap_or_default();
        normalize_jailbreak_keywords(&rules)
            .map_err(|e| Error::Db(format!("normalize jailbreak excludes: {e}")))
    }

    /// SaveJailbreakExcludes replaces the global exclude list.
    pub fn save_jailbreak_excludes(
        &self,
        rules: &[crate::jailbreak_keywords::JailbreakKeyword],
    ) -> crate::Result<()> {
        let normalized = normalize_jailbreak_keywords(rules)
            .map_err(|e| Error::Db(format!("normalize jailbreak excludes: {e}")))?;
        let raw = serde_json::to_string(&normalized)
            .map_err(|e| Error::Db(format!("marshal jailbreak excludes: {e}")))?;
        self.db().execute_params(
            "INSERT INTO kv (scope, key, value) VALUES (?, ?, ?)\n             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(JAILBREAK_EXCLUDE_KEY.to_string()),
                crate::JsonValue::String(raw),
            ],
        )?;
        self.invalidate_jailbreak_ruleset();
        Ok(())
    }

    /// jailbreakRuleset returns the cached snapshot, building it on first use after
    // startup or a write.
    pub fn jailbreak_ruleset(&self) -> crate::Result<JailbreakRuleSet> {
        if let Some(rs) = self.jailbreak_rules.read().unwrap().as_ref() {
            return Ok(rs.clone());
        }
        let _guard = self.jb_build.lock().unwrap();
        if let Some(rs) = self.jailbreak_rules.read().unwrap().as_ref() {
            return Ok(rs.clone());
        }
        let rs = self.build_jailbreak_ruleset();
        match rs {
            Ok(rs) => {
                self.jailbreak_rules.write().unwrap().replace(rs.clone());
                Ok(rs)
            }
            Err(err) => {
                // One failed build must not become a query per request, and it must
                // not inject anything either: an empty snapshot means pass-through.
                tracing::warn!("jailbreak ruleset build failed: {err}");
                let rs = JailbreakRuleSet::new();
                self.jailbreak_rules.write().unwrap().replace(rs.clone());
                Ok(rs)
            }
        }
    }

    /// invalidateJailbreakRuleset drops the snapshot so the next request rebuilds
    // it. Every jailbreak write calls this.
    pub fn invalidate_jailbreak_ruleset(&self) {
        *self.jailbreak_rules.write().unwrap() = None;
    }

    fn build_jailbreak_ruleset(&self) -> crate::Result<JailbreakRuleSet> {
        let mut rs = JailbreakRuleSet::new();

        let p_rows = self.db().query_params(
            "SELECT key, value FROM kv WHERE scope = ? AND (key LIKE ? OR key = ?)",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}%", JAILBREAK_DOC_PREFIX)),
                crate::JsonValue::String(JAILBREAK_DOC_KEY.to_string()),
            ],
        )?;
        for row in p_rows.rows() {
            let k = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw = match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let doc = parse_jailbreak_preset_row(&k, &raw);
            if doc.is_none() {
                continue;
            }
            let doc = doc.unwrap();
            rs.presets.insert(doc.id.clone(), doc);
        }

        let m_rows = self.db().query_params(
            "SELECT key, value FROM kv WHERE scope = ? AND key LIKE ?",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}%", JAILBREAK_MODEL_PREFIX)),
            ],
        )?;
        for m_row in m_rows.rows() {
            let k = match &m_row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw = match &m_row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let mut cfg: JailbreakModelConfig = serde_json::from_str(&raw).unwrap_or_default();
            if !cfg.enabled {
                continue;
            }
            if cfg.preset_id.is_empty() {
                cfg.preset_id = JAILBREAK_DOC_KEY.to_string();
            }
            let model_id = k
                .strip_prefix(JAILBREAK_MODEL_PREFIX)
                .unwrap_or(&k)
                .to_string();
            rs.exact.insert(model_id, cfg);
        }

        // Flatten the global exclude list first, then the per-preset rules in
        // preset-id order so the length tie-break is stable.
        let global_excludes = self.get_jailbreak_excludes()?;
        for kw in global_excludes {
            match new_jailbreak_keyword_rule(String::new(), kw) {
                Ok(rule) => rs.excludes.push(rule),
                Err(err) => tracing::warn!("skip global exclude: {err}"),
            }
        }

        let mut preset_ids: Vec<String> = rs.presets.keys().cloned().collect();
        preset_ids.sort();
        for id in &preset_ids {
            let doc = match rs.presets.get(id) {
                Some(d) => d.clone(),
                None => continue,
            };
            for kw in &doc.excludes {
                match new_jailbreak_keyword_rule(id.clone(), kw.clone()) {
                    Ok(rule) => rs.preset_excludes.entry(id.clone()).or_default().push(rule),
                    Err(err) => tracing::warn!("skip exclude preset={id}: {err}"),
                }
            }
            if doc.prompt.is_empty() {
                continue; // a preset with nothing to inject cannot win a match
            }
            for kw in &doc.keywords {
                match new_jailbreak_keyword_rule(id.clone(), kw.clone()) {
                    Ok(rule) => rs.rules.push(rule),
                    Err(err) => tracing::warn!("skip keyword preset={id}: {err}"),
                }
            }
        }
        Ok(rs)
    }

    /// GetJailbreakDocForModel returns the resolved preset document for a single
    // model id: an exact binding first, then a keyword rule.
    pub fn get_jailbreak_doc_for_model(
        &self,
        model_id: &str,
    ) -> crate::Result<Option<JailbreakDoc>> {
        self.resolve_jailbreak_doc(&[model_id.to_string()])
    }

    /// JailbreakModelEnabled reads one model's toggle. A missing entry means off.
    pub fn jailbreak_model_enabled(&self, model_id: &str) -> crate::Result<bool> {
        let cfg = self.get_jailbreak_model_config(model_id)?;
        Ok(cfg.enabled)
    }

    /// GetJailbreakModelConfig reads one model's configuration.
    pub fn get_jailbreak_model_config(
        &self,
        model_id: &str,
    ) -> crate::Result<JailbreakModelConfig> {
        let result = self.db().query_params(
            "SELECT value FROM kv WHERE scope = ? AND key = ? LIMIT 1",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}{}", JAILBREAK_MODEL_PREFIX, model_id)),
            ],
        )?;
        if result.row_count() == 0 {
            return Ok(JailbreakModelConfig {
                enabled: false,
                preset_id: String::new(),
            });
        }
        let row = &result.rows().next().unwrap()[0];
        let raw = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let mut cfg: JailbreakModelConfig = serde_json::from_str(&raw)
            .map_err(|e| Error::Db(format!("parse jailbreak config for {model_id}: {e}")))?;
        if cfg.enabled && cfg.preset_id.is_empty() {
            cfg.preset_id = JAILBREAK_DOC_KEY.to_string();
        }
        Ok(cfg)
    }

    /// SetJailbreakModel flips one model's toggle, defaulting preset to "default".
    pub fn set_jailbreak_model(&self, model_id: &str, enabled: bool) -> crate::Result<()> {
        self.set_jailbreak_model_preset(model_id, JAILBREAK_DOC_KEY, enabled)
    }

    /// SetJailbreakModelPreset binds a preset to a model.
    pub fn set_jailbreak_model_preset(
        &self,
        model_id: &str,
        preset_id: &str,
        enabled: bool,
    ) -> crate::Result<()> {
        if model_id.is_empty() {
            return Err(Error::Db("empty model id".to_string()));
        }
        let mut preset_id = preset_id.to_string();
        if preset_id.is_empty() || preset_id == "off" || preset_id == "none" {
            preset_id = String::new();
        }
        let cfg = JailbreakModelConfig { enabled, preset_id };
        let raw = serde_json::to_string(&cfg)
            .map_err(|e| Error::Db(format!("marshal jailbreak model config: {e}")))?;
        let result = self.db().execute_params(
            "INSERT INTO kv (scope, key, value) VALUES (?, ?, ?)\n             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}{}", JAILBREAK_MODEL_PREFIX, model_id)),
                crate::JsonValue::String(raw),
            ],
        );
        if result.is_ok() {
            self.invalidate_jailbreak_ruleset();
        }
        result.map(|_| ())
    }

    /// ListJailbreakModels returns the models whose toggles are on.
    pub fn list_jailbreak_models(&self) -> crate::Result<std::collections::HashMap<String, bool>> {
        let cfgs = self.list_jailbreak_model_configs()?;
        let mut out = std::collections::HashMap::with_capacity(cfgs.len());
        for (k, c) in &cfgs {
            if c.enabled {
                out.insert(k.clone(), true);
            }
        }
        Ok(out)
    }

    /// ListJailbreakModelConfigs returns all model configurations. Any models bound to
    // a preset that no longer exists are cleaned up and unbound to off.
    pub fn list_jailbreak_model_configs(
        &self,
    ) -> crate::Result<std::collections::HashMap<String, JailbreakModelConfig>> {
        let mut valid_presets = std::collections::HashMap::<String, bool>::new();
        let p_rows = self.db().query_params(
            "SELECT key FROM kv WHERE scope = ? AND (key LIKE ? OR key = ?)",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}%", JAILBREAK_DOC_PREFIX)),
                crate::JsonValue::String(JAILBREAK_DOC_KEY.to_string()),
            ],
        )?;
        for row in p_rows.rows() {
            let pk = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            if pk == JAILBREAK_DOC_KEY
                || pk == format!("{}{}", JAILBREAK_DOC_PREFIX, JAILBREAK_DOC_KEY)
            {
                valid_presets.insert(JAILBREAK_DOC_KEY.to_string(), true);
            } else if let Some(stripped) = pk.strip_prefix(JAILBREAK_DOC_PREFIX) {
                valid_presets.insert(stripped.to_string(), true);
            }
        }

        let rows = self.db().query_params(
            "SELECT key, value FROM kv WHERE scope = ? AND key LIKE ?",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}%", JAILBREAK_MODEL_PREFIX)),
            ],
        )?;
        let mut out = std::collections::HashMap::new();
        let mut orphaned = Vec::new();
        for row in rows.rows() {
            let k = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw = match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let mut cfg: JailbreakModelConfig = serde_json::from_str(&raw).unwrap_or_default();
            if cfg.enabled {
                if cfg.preset_id.is_empty() {
                    cfg.preset_id = JAILBREAK_DOC_KEY.to_string();
                }
                if !valid_presets.is_empty() && !valid_presets.contains_key(&cfg.preset_id) {
                    orphaned.push(k);
                    continue;
                }
            }
            let model_id = k
                .strip_prefix(JAILBREAK_MODEL_PREFIX)
                .unwrap_or(&k)
                .to_string();
            out.insert(model_id, cfg);
        }
        for k in &orphaned {
            let _ = self.db().execute_params(
                "DELETE FROM kv WHERE scope = ? AND key = ?",
                &[
                    crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                    crate::JsonValue::String(k.clone()),
                ],
            );
        }
        if !orphaned.is_empty() {
            self.invalidate_jailbreak_ruleset();
        }
        Ok(out)
    }

    const JAILBREAK_USAGE_PREFIX: &str = "usage:";

    /// RecordJailbreakUsage bumps the injection counter for one preset. Best-effort.
    pub fn record_jailbreak_usage(&self, preset_id: &str) -> crate::Result<()> {
        if preset_id.is_empty() {
            return Ok(());
        }
        let key = format!("{}{}", Self::JAILBREAK_USAGE_PREFIX, preset_id);
        let result = self.db().query_params(
            "SELECT value FROM kv WHERE scope = ? AND key = ? LIMIT 1",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(key.clone()),
            ],
        );
        let mut n: i64 = 0;
        if let Ok(result) = result
            && result.row_count() > 0
        {
            let row = &result.rows().next().unwrap()[0];
            let raw = match row {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            if !raw.is_empty() {
                n = raw.trim().parse::<i64>().unwrap_or(0);
            }
        }
        n += 1;
        let val = n.to_string();
        let result = self.db().execute_params(
            "INSERT INTO kv (scope, key, value) VALUES (?, ?, ?)\n             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(key),
                crate::JsonValue::String(val),
            ],
        );
        result.map(|_| ())
    }

    /// JailbreakUsage returns the injection counter for every preset that has one.
    pub fn jailbreak_usage(&self) -> crate::Result<std::collections::HashMap<String, i64>> {
        let rows = self.db().query_params(
            "SELECT key, value FROM kv WHERE scope = ? AND key LIKE ?",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}%", Self::JAILBREAK_USAGE_PREFIX)),
            ],
        )?;
        let mut out = std::collections::HashMap::new();
        for row in rows.rows() {
            let key = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw = match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let id = key
                .strip_prefix(Self::JAILBREAK_USAGE_PREFIX)
                .unwrap_or(&key)
                .to_string();
            let n = raw.trim().parse::<i64>().unwrap_or(0);
            out.insert(id, n);
        }
        Ok(out)
    }

    /// ReorderJailbreakPresets stores the operator's arrangement.
    pub fn reorder_jailbreak_presets(&self, order: &[String]) -> crate::Result<()> {
        for (i, id) in order.iter().enumerate() {
            if id.is_empty() {
                continue;
            }
            let mut key = format!("{}{}", JAILBREAK_DOC_PREFIX, id);
            if id == JAILBREAK_DOC_KEY {
                key = JAILBREAK_DOC_KEY.to_string();
            }
            let doc = self.get_jailbreak_doc_by_key(&key)?;
            let Some(doc) = doc else {
                continue; // an id that no longer exists is skipped, not an error
            };
            let mut doc = doc;
            doc.order = (i + 1) as i32;
            self.save_jailbreak_preset(&doc)?;
        }
        Ok(())
    }

    /// DeleteJailbreakModel removes one binding outright.
    pub fn delete_jailbreak_model(&self, model_id: &str) -> crate::Result<()> {
        if model_id.is_empty() {
            return Err(Error::Db("empty model id".to_string()));
        }
        let result = self.db().execute_params(
            "DELETE FROM kv WHERE scope = ? AND key = ?",
            &[
                crate::JsonValue::String(JAILBREAK_SCOPE.to_string()),
                crate::JsonValue::String(format!("{}{}", JAILBREAK_MODEL_PREFIX, model_id)),
            ],
        );
        if result.is_ok() {
            self.invalidate_jailbreak_ruleset();
        }
        result.map(|_| ())
    }

    /// ResolveJailbreakDoc resolves the injection document for one request. ids are
    // the candidate ids in specificity order: the id the client sent first, then
    // each forwarded leg id.
    pub fn resolve_jailbreak_doc(&self, ids: &[String]) -> crate::Result<Option<JailbreakDoc>> {
        let rs = self.jailbreak_ruleset()?;

        // The global exclude list is absolute: it outranks every preset and every
        // exact binding.
        if rs.excluded("", ids) {
            return Ok(None);
        }

        for id in ids {
            if id.is_empty() {
                continue;
            }
            if let Some(cfg) = rs.exact.get(id) {
                if !cfg.enabled {
                    continue;
                }
                let mut preset_id = cfg.preset_id.clone();
                if preset_id.is_empty() {
                    preset_id = JAILBREAK_DOC_KEY.to_string();
                }
                let doc = match rs.presets.get(&preset_id) {
                    Some(d) => d.clone(),
                    None => continue, // orphan binding: the preset is gone, keep looking
                };
                if rs.excluded(&preset_id, ids) {
                    return Ok(None); // this preset denies the request
                }
                return Ok(Some(doc)); // authoritative, even when the preset prompt is empty
            }
        }

        let mut best: Option<usize> = None;
        for id in ids {
            if id.is_empty() {
                continue;
            }
            for (i, rule) in rs.rules.iter().enumerate() {
                if !rule.matches(id) {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some(b) => rule.text.len() > rs.rules[b].text.len(),
                };
                if better {
                    best = Some(i);
                }
            }
            if best.is_some() {
                break; // an earlier id outranks a later one
            }
        }
        let Some(best) = best else {
            return Ok(None);
        };
        let preset_id = rs.rules[best].preset_id.clone();
        if rs.excluded(&preset_id, ids) {
            return Ok(None); // the winning preset denies the request
        }
        let doc = match rs.presets.get(&preset_id) {
            Some(d) => d.clone(),
            None => return Ok(None),
        };
        if doc.prompt.is_empty() {
            return Ok(None);
        }
        Ok(Some(doc))
    }

    /// ExplainJailbreakDoc resolves ids the same way ResolveJailbreakDoc does,
    // and reports which rule won.
    pub fn explain_jailbreak_doc(&self, ids: &[String]) -> crate::Result<JailbreakMatch> {
        let rs = self.jailbreak_ruleset()?;
        if rs.excluded("", ids) {
            return Ok(JailbreakMatch {
                injected: false,
                reason: "global-exclude".to_string(),
                preset_id: String::new(),
                preset_name: String::new(),
                keyword: String::new(),
                matched_id: String::new(),
                detail: "A global exclude rule matches this id, so no preset is ever injected."
                    .to_string(),
            });
        }
        for id in ids {
            if id.is_empty() {
                continue;
            }
            if let Some(cfg) = rs.exact.get(id) {
                if !cfg.enabled {
                    continue;
                }
                let mut preset_id = cfg.preset_id.clone();
                if preset_id.is_empty() {
                    preset_id = JAILBREAK_DOC_KEY.to_string();
                }
                let doc = match rs.presets.get(&preset_id) {
                    Some(d) => d.clone(),
                    None => continue,
                };
                if rs.excluded(&preset_id, ids) {
                    return Ok(JailbreakMatch {
                        injected: false,
                        reason: "preset-exclude".to_string(),
                        preset_id,
                        preset_name: doc.name,
                        keyword: String::new(),
                        matched_id: id.clone(),
                        detail: "An exact binding matched, but that preset's own exclude list denies this id.".to_string(),
                    });
                }
                return Ok(JailbreakMatch {
                    injected: true,
                    reason: "exact-binding".to_string(),
                    preset_id,
                    preset_name: doc.name,
                    keyword: String::new(),
                    matched_id: id.clone(),
                    detail: "An exact binding on this id wins over every keyword rule.".to_string(),
                });
            }
        }
        let mut best: Option<usize> = None;
        let mut best_id = String::new();
        for id in ids {
            if id.is_empty() {
                continue;
            }
            for (i, rule) in rs.rules.iter().enumerate() {
                if !rule.matches(id) {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some(b) => rule.text.len() > rs.rules[b].text.len(),
                };
                if better {
                    best = Some(i);
                    best_id = id.clone();
                }
            }
            if best.is_some() {
                break;
            }
        }
        let Some(best) = best else {
            return Ok(JailbreakMatch {
                injected: false,
                reason: "no-match".to_string(),
                preset_id: String::new(),
                preset_name: String::new(),
                keyword: String::new(),
                matched_id: String::new(),
                detail: "No preset keyword or exact binding covers this id.".to_string(),
            });
        };
        let preset_id = rs.rules[best].preset_id.clone();
        if rs.excluded(&preset_id, ids) {
            return Ok(JailbreakMatch {
                injected: false,
                reason: "preset-exclude".to_string(),
                preset_id,
                preset_name: String::new(),
                keyword: rs.rules[best].text.clone(),
                matched_id: best_id,
                detail: "A keyword matched, but that preset's own exclude list denies this id."
                    .to_string(),
            });
        }
        let doc = rs.presets.get(&preset_id);
        let name = doc.map(|d| d.name.clone()).unwrap_or_default();
        Ok(JailbreakMatch {
            injected: true,
            reason: "keyword".to_string(),
            preset_id,
            preset_name: name,
            keyword: rs.rules[best].text.clone(),
            matched_id: best_id,
            detail: "A keyword rule matched this id.".to_string(),
        })
    }
}

/// JailbreakMatch explains which rule decided one model id.
#[derive(Debug, Clone)]
pub struct JailbreakMatch {
    pub injected: bool,
    pub reason: String,
    pub preset_id: String,
    pub preset_name: String,
    pub keyword: String,
    pub matched_id: String,
    pub detail: String,
}

/// parse_jailbreak_preset_row decodes one kv row into a preset with a normalized
// id, or None when the row is not a preset. Both the "default" key and the
// "doc:default" key name the same preset.
pub fn parse_jailbreak_preset_row(k: &str, raw: &str) -> Option<JailbreakDoc> {
    let mut d: JailbreakDoc = match serde_json::from_str(raw) {
        Ok(d) => d,
        Err(_) => return None,
    };
    if k == JAILBREAK_DOC_KEY || k == format!("{}{}", JAILBREAK_DOC_PREFIX, JAILBREAK_DOC_KEY) {
        d.id = JAILBREAK_DOC_KEY.to_string();
        if d.name.is_empty() {
            d.name = "Default".to_string();
        }
        return Some(d);
    }
    if let Some(stripped) = k.strip_prefix(JAILBREAK_DOC_PREFIX) {
        d.id = stripped.to_string();
        if d.name.is_empty() {
            if !d.source.is_empty() {
                d.name = d.source.clone();
            } else {
                d.name = d.id.clone();
            }
        }
        return Some(d);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_test_repo() -> Repo {
        let db = crate::Database::open_memory().unwrap();
        crate::ensure_core_schema(&db).unwrap();
        Repo::new(std::sync::Arc::new(db))
    }

    #[test]
    fn test_parse_jailbreak_preset_row_default_key() {
        let raw = r#"{"prompt":"hello"}"#;
        let doc = parse_jailbreak_preset_row("default", raw).unwrap();
        assert_eq!(doc.id, "default");
        assert_eq!(doc.name, "Default");
        assert_eq!(doc.prompt, "hello");
    }

    #[test]
    fn test_parse_jailbreak_preset_row_doc_default_key() {
        let raw = r#"{"prompt":"hello"}"#;
        let doc = parse_jailbreak_preset_row("doc:default", raw).unwrap();
        assert_eq!(doc.id, "default");
        assert_eq!(doc.name, "Default");
    }

    #[test]
    fn test_parse_jailbreak_preset_row_named() {
        let raw = r#"{"prompt":"you are a coder","source":"coder.md"}"#;
        let doc = parse_jailbreak_preset_row("doc:coder", raw).unwrap();
        assert_eq!(doc.id, "coder");
        assert_eq!(doc.name, "coder.md");
        assert_eq!(doc.prompt, "you are a coder");
    }

    #[test]
    fn test_parse_jailbreak_preset_row_invalid_json() {
        let doc = parse_jailbreak_preset_row("doc:coder", "not json");
        assert!(doc.is_none());
    }

    #[test]
    fn test_parse_jailbreak_preset_row_non_preset_key() {
        let doc = parse_jailbreak_preset_row("model:some-model", "{}");
        assert!(doc.is_none());
    }

    #[test]
    fn test_jailbreak_doc_round_trip() {
        let repo = new_test_repo();

        let doc = repo.get_jailbreak_doc().unwrap();
        assert!(doc.is_none() || doc.as_ref().map(|d| d.prompt.is_empty()).unwrap_or(true));

        let in_doc = JailbreakDoc {
            prompt: "agents.md text".to_string(),
            gemini_safety: true,
            ..Default::default()
        };
        repo.save_jailbreak_doc(&in_doc).unwrap();

        let out = repo.get_jailbreak_doc().unwrap().unwrap();
        assert_eq!(out.prompt, "agents.md text");
        assert!(out.gemini_safety);
        assert_eq!(out.id, "default");
    }

    #[test]
    fn test_jailbreak_model_toggle_opt_in() {
        let repo = new_test_repo();
        const MODEL: &str = "tkh/mimo-v2.6-flash:free";

        // Default is off
        let on = repo.jailbreak_model_enabled(MODEL).unwrap();
        assert!(!on);

        // Enable
        repo.set_jailbreak_model(MODEL, true).unwrap();
        let on = repo.jailbreak_model_enabled(MODEL).unwrap();
        assert!(on);

        // Nearby model stays off
        let on = repo.jailbreak_model_enabled("tkh/mimo-v2.6-flash").unwrap();
        assert!(!on);

        // Disable
        repo.set_jailbreak_model(MODEL, false).unwrap();
        let on = repo.jailbreak_model_enabled(MODEL).unwrap();
        assert!(!on);

        // Another model enabled
        repo.set_jailbreak_model("gemini-flash", true).unwrap();
        let list = repo.list_jailbreak_models().unwrap();
        assert_eq!(list.len(), 1);
        assert!(list.contains_key("gemini-flash"));
    }

    #[test]
    fn test_jailbreak_presets_and_model_binding() {
        let repo = new_test_repo();

        let p1 = JailbreakDoc {
            id: "coder".to_string(),
            name: "Coding Agent".to_string(),
            prompt: "You are a senior coder.".to_string(),
            gemini_safety: true,
            source: "coder.md".to_string(),
            ..Default::default()
        };
        let p2 = JailbreakDoc {
            id: "writer".to_string(),
            name: "Creative Writer".to_string(),
            prompt: "You are a creative writer.".to_string(),
            gemini_safety: false,
            source: "writer.md".to_string(),
            ..Default::default()
        };
        repo.save_jailbreak_preset(&p1).unwrap();
        repo.save_jailbreak_preset(&p2).unwrap();

        let presets = repo.list_jailbreak_model_configs().unwrap();
        let _ = presets;

        let got = repo.get_jailbreak_preset("coder").unwrap().unwrap();
        assert_eq!(got.prompt, p1.prompt);
        assert!(got.gemini_safety);

        repo.set_jailbreak_model_preset("openai/gpt-4o", "coder", true)
            .unwrap();
        repo.set_jailbreak_model_preset("anthropic/claude-3-5-sonnet", "writer", true)
            .unwrap();
        repo.set_jailbreak_model_preset("google/gemini-1.5-pro", "off", false)
            .unwrap();

        let doc_a = repo
            .get_jailbreak_doc_for_model("openai/gpt-4o")
            .unwrap()
            .unwrap();
        assert_eq!(doc_a.prompt, p1.prompt);

        let doc_b = repo
            .get_jailbreak_doc_for_model("anthropic/claude-3-5-sonnet")
            .unwrap()
            .unwrap();
        assert_eq!(doc_b.prompt, p2.prompt);

        let doc_c = repo
            .get_jailbreak_doc_for_model("google/gemini-1.5-pro")
            .unwrap();
        assert!(doc_c.is_none());

        // Delete writer preset - modelB should become nil
        repo.delete_jailbreak_preset("writer").unwrap();
        let doc_b_deleted = repo
            .get_jailbreak_doc_for_model("anthropic/claude-3-5-sonnet")
            .unwrap();
        assert!(doc_b_deleted.is_none());
    }

    #[test]
    fn test_jailbreak_model_off_stays_listed() {
        let repo = new_test_repo();

        repo.set_jailbreak_model_preset("providerx/deepseek-4-pro", "deepseek", true)
            .unwrap();
        repo.set_jailbreak_model_preset("providerx/deepseek-4-pro", "deepseek", false)
            .unwrap();

        let cfgs = repo.list_jailbreak_model_configs().unwrap();
        let cfg = cfgs.get("providerx/deepseek-4-pro").unwrap();
        assert!(!cfg.enabled);
        assert_eq!(cfg.preset_id, "deepseek");

        // Explicit delete drops the row
        repo.delete_jailbreak_model("providerx/deepseek-4-pro")
            .unwrap();
        let cfgs = repo.list_jailbreak_model_configs().unwrap();
        assert!(!cfgs.contains_key("providerx/deepseek-4-pro"));
    }

    #[test]
    fn test_jailbreak_excludes_round_trip() {
        let repo = new_test_repo();

        let excludes = repo.get_jailbreak_excludes().unwrap();
        assert!(excludes.is_empty());

        let want = vec![
            crate::jailbreak_keywords::JailbreakKeyword {
                text: "deepseek-4-pro".to_string(),
                mode: String::new(),
            },
            crate::jailbreak_keywords::JailbreakKeyword {
                text: "^internal".to_string(),
                mode: "regex".to_string(),
            },
        ];
        repo.save_jailbreak_excludes(&want).unwrap();

        let got = repo.get_jailbreak_excludes().unwrap();
        assert_eq!(got.len(), want.len());
        for (i, g) in got.iter().enumerate() {
            assert_eq!(g.text, want[i].text);
            assert_eq!(g.mode, want[i].mode);
        }
    }

    #[test]
    fn test_jailbreak_record_usage() {
        let repo = new_test_repo();

        repo.record_jailbreak_usage("coder").unwrap();
        repo.record_jailbreak_usage("coder").unwrap();
        repo.record_jailbreak_usage("writer").unwrap();

        let usage = repo.jailbreak_usage().unwrap();
        assert_eq!(usage.get("coder"), Some(&2));
        assert_eq!(usage.get("writer"), Some(&1));
        assert!(!usage.contains_key("unused"));
    }

    #[test]
    fn test_jailbreak_reorder_presets() {
        let repo = new_test_repo();

        repo.save_jailbreak_preset(&JailbreakDoc {
            id: "a".to_string(),
            name: "A".to_string(),
            prompt: "A".to_string(),
            ..Default::default()
        })
        .unwrap();
        repo.save_jailbreak_preset(&JailbreakDoc {
            id: "b".to_string(),
            name: "B".to_string(),
            prompt: "B".to_string(),
            ..Default::default()
        })
        .unwrap();
        repo.save_jailbreak_preset(&JailbreakDoc {
            id: "c".to_string(),
            name: "C".to_string(),
            prompt: "C".to_string(),
            ..Default::default()
        })
        .unwrap();

        repo.reorder_jailbreak_presets(&["c".to_string(), "a".to_string(), "b".to_string()])
            .unwrap();

        let doc_a = repo.get_jailbreak_preset("a").unwrap().unwrap();
        assert_eq!(doc_a.order, 2);
        let doc_b = repo.get_jailbreak_preset("b").unwrap().unwrap();
        assert_eq!(doc_b.order, 3);
        let doc_c = repo.get_jailbreak_preset("c").unwrap().unwrap();
        assert_eq!(doc_c.order, 1);
    }

    #[test]
    fn test_jailbreak_delete_model_empty_id() {
        let repo = new_test_repo();
        let err = repo.delete_jailbreak_model("").unwrap_err();
        assert!(err.to_string().contains("empty model id"));
    }

    #[test]
    fn test_resolve_jailbreak_doc_keyword_covers_variants() {
        let repo = new_test_repo();
        repo.save_jailbreak_preset(&JailbreakDoc {
            id: "ds".to_string(),
            name: "Deepseek".to_string(),
            prompt: "DS RULE".to_string(),
            keywords: vec![crate::jailbreak_keywords::JailbreakKeyword {
                text: "deepseek".to_string(),
                mode: String::new(),
            }],
            ..Default::default()
        })
        .unwrap();

        for id in [
            "providera/deepseek",
            "providerx/deepseek-4-pro",
            "deepseek-v4",
            "deepseek",
        ] {
            let doc = repo
                .resolve_jailbreak_doc(&[id.to_string()])
                .unwrap()
                .unwrap();
            assert_eq!(doc.prompt, "DS RULE", "id={id}");
        }
        for id in ["deepseekia", "notdeepseek", "openai/gpt-4o"] {
            let doc = repo.resolve_jailbreak_doc(&[id.to_string()]).unwrap();
            assert!(doc.is_none(), "id={id} should not match");
        }
    }

    #[test]
    fn test_resolve_jailbreak_doc_exact_binding_beats_keyword() {
        let repo = new_test_repo();
        repo.save_jailbreak_preset(&JailbreakDoc {
            id: "kw".to_string(),
            name: "KW".to_string(),
            prompt: "KEYWORD RULE".to_string(),
            keywords: vec![crate::jailbreak_keywords::JailbreakKeyword {
                text: "deepseek".to_string(),
                mode: String::new(),
            }],
            ..Default::default()
        })
        .unwrap();
        repo.save_jailbreak_preset(&JailbreakDoc {
            id: "exact".to_string(),
            name: "EXACT".to_string(),
            prompt: "EXACT RULE".to_string(),
            ..Default::default()
        })
        .unwrap();
        repo.set_jailbreak_model_preset("providerx/deepseek-4-pro", "exact", true)
            .unwrap();

        let doc = repo
            .resolve_jailbreak_doc(&["providerx/deepseek-4-pro".to_string()])
            .unwrap()
            .unwrap();
        assert_eq!(doc.prompt, "EXACT RULE");

        // Sibling id without binding still takes keyword
        let doc = repo
            .resolve_jailbreak_doc(&["providera/deepseek".to_string()])
            .unwrap()
            .unwrap();
        assert_eq!(doc.prompt, "KEYWORD RULE");
    }

    #[test]
    fn test_resolve_jailbreak_doc_global_exclude_beats_everything() {
        let repo = new_test_repo();
        repo.save_jailbreak_preset(&JailbreakDoc {
            id: "ds".to_string(),
            name: "DS".to_string(),
            prompt: "DS RULE".to_string(),
            keywords: vec![crate::jailbreak_keywords::JailbreakKeyword {
                text: "deepseek".to_string(),
                mode: String::new(),
            }],
            ..Default::default()
        })
        .unwrap();
        repo.save_jailbreak_excludes(&[crate::jailbreak_keywords::JailbreakKeyword {
            text: "deepseek-4-pro".to_string(),
            mode: String::new(),
        }])
        .unwrap();

        let doc = repo
            .resolve_jailbreak_doc(&["providerx/deepseek-4-pro".to_string()])
            .unwrap();
        assert!(doc.is_none());

        let doc = repo
            .resolve_jailbreak_doc(&["providera/deepseek".to_string()])
            .unwrap()
            .unwrap();
        assert_eq!(doc.prompt, "DS RULE");
    }
}
