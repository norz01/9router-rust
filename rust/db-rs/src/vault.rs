//! The Rust port of `internal/db/vault.go`.
//! Credential sealing (F-5) for provider connections.
//!
//! A connection's secrets live in two places at once: `data` holds the JSON
//! config the model resolver and dashboard read, and three sealed column pairs
//! hold the credentials under envelope encryption.

use crate::{GraphValue, JsonValue, Repo};
pub use vault_rs::Vault;

/// The three sealed slots on providerConnections.
pub const SLOT_SECRET: &str = "secret";
pub const SLOT_TOKEN: &str = "token";
pub const SLOT_REFRESH: &str = "refresh";

/// Secret fields stored inside the `providerSpecificData` JSON object.
pub const PROVIDER_SPECIFIC_SECRET_FIELDS: &[&str] = &[
    "consoleApiKey",
    "alibabaConsoleCookie",
    "alibabaConsoleSecToken",
    "xiaomiMimoConsoleCookie",
    "qwenCloudCookie",
    "qwenCloudSecToken",
    "volcConsoleCookie",
    "volcCsrfToken",
    "ollamaUsageCookie",
    "ollamaCloudUsageCookie",
    "ollamaCloudCookie",
    "usageCookie",
    "accessToken",
    "refreshToken",
    "idToken",
    "apiKey",
    "secretAccessKey",
    "awsSecretAccessKey",
    "sessionToken",
    "awsSessionToken",
    "openCodeGoAuthCookie",
    "opencodeGoAuthCookie",
    "authCookie",
    "deepSeekCookie",
];

/// Maps each sealed slot to the whitelisted data fields it holds.
const SLOT_FIELDS: &[(&str, &[&str])] = &[
    (SLOT_SECRET, &["apiKey", "clientSecret"]),
    (SLOT_TOKEN, &["accessToken", "authToken"]),
    (SLOT_REFRESH, &["refreshToken"]),
];

/// Maps a slot to its (wrappedDEK, ciphertext) column pair.
const SLOT_COLUMNS: &[(&str, (&str, &str))] = &[
    (SLOT_SECRET, ("secretWrappedDEK", "secretCiphertext")),
    (SLOT_TOKEN, ("tokenWrappedDEK", "tokenCiphertext")),
    (SLOT_REFRESH, ("refreshWrappedDEK", "refreshCiphertext")),
];

/// SealedSlots is the slot order every fixed-width sealed read and write uses.
pub const SEALED_SLOTS: &[&str] = &[SLOT_SECRET, SLOT_TOKEN, SLOT_REFRESH];

/// sealedColumns is the fixed SELECT list every vault read needs, in slot order.
pub const SEALED_COLUMNS: &str = "secretWrappedDEK, secretCiphertext, tokenWrappedDEK, tokenCiphertext, refreshWrappedDEK, refreshCiphertext";

/// ConnectionSealCandidate is a row still carrying a plaintext credential with
/// no sealed slot written yet.
#[derive(Debug, Clone)]
pub struct ConnectionSealCandidate {
    pub id: String,
    pub data: String,
}

