//! Test utilities: fake store implementing EntryStore, RetentionStore, ChainReader.
//! Mirrors Go fakeStore in audit_test.go.

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use crate::chain::ChainReader;
use crate::entry::Entry;
use crate::recorder::{EntryStore, Recorder};
use crate::retention::RetentionStore;

#[derive(Default)]
pub struct FakeStore {
    pub mu: Mutex<Vec<Entry>>,
    pub fail: AtomicBool,
}

impl FakeStore {
    pub fn new() -> Self {
        FakeStore {
            mu: Mutex::new(Vec::new()),
            fail: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> Vec<Entry> {
        self.mu.lock().unwrap().clone()
    }
}

impl EntryStore for FakeStore {
    fn batch_insert(
        &self,
        entries: &[Entry],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut rows = self.mu.lock().unwrap();
        if self.fail.load(Ordering::Relaxed) {
            return Err(
                std::io::Error::new(std::io::ErrorKind::TimedOut, "deadline exceeded").into(),
            );
        }
        rows.extend_from_slice(entries);
        Ok(())
    }
}

impl RetentionStore for FakeStore {
    fn delete_older_than(
        &self,
        cutoff: SystemTime,
    ) -> Result<i64, Box<dyn std::error::Error + Send + Sync>> {
        let mut rows = self.mu.lock().unwrap();
        let mut n: i64 = 0;
        let mut kept = Vec::new();
        for e in rows.drain(..) {
            if e.created_at < cutoff {
                n += 1;
            } else {
                kept.push(e);
            }
        }
        *rows = kept;
        Ok(n)
    }
}

impl ChainReader for FakeStore {
    fn chain_ids(&self) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
        let rows = self.mu.lock().unwrap();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut out = Vec::new();
        for e in rows.iter() {
            if !e.chain_id.is_empty() && seen.insert(e.chain_id.clone()) {
                out.push(e.chain_id.clone());
            }
        }
        Ok(out)
    }

    fn chain(
        &self,
        chain_id: &str,
        after_seq: i64,
        limit: i32,
    ) -> Result<Vec<Entry>, Box<dyn std::error::Error + Send + Sync>> {
        let limit = if limit <= 0 { 1000 } else { limit as usize };
        let rows = self.mu.lock().unwrap();
        let mut out = Vec::new();
        for e in rows.iter() {
            if e.chain_id == chain_id && e.chain_seq > after_seq {
                out.push(e.clone());
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }
}

pub fn write_some(r: &Recorder, _store: &FakeStore, n: i32) {
    for _ in 0..n {
        r.record(&crate::Event {
            action: "keys.create".to_string(),
            actor_type: crate::ActorDashboard.to_string(),
            actor_id: "session:abc".to_string(),
            outcome: crate::OutcomeSuccess.to_string(),
            ..Default::default()
        });
    }
    r.flush();
}
