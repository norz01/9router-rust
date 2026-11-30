//! The Rust port of `internal/db/combos.go`.
//! Combo management methods on Repo.

use crate::Repo;
use models_rs::Combo;

use crate::Error;

/// Shared column list for every combos read.
pub(crate) const COMBO_COLUMNS: &str =
    "id, name, kind, models, custom_prompt, created_at, updated_at";

/// What a combo gets when neither a per-combo override nor the global setting
/// names one.
const DEFAULT_COMBO_STRATEGY: &str = "fallback";

impl Repo {
    /// GetComboByName retrieves a combo configuration by its name.
    pub fn get_combo_by_name(&self, name: &str) -> crate::Result<Option<Combo>> {
        let result = self.db().query_params(
            format!("SELECT {COMBO_COLUMNS} FROM combos WHERE name = ? LIMIT 1").as_str(),
            &[crate::JsonValue::String(name.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        let mut combo = scan_combo_row(row)?;
        let settings = self.get_settings()?;
        Self::resolve_combo_strategy(&mut combo, &settings);
        Ok(Some(combo))
    }

    /// GetComboById retrieves a combo configuration by its ID.
    pub fn get_combo_by_id(&self, id: &str) -> crate::Result<Option<Combo>> {
        let result = self.db().query_params(
            format!("SELECT {COMBO_COLUMNS} FROM combos WHERE id = ? LIMIT 1").as_str(),
            &[crate::JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        let mut combo = scan_combo_row(row)?;
        let settings = self.get_settings()?;
        Self::resolve_combo_strategy(&mut combo, &settings);
        Ok(Some(combo))
    }

    /// GetCombos retrieves all combos from the database.
    pub fn get_combos(&self) -> crate::Result<Vec<Combo>> {
        let result = self.db().query(
            format!("SELECT {COMBO_COLUMNS} FROM combos ORDER BY created_at ASC").as_str(),
        )?;
        let mut combos = Vec::new();
        for row in result.rows() {
            let combo = scan_combo_row(row)?;
            combos.push(combo);
        }

        // Strategy resolution runs after the rows are drained so the nested
        // settings read can never hold two pooled connections at once.
        let settings = self.get_settings()?;
        for combo in &mut combos {
            Self::resolve_combo_strategy(combo, &settings);
        }
        Ok(combos)
    }

    /// GetComboModels retrieves a combo by name and returns its parsed models with weights.
    pub fn get_combo_models(&self, name: &str) -> crate::Result<Vec<models_rs::ComboModel>> {
        let combo = self.get_combo_by_name(name)?;
        let combo = combo.ok_or_else(|| Error::Db(format!("combo {name} not found")))?;
        Ok(combo.parsed_models())
    }
}

/// scan_combo_row fills a Combo from a row shaped like COMBO_COLUMNS.
fn scan_combo_row(row: &[crate::GraphValue]) -> crate::Result<Combo> {
    let get_text = |i: usize| match &row[i] {
        crate::GraphValue::Text(s) => Some(s.to_string()),
        _ => None,
    };
    let get_option_text = |i: usize| match &row[i] {
        crate::GraphValue::Text(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };

    Ok(Combo {
        id: get_text(0).unwrap_or_default(),
        name: get_text(1).unwrap_or_default(),
        kind: get_option_text(2),
        models: get_text(3).unwrap_or_default(),
        strategy: DEFAULT_COMBO_STRATEGY.to_string(),
        created_at: get_text(4).unwrap_or_default(),
        updated_at: get_text(5).unwrap_or_default(),
        match_rules: None,
        custom_prompt: get_option_text(6),
        auto_members: None,
    })
}