impl Repo {
    /// GetConnectionSealed reads one slot's sealed pair. ok is false when the
    /// row is missing or the slot was never sealed.
    pub fn get_connection_sealed(
        &self,
        id: &str,
        field: &str,
    ) -> crate::Result<(String, String, bool)> {
        let (col0, col1) = slot_columns(field).ok_or_else(|| {
            crate::Error::Db(format!(
                "get connection sealed {id}: unknown slot {field:?}"
            ))
        })?;
        let result = self.db().query_params(
            format!("SELECT {col0}, {col1} FROM providerConnections WHERE id = ? LIMIT 1").as_str(),
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok((String::new(), String::new(), false));
        }
        let row = &result.rows().next().unwrap();
        let wrapped_dek = match &row[0] {
            GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let ciphertext = match &row[1] {
            GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let has_sealed = !wrapped_dek.is_empty() || !ciphertext.is_empty();
        Ok((wrapped_dek.clone(), ciphertext, has_sealed))
    }

    /// SetConnectionSealed writes one slot's sealed pair with a single UPDATE.
    pub fn set_connection_sealed(
        &self,
        id: &str,
        field: &str,
        wrapped_dek: &str,
        ciphertext: &str,
    ) -> crate::Result<()> {
        let (col0, col1) = slot_columns(field).ok_or_else(|| {
            crate::Error::Db(format!(
                "set connection sealed {id}: unknown slot {field:?}"
            ))
        })?;
        let now = crate::repos::now_utc();
        self.db().execute_params(
            format!(
                "UPDATE providerConnections SET {col0} = ?, {col1} = ?, updated_at = ? WHERE id = ?"
            )
            .as_str(),
            &[
                JsonValue::String(wrapped_dek.to_string()),
                JsonValue::String(ciphertext.to_string()),
                JsonValue::String(now),
                JsonValue::String(id.to_string()),
            ],
        )?;
        if self.db().changes() == 0 {
            return Err(crate::Error::Db(format!(
                "set connection sealed {id}/{field}: no such connection"
            )));
        }
        Ok(())
    }

    /// ListConnectionsNeedingSeal returns connections holding a whitelisted
    /// secret in `data` that are not yet fully sealed.
    pub fn list_connections_needing_seal(&self) -> crate::Result<Vec<ConnectionSealCandidate>> {
        let result = self
            .db()
            .query("SELECT id, data FROM providerConnections")?;
        let mut out = Vec::new();
        for row in result.rows() {
            let id = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let data = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            if !conn_secret_fields(&data).is_empty() {
                out.push(ConnectionSealCandidate { id, data });
            }
        }
        Ok(out)
    }

    /// VaultCounts reports how many connections are sealed and how many still
    /// hold a plaintext credential.
    pub fn vault_counts(&self) -> crate::Result<(i32, i32)> {
        let result = self.db().query(
            "SELECT data, secretCiphertext, tokenCiphertext, refreshCiphertext FROM providerConnections",
        )?;
        let mut sealed: i32 = 0;
        let mut plaintext: i32 = 0;
        for row in result.rows() {
            let data = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let secret_ct = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let token_ct = match &row[2] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let refresh_ct = match &row[3] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let has_ciphertext =
                !secret_ct.is_empty() || !token_ct.is_empty() || !refresh_ct.is_empty();
            let has_plaintext = !conn_secret_fields(&data).is_empty();
            if has_ciphertext && !has_plaintext {
                sealed += 1;
            } else {
                plaintext += 1;
            }
        }
        Ok((sealed, plaintext))
    }

    /// sealConnectionData moves whitelisted credentials out of a data payload
    /// and into the sealed columns, returning the redacted payload to store.
    pub fn seal_connection_data(&self, id: &str, data: &str) -> crate::Result<String> {
        if !self.sealing_enabled() || data.is_empty() {
            return Ok(data.to_string());
        }
        let mut fields = match decode_object(data) {
            Some(f) => f,
            None => return Ok(data.to_string()),
        };
        let mut sealed_any = false;

        for slot in SEALED_SLOTS.iter() {
            let (payload, taken) = take_slot_fields(&fields, slot);
            if !taken {
                continue;
            }
            let mut payload = payload.unwrap();
            if *slot == SLOT_SECRET
                && let Some(psd) = fields
                    .get("providerSpecificData")
                    .and_then(|v| v.as_object())
            {
                for name in PROVIDER_SPECIFIC_SECRET_FIELDS.iter() {
                    if let Some(s) = psd.get(*name).and_then(|v| v.as_str())
                        && !s.is_empty()
                    {
                        payload.insert(
                            format!("nested.providerSpecificData.{name}"),
                            serde_json::Value::String(s.to_string()),
                        );
                    }
                }
            }
            let encoded = serde_json::to_string(&payload).map_err(|e| {
                crate::Error::Db(format!("seal connection {id}/{slot}: marshal: {e}"))
            })?;
            let vault = self.vault.read().unwrap();
            let vault = vault.as_ref().unwrap();
            let (wrapped, ciphertext) = vault
                .seal(&encoded)
                .map_err(|e| crate::Error::Db(format!("seal connection {id}/{slot}: {e}")))?;
            self.set_connection_sealed(id, slot, &wrapped, &ciphertext)?;
            for name in payload.keys() {
                if !name.starts_with("nested.providerSpecificData.") {
                    fields.remove(name);
                }
            }
            sealed_any = true;
        }

        // If there are unsealed nested providerSpecificData secret fields, merge them into SlotSecret
        if let Some(psd) = fields
            .get("providerSpecificData")
            .and_then(|v| v.as_object())
        {
            let mut nested_payload = serde_json::Map::new();
            for name in PROVIDER_SPECIFIC_SECRET_FIELDS.iter() {
                if let Some(s) = psd.get(*name).and_then(|v| v.as_str())
                    && !s.is_empty()
                {
                    nested_payload.insert(
                        format!("nested.providerSpecificData.{name}"),
                        serde_json::Value::String(s.to_string()),
                    );
                }
            }
            if !nested_payload.is_empty() {
                let (secret_wrapped, secret_ct, _) = self.get_connection_sealed(id, SLOT_SECRET)?;
                let vault = self.vault.read().unwrap();
                let vault = vault.as_ref().unwrap();
                if !secret_wrapped.is_empty() && !secret_ct.is_empty() {
                    if let Ok(plain) = vault.open(&secret_wrapped, &secret_ct)
                        && let Ok(mut existing) = serde_json::from_str::<
                            serde_json::Map<String, serde_json::Value>,
                        >(&plain)
                    {
                        for (k, v) in nested_payload.iter() {
                            existing.insert(k.clone(), v.clone());
                        }
                        let encoded = serde_json::to_string(&existing).map_err(|e| {
                            crate::Error::Db(format!("seal connection {id}/nested: marshal: {e}"))
                        })?;
                        let (wrapped, ciphertext) = vault.seal(&encoded).map_err(|e| {
                            crate::Error::Db(format!("seal connection {id}/nested: {e}"))
                        })?;
                        self.set_connection_sealed(id, SLOT_SECRET, &wrapped, &ciphertext)?;
                        sealed_any = true;
                    }
                } else {
                    let encoded = serde_json::to_string(&nested_payload).map_err(|e| {
                        crate::Error::Db(format!("seal connection {id}/nested: marshal: {e}"))
                    })?;
                    let (wrapped, ciphertext) = vault.seal(&encoded).map_err(|e| {
                        crate::Error::Db(format!("seal connection {id}/nested: {e}"))
                    })?;
                    self.set_connection_sealed(id, SLOT_SECRET, &wrapped, &ciphertext)?;
                    sealed_any = true;
                }
            }
        }

        if !sealed_any {
            return Ok(data.to_string());
        }
        let redacted = serde_json::to_string(&fields).map_err(|e| {
            crate::Error::Db(format!("seal connection {id}: marshal redacted: {e}"))
        })?;
        Ok(redacted)
    }

    /// openConnectionData re-injects the sealed credentials into a data payload.
    pub fn open_connection_data(&self, _id: &str, data: &str, sealed: &[String; 6]) -> String {
        if self.vault.read().unwrap().is_none() {
            return data.to_string();
        }
        let mut fields = match decode_object(data) {
            Some(f) => f,
            None => return data.to_string(),
        };
        let mut opened = false;
        let vault = self.vault.read().unwrap();
        let vault = vault.as_ref().unwrap();
        for (i, _slot) in SEALED_SLOTS.iter().enumerate() {
            let wrapped = sealed[i * 2].clone();
            let ciphertext = sealed[i * 2 + 1].clone();
            if wrapped.is_empty() || ciphertext.is_empty() {
                continue;
            }
            let plain = match vault.open(&wrapped, &ciphertext) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let decoded = match decode_object(&plain) {
                Some(d) => d,
                None => continue,
            };
            for (k, val) in decoded.iter() {
                if k.starts_with("nested.providerSpecificData.") {
                    let field_name = k.strip_prefix("nested.providerSpecificData.").unwrap_or(k);
                    let psd = fields
                        .entry("providerSpecificData".to_string())
                        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                    if let serde_json::Value::Object(psd_map) = psd {
                        psd_map.insert(field_name.to_string(), val.clone());
                    }
                } else {
                    fields.insert(k.clone(), val.clone());
                }
            }
            opened = true;
        }
        if !opened {
            return data.to_string();
        }
        serde_json::to_string(&fields).unwrap_or_else(|_| data.to_string())
    }

    /// hydrate re-injects sealed credentials into a connection's data payload.
    pub fn hydrate(&self, id: &str, data: &str) -> String {
        if !self.sealing_enabled() {
            return data.to_string();
        }
        let sealed = self.sealed_pair_for(id);
        self.open_connection_data(id, data, &sealed)
    }

    /// sealedPairFor reads all three sealed column pairs for one row.
    pub fn sealed_pair_for(&self, id: &str) -> [String; 6] {
        let result = self.db().query_params(
            format!("SELECT {SEALED_COLUMNS} FROM providerConnections WHERE id = ? LIMIT 1")
                .as_str(),
            &[JsonValue::String(id.to_string())],
        );
        let Ok(result) = result else {
            return [
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ];
        };
        if result.row_count() == 0 {
            return [
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ];
        }
        let row = &result.rows().next().unwrap();
        [
            match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            match &row[2] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            match &row[3] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            match &row[4] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            match &row[5] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
        ]
    }

    /// sealOnWrite moves any plaintext credential in data into the sealed columns
    /// and returns the payload to store. A vault-less install gets data back
    /// unchanged and issues no statement at all.
    pub fn seal_on_write(&self, id: &str, data: &str) -> crate::Result<String> {
        self.seal_connection_data(id, data)
    }
}

/// slot_columns maps a field name to its column pair.
fn slot_columns(field: &str) -> Option<(&str, &str)> {
    SLOT_COLUMNS
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, cols)| *cols)
}

