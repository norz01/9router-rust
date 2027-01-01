//! Recorder: queues audit events and writes them in batches with hash chain.
//! Port of `internal/audit/recorder.go`.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::Event;
use crate::entry::Entry;
use crate::event::to_entry;
use getrandom;
use hex;

/// entry_store abstracts writing audit rows to storage.
pub trait EntryStore: Send + Sync {
    fn batch_insert(
        &self,
        entries: &[Entry],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;
}

/// Exporter receives rows after they are committed to the database.
pub trait Exporter: Send + Sync {
    fn enqueue(&self, entries: &[Entry]);
    fn stop(&self, deadline: Duration);
}

/// ExporterStats reports exporter counters.
#[derive(Clone, Debug, Default)]
pub struct ExporterStats {
    pub endpoint: String,
    pub queued: i32,
    pub exported: i64,
    pub failed: i64,
    pub dropped: i64,
    pub last_error: String,
    pub last_ok: Option<std::time::SystemTime>,
}

/// Config tunes a Recorder.
#[derive(Clone, Debug)]
pub struct Config {
    /// BufferSize bounds queued events; a full queue drops new events.
    pub buffer_size: usize,
    /// FlushInterval bounds how long events wait before a database write.
    pub flush_interval: std::time::Duration,
    /// FlushSize bounds how many events wait before a database write.
    pub flush_size: usize,
    /// Key signs the hash chain (see DeriveKey). Empty uses plain SHA-256.
    pub key: Vec<u8>,
    /// InstanceID names this writer's hash chain. Empty generates a random id.
    pub instance_id: String,
    /// DefaultTenantID fills events recorded without a tenant.
    pub default_tenant_id: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            buffer_size: 4096,
            flush_interval: std::time::Duration::from_millis(500),
            flush_size: 200,
            key: Vec::new(),
            instance_id: String::new(),
            default_tenant_id: String::new(),
        }
    }
}

/// Recorder queues audit events and writes them in batches with hash chain.
/// Record never blocks, so auditing cannot slow down or fail an admin request;
/// the cost is that events are dropped (and counted) when the queue is full.
/// All methods are safe on a nil *Recorder, which records nothing.
pub struct Recorder {
    store: Option<Arc<dyn EntryStore>>,
    exporter: Option<Arc<dyn Exporter>>,
    key: Vec<u8>,
    chain_id: String,
    tenant_id: String,
    buf: Mutex<Vec<Entry>>,
    seq: AtomicI64,
    prev_hash: Mutex<String>,
    written: AtomicI64,
    failed: AtomicI64,
    dropped: AtomicI64,
}

/// Stats reports recorder counters.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub enabled: bool,
    pub chain_id: String,
    pub queued: i32,
    pub written: i64,
    pub failed: i64,
    pub dropped: i64,
}

/// New starts a recorder writing to s and, when exp is non-nil, exporting
/// committed rows through it.
pub fn new(
    store: Option<Arc<dyn EntryStore>>,
    exp: Option<Arc<dyn Exporter>>,
    cfg: Config,
) -> Recorder {
    let buffer_size = if cfg.buffer_size == 0 {
        4096
    } else {
        cfg.buffer_size
    };
    let instance_id = if cfg.instance_id.is_empty() {
        new_instance_id()
    } else {
        cfg.instance_id
    };

    Recorder {
        store,
        exporter: exp,
        key: cfg.key,
        chain_id: instance_id.clone(),
        tenant_id: cfg.default_tenant_id,
        buf: Mutex::new(Vec::with_capacity(buffer_size)),
        seq: AtomicI64::new(0),
        prev_hash: Mutex::new(String::new()),
        written: AtomicI64::new(0),
        failed: AtomicI64::new(0),
        dropped: AtomicI64::new(0),
    }
}

/// NewInstanceID returns a random writer id ("ins_" + 16 hex chars).
pub fn new_instance_id() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).ok();
    format!("ins_{}", hex::encode(b))
}

impl Recorder {
    /// Record queues an audit event. Never blocks; drops when the queue is full.
    pub fn record(&self, ev: &Event) {
        let e = to_entry(ev, &self.tenant_id);
        let mut buf = self.buf.lock().unwrap();
        if buf.len() >= buf.capacity() {
            self.dropped.fetch_add(1, Ordering::SeqCst);
            return;
        }
        buf.push(e);
    }

    /// Flush writes pending events to the store.
    pub fn flush(&self) {
        let mut buf = self.buf.lock().unwrap();
        if buf.is_empty() {
            return;
        }
        let batch: Vec<Entry> = buf.drain(..).collect();
        drop(buf);
        self.write_batch(&batch);
    }

    /// Stop stops the recorder. No-op in this synchronous implementation.
    pub fn stop(&self, _deadline: std::time::Duration) {
        // Synchronous implementation: nothing async to drain.
    }

    /// ChainID returns the hash chain ID.
    pub fn chain_id(&self) -> String {
        self.chain_id.clone()
    }

    /// Key returns the chain signing key.
    pub fn key(&self) -> Vec<u8> {
        self.key.clone()
    }

    /// Stats reports recorder counters.
    pub fn stats(&self) -> Stats {
        let buf = self.buf.lock().unwrap();
        Stats {
            enabled: self.store.is_some(),
            chain_id: self.chain_id.clone(),
            queued: buf.len() as i32,
            written: self.written.load(Ordering::SeqCst),
            failed: self.failed.load(Ordering::SeqCst),
            dropped: self.dropped.load(Ordering::SeqCst),
        }
    }

    fn write_batch(&self, batch: &[Entry]) {
        let mut seq = self.seq.load(Ordering::SeqCst);
        let mut prev = self.prev_hash.lock().unwrap().clone();

        let mut updated = Vec::with_capacity(batch.len());
        for e in batch {
            seq += 1;
            let mut e = e.clone();
            e.chain_id = self.chain_id.clone();
            e.chain_seq = seq;
            e.prev_hash = prev.clone();
            e.hash = crate::chain::entry_hash(&self.key, &e);
            prev = e.hash.clone();
            updated.push(e);
        }

        // Write to store
        if let Some(store) = &self.store {
            match store.batch_insert(&updated) {
                Ok(()) => {
                    self.seq.store(seq, Ordering::SeqCst);
                    *self.prev_hash.lock().unwrap() = prev;
                    self.written
                        .fetch_add(updated.len() as i64, Ordering::SeqCst);
                }
                Err(err) => {
                    self.failed
                        .fetch_add(updated.len() as i64, Ordering::SeqCst);
                    eprintln!(
                        "audit batch insert failed: err={} count={}",
                        err,
                        updated.len()
                    );
                    return;
                }
            }
        }

        if let Some(exp) = &self.exporter {
            exp.enqueue(&updated);
        }
    }
}

/// Default nil-safe Recorder: all methods are no-ops.
impl Default for Recorder {
    fn default() -> Self {
        Recorder {
            store: None,
            exporter: None,
            key: Vec::new(),
            chain_id: String::new(),
            tenant_id: String::new(),
            buf: Mutex::new(Vec::new()),
            seq: AtomicI64::new(0),
            prev_hash: Mutex::new(String::new()),
            written: AtomicI64::new(0),
            failed: AtomicI64::new(0),
            dropped: AtomicI64::new(0),
        }
    }
}
