//! Parity tests mirroring Go audit_test.go and otlp_test.go.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

use crate::Event;
use crate::chain::{derive_key, verify};
use crate::event::{
    ActorDashboard, OutcomeDenied, OutcomeFailure, OutcomeSuccess, SeverityInfo, SeverityWarn,
    action_for_route, outcome_for_status, severity_for,
};
use crate::recorder::{Config, Recorder};
use crate::recorder_new;
use crate::retention::Sweeper;
use crate::test_utils::{FakeStore, write_some};

#[test]
fn test_action_for_route() {
    let cases = vec![
        ("POST", "/api/keys", "keys.create", "keys"),
        ("PUT", "/api/keys/{id}", "keys.update", "keys"),
        ("PATCH", "/api/keys/{id}", "keys.update", "keys"),
        ("DELETE", "/api/keys/{id}", "keys.delete", "keys"),
        (
            "POST",
            "/api/settings/endpoint",
            "settings.endpoint",
            "settings",
        ),
        (
            "GET",
            "/api/settings/backup",
            "settings.backup.read",
            "settings",
        ),
        (
            "POST",
            "/api/proxy-pools/{id}/test",
            "proxy-pools.test",
            "proxy-pools",
        ),
    ];
    for (method, pattern, action, res) in cases {
        let (a, r) = action_for_route(method, pattern);
        assert_eq!(
            (a, r),
            (action.to_string(), res.to_string()),
            "ActionForRoute({} {})",
            method,
            pattern
        );
    }
}

#[test]
fn test_parse_traceparent() {
    let trace = "0af7651916cd43dd8448eb211c80319c";
    let span = "b7ad6b7169203331";
    let valid = format!("00-{}-{}-01", trace, span);
    let (got, got_s) = crate::event::parse_traceparent(&valid);
    assert_eq!(got, trace);
    assert_eq!(got_s, span);

    let (got, got_s) =
        crate::event::parse_traceparent(&format!("00-{}-{}-01", "0".repeat(32), span));
    assert_eq!(got, "");
    assert_eq!(got_s, "");

    let (got, got_s) = crate::event::parse_traceparent("garbage");
    assert_eq!(got, "");
    assert_eq!(got_s, "");

    let (got, got_s) = crate::event::parse_traceparent("");
    assert_eq!(got, "");
    assert_eq!(got_s, "");
}

#[test]
fn test_outcome_for_status() {
    let cases = vec![
        (200, OutcomeSuccess),
        (201, OutcomeSuccess),
        (204, OutcomeSuccess),
        (400, OutcomeFailure),
        (401, OutcomeDenied),
        (403, OutcomeDenied),
        (429, OutcomeDenied),
        (500, OutcomeFailure),
        (0, OutcomeFailure),
    ];
    for (status, want) in cases {
        let got = outcome_for_status(status);
        assert_eq!(got, want, "OutcomeForStatus({})", status);
    }
}

#[test]
fn test_severity_for() {
    assert_eq!(severity_for(OutcomeSuccess), SeverityInfo);
    assert_eq!(severity_for(OutcomeFailure), SeverityWarn);
}

#[test]
fn test_recorder_chain_verifies_clean() {
    let store = Arc::new(FakeStore::new());
    let key = derive_key(b"0123456789abcdef0123456789abcdef");
    let r = recorder_new(
        Some(store.clone()),
        None,
        Config {
            key: key.clone(),
            flush_size: 1,
            ..Default::default()
        },
    );
    write_some(&r, &store, 5);
    let rep = verify(store.as_ref(), &key).unwrap();
    assert!(rep.ok, "clean chain did not verify: {:?}", rep.breaks);
    assert_eq!(rep.entries, 5, "entries = {}", rep.entries);
    assert_eq!(rep.chains, 1, "chains = {}", rep.chains);
}

#[test]
fn test_recorder_chain_detects_tampering() {
    let store = Arc::new(FakeStore::new());
    let key = derive_key(b"0123456789abcdef0123456789abcdef");
    let r = recorder_new(
        Some(store.clone()),
        None,
        Config {
            key: key.clone(),
            flush_size: 1,
            ..Default::default()
        },
    );
    write_some(&r, &store, 5);
    let mut rows = store.snapshot();
    let mut mid = rows[2].clone();
    mid.action = "keys.delete".to_string();
    rows[2] = mid;
    // Replace rows in store
    {
        let mut rows_mut = store.mu.lock().unwrap();
        *rows_mut = rows;
    }
    let rep = verify(store.as_ref(), &key).unwrap();
    assert!(
        !rep.ok,
        "tampered chain verified clean; tamper was not detected"
    );
    let found = rep
        .breaks
        .iter()
        .any(|b| b.reason.contains("hash mismatch"));
    assert!(found, "no hash-mismatch break reported: {:?}", rep.breaks);
}