/// conn_secret_fields returns the whitelisted credential names present in a
/// data payload with a non-empty string value.
fn conn_secret_fields(data: &str) -> Vec<String> {
    let fields = match decode_object(data) {
        Some(f) => f,
        None => return Vec::new(),
    };
    let mut found = Vec::new();
    for (_slot, field_names) in SLOT_FIELDS.iter() {
        for name in field_names.iter() {
            if let Some(s) = fields.get(*name).and_then(|v| v.as_str())
                && !s.is_empty()
            {
                found.push(name.to_string());
            }
        }
    }
    if let Some(psd) = fields
        .get("providerSpecificData")
        .and_then(|v| v.as_object())
    {
        for name in PROVIDER_SPECIFIC_SECRET_FIELDS.iter() {
            if let Some(s) = psd.get(*name).and_then(|v| v.as_str())
                && !s.is_empty()
            {
                found.push(format!("providerSpecificData.{name}"));
            }
        }
    }
    found
}

/// take_slot_fields reports the non-empty string credentials for one slot.
fn take_slot_fields(
    fields: &serde_json::Map<String, serde_json::Value>,
    slot: &str,
) -> (Option<serde_json::Map<String, serde_json::Value>>, bool) {
    let slot_fields = SLOT_FIELDS
        .iter()
        .find(|(name, _)| *name == slot)
        .map(|(_, fields)| *fields)
        .unwrap_or(&[]);
    let mut payload: Option<serde_json::Map<String, serde_json::Value>> = None;
    for name in slot_fields {
        if let Some(value) = fields.get(*name)
            && let Some(s) = value.as_str()
            && !s.is_empty()
        {
            if payload.is_none() {
                payload = Some(serde_json::Map::new());
            }
            payload
                .as_mut()
                .unwrap()
                .insert(name.to_string(), value.clone());
        }
    }
    let taken = payload.is_some();
    (payload, taken)
}

/// decode_object parses a JSON object payload.
fn decode_object(raw: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    if raw.is_empty() {
        return None;
    }
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(raw).ok()
}
