//! Retention sweeper: deletes audit rows older than the retention window.
//! Port of `internal/audit/retention.go`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};

/// retention_store abstracts deleting old audit rows.
pub trait RetentionStore: Send + Sync {
    fn delete_older_than(
        &self,
        cutoff: SystemTime,
    ) -> Result<i64, Box<dyn std::error::Error + Send + Sync>>;
}

/// Sweeper deletes audit rows older than the retention window once an hour.
/// Every replica may run one: the DELETE is idempotent. A nil *Sweeper's Start
/// and Stop are no-ops, which is what NewSweeper returns when retention is
/// unset (keep forever).
pub struct Sweeper {
    store: Arc<dyn RetentionStore>,
    retention: Duration,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Sweeper {
    /// NewSweeper returns None when retention <= 0 (keep forever) or store is nil.
    pub fn new(store: Arc<dyn RetentionStore>, retention: Duration) -> Option<Self> {
        if retention <= Duration::ZERO {
            return None;
        }
        Some(Sweeper {
            store,
            retention,
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
        })
    }

    pub fn start(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let store = Arc::clone(&self.store);
        let retention = self.retention;
        let stop = Arc::clone(&self.stop);
        self.handle = Some(thread::spawn(move || {
            loop {
                sweep_once(store.as_ref(), retention);
                let mut slept = Duration::ZERO;
                while slept < retention && !stop.load(Ordering::Relaxed) {
                    let step = (retention - slept).min(Duration::from_secs(1));
                    thread::sleep(step);
                    slept += step;
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
        }));
    }

    pub fn sweep(&self) {
        sweep_once(self.store.as_ref(), self.retention);
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn sweep_once(store: &(dyn RetentionStore + Send + Sync), retention: Duration) {
    let cutoff = SystemTime::now() - retention;
    if let Ok(n) = store.delete_older_than(cutoff) {
        if n > 0 {
            eprintln!("audit retention sweep: deleted {}", n);
        }
    }
}