#[test]
fn test_recorder_chain_detects_sequence_gap() {
    let store = Arc::new(FakeStore::new());
    let key = derive_key(b"0123456789abcdef0123456789abcdef");
    let r = recorder_new(
        Some(store.clone()),
        None,
        Config {
            key: key.clone(),
            flush_size: 1,
            ..Default::default()
        },
    );
    write_some(&r, &store, 5);
    let mut rows = store.snapshot();
    rows.remove(3); // Delete middle row
    {
        let mut rows_mut = store.mu.lock().unwrap();
        *rows_mut = rows;
    }
    let rep = verify(store.as_ref(), &key).unwrap();
    assert!(
        !rep.ok,
        "gap chain verified clean; the missing row was not detected"
    );
    let found = rep.breaks.iter().any(|b| b.reason.contains("sequence gap"));
    assert!(found, "no sequence-gap break reported: {:?}", rep.breaks);
}

#[test]
fn test_record_never_blocks_when_queue_full() {
    let store = Arc::new(FakeStore::new());
    let key = derive_key(b"0123456789abcdef0123456789abcdef");
    let r = recorder_new(
        Some(store.clone()),
        None,
        Config {
            key: key.clone(),
            buffer_size: 2,
            flush_size: 1000,
            ..Default::default()
        },
    );
    // Do not flush: the writer only flushes at FlushSize, which is never
    // reached. Fill past the buffer; Record must drop, not block.
    let start = SystemTime::now();
    for _ in 0..50 {
        r.record(&Event {
            action: "keys.create".to_string(),
            actor_type: ActorDashboard.to_string(),
            ..Default::default()
        });
    }
    let elapsed = start.elapsed().unwrap_or(Duration::ZERO);
    assert!(
        elapsed < Duration::from_secs(1),
        "Record blocked for {:?} when the queue was full; it must drop",
        elapsed
    );
    assert!(
        r.stats().dropped > 0,
        "expected dropped events when the queue overflowed, got 0"
    );
}

#[test]
fn test_failed_batch_does_not_advance_chain() {
    let store = Arc::new(FakeStore::new());
    let key = derive_key(b"0123456789abcdef0123456789abcdef");
    let r = recorder_new(
        Some(store.clone()),
        None,
        Config {
            key: key.clone(),
            flush_size: 1,
            ..Default::default()
        },
    );
    // First batch commits.
    write_some(&r, &store, 1);
    assert_eq!(store.snapshot().len(), 1, "expected 1 committed row");

    // Now the store fails.
    store.fail.store(true, Ordering::Relaxed);
    r.record(&Event {
        action: "keys.create".to_string(),
        actor_type: ActorDashboard.to_string(),
        ..Default::default()
    });
    r.flush();
    assert_eq!(
        store.snapshot().len(),
        1,
        "failed batch must not write, got {} rows",
        store.snapshot().len()
    );
    assert!(
        r.stats().failed > 0,
        "expected the failed batch to be counted, got Failed=0"
    );

    // Recovery: the next batch continues the chain from the last committed
    // row, so a clean Verify passes across the gap.
    store.fail.store(false, Ordering::Relaxed);
    write_some(&r, &store, 1);
    let rep = verify(store.as_ref(), &key).unwrap();
    assert!(
        rep.ok,
        "chain broke across a failed batch: {:?}",
        rep.breaks
    );
}

#[test]
fn test_nil_recorder_is_safe() {
    let r = Recorder::default();
    r.record(&Event {
        action: "x".to_string(),
        ..Default::default()
    });
    r.flush();
    r.stop(Duration::from_secs(1));
    assert_eq!(
        r.chain_id(),
        "",
        "nil ChainID = {:?}, want empty",
        r.chain_id()
    );
    let stats = r.stats();
    assert!(!stats.enabled, "nil Stats = {:?}, want disabled", stats);
}

#[test]
fn test_retention_sweep_deletes_old_rows() {
    let store = Arc::new(FakeStore::new());
    let key = derive_key(b"0123456789abcdef0123456789abcdef");
    let r = recorder_new(
        Some(store.clone()),
        None,
        Config {
            key: key.clone(),
            flush_size: 1,
            ..Default::default()
        },
    );
    write_some(&r, &store, 2);
    // Age the rows past a 1-hour retention.
    let mut rows = store.snapshot();
    for e in &mut rows {
        e.created_at -= Duration::from_secs(2 * 3600);
    }
    {
        let mut rows_mut = store.mu.lock().unwrap();
        *rows_mut = rows;
    }
    let s = Sweeper::new(store.clone(), Duration::from_secs(3600)).unwrap();
    s.sweep();
    assert_eq!(
        store.snapshot().len(),
        0,
        "sweep left {} rows, want 0",
        store.snapshot().len()
    );
}
