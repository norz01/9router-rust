//! Hash chain: derive key, entry hash, and chain verification.
//! Port of `internal/audit/chain.go`.

use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use crate::entry::Entry;

type HmacSha256 = Hmac<Sha256>;

/// DeriveKey derives the audit HMAC key from the credential master key, so the
/// chain cannot be recomputed by someone who can only write to the database.
/// The domain string marks this key as an audit-chain key, distinct from any
/// other derivation the master key might serve.
pub fn derive_key(master_key: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(master_key).expect("HMAC accepts any key length");
    mac.update(b"9router/audit-chain/v1");
    mac.finalize().into_bytes().to_vec()
}

/// entry_hash recomputes the HMAC/SHA-256 hash of an entry's fields.
pub fn entry_hash(key: &[u8], e: &Entry) -> String {
    let field = |state: &mut Vec<u8>, s: &str| {
        state.extend_from_slice(s.as_bytes());
        state.push(0x1f);
    };
    let mut state: Vec<u8> = Vec::new();
    field(&mut state, &e.id);
    field(&mut state, &e.tenant_id);
    field(&mut state, &e.actor);
    field(&mut state, &e.actor_type);
    field(&mut state, &e.action);
    field(&mut state, &e.target);
    field(&mut state, &e.resource_type);
    field(&mut state, &e.outcome);
    field(&mut state, &e.severity);
    field(&mut state, &e.client_ip);
    field(&mut state, &e.user_agent);
    field(&mut state, &e.http_method);
    field(&mut state, &e.http_route);
    field(&mut state, &e.status_code.to_string());
    field(&mut state, &e.request_id);
    field(&mut state, &e.trace_id);
    field(&mut state, &e.span_id);
    field(&mut state, &e.detail);
    field(&mut state, &e.chain_id);
    field(&mut state, &e.chain_seq.to_string());
    field(&mut state, &e.prev_hash);
    // Microseconds: the precision audit_log stores.
    field(
        &mut state,
        &e.created_at
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
            .to_string(),
    );

    if !key.is_empty() {
        let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
        mac.update(&state);
        hex::encode(mac.finalize().into_bytes())
    } else {
        let mut hasher = sha2::Sha256::new();
        hasher.update(&state);
        hex::encode(hasher.finalize())
    }
}

/// chain_reader abstracts reading audit rows from storage for chain verification.
pub trait ChainReader {
    fn chain_ids(&self) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>>;
    fn chain(
        &self,
        chain_id: &str,
        after_seq: i64,
        limit: i32,
    ) -> Result<Vec<Entry>, Box<dyn std::error::Error + Send + Sync>>;
}

/// Break describes one place where a chain does not verify.
#[derive(Clone, Debug)]
pub struct Break {
    pub chain_id: String,
    pub seq: i64,
    pub entry_id: String,
    pub reason: String,
}

/// VerifyReport summarizes a chain verification.
#[derive(Clone, Debug)]
pub struct VerifyReport {
    pub ok: bool,
    pub chains: i32,
    pub entries: i32,
    pub breaks: Vec<Break>,
    pub verified_at: SystemTime,
    /// Truncated is set when verification stopped at maxBreaks.
    pub truncated: bool,
}

const MAX_BREAKS: i32 = 100;

/// Verify walks every writer chain and recomputes each row's hash. The first
/// remaining row of a chain is trusted as its anchor, because the retention
/// sweep deletes the oldest rows; every later row must follow it without a
/// gap. Rows written before the chain existed (empty chain_id) are skipped.
pub fn verify(
    repo: &dyn ChainReader,
    key: &[u8],
) -> Result<VerifyReport, Box<dyn std::error::Error + Send + Sync>> {
    let mut rep = VerifyReport {
        ok: true,
        chains: 0,
        entries: 0,
        breaks: Vec::new(),
        verified_at: SystemTime::now(),
        truncated: false,
    };
    let ids = repo.chain_ids()?;
    rep.chains = ids.len() as i32;
    for id in &ids {
        let mut prev: Option<Entry> = None;
        let mut after: i64 = -1;
        loop {
            let rows = repo.chain(id, after, 1000)?;
            for e in rows.iter() {
                rep.entries += 1;
                if entry_hash(key, e) != e.hash {
                    rep.add_break(e, "hash mismatch: row was modified");
                } else if let Some(p) = prev.as_ref() {
                    if e.chain_seq != p.chain_seq + 1 {
                        rep.add_break(
                            e,
                            &format!(
                                "sequence gap: {} row(s) missing before this one",
                                e.chain_seq - p.chain_seq - 1
                            ),
                        );
                    } else if e.prev_hash != p.hash {
                        rep.add_break(e, "previous-hash mismatch: chain was re-linked");
                    }
                }
                if rep.breaks.len() >= MAX_BREAKS as usize {
                    rep.truncated = true;
                    rep.verified_at = SystemTime::now();
                    return Ok(rep);
                }
                prev = Some(e.clone());
            }
            if rows.len() < 1000 {
                break;
            }
            after = rows[rows.len() - 1].chain_seq;
        }
    }
    rep.verified_at = SystemTime::now();
    Ok(rep)
}

impl VerifyReport {
    fn add_break(&mut self, e: &Entry, reason: &str) {
        self.ok = false;
        self.breaks.push(Break {
            chain_id: e.chain_id.clone(),
            seq: e.chain_seq,
            entry_id: e.id.clone(),
            reason: reason.to_string(),
        });
    }
}
