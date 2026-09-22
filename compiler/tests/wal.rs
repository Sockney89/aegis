//! S2: C-WAL — crash-safe write-ahead log.
//!
//! - appends commit monotonically-numbered length-prefixed JSON records,
//! - a torn tail record is dropped/truncated on recovery,
//! - `ROLLBACK TO TX_ID_N` truncates the log and never reuses tx ids.

#[path = "../src/wal.rs"]
mod wal;

use std::path::PathBuf;

fn temp_root(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("wal_test_{}", tag));
    let _ = std::fs::remove_dir_all(&p);
    p
}

#[test]
fn append_and_replay_roundtrip() {
    let root = temp_root("roundtrip");
    let mut w = wal::Wal::open(&root).expect("open");
    assert_eq!(w.head(), 0, "fresh log head must be 0");
    assert!(w.path().starts_with(root.join(".aegis")));

    let t1 = w.append("upsert", "src/bank.ag").expect("append 1");
    let t2 = w.append("delete", "src/gone.ag").expect("append 2");
    assert_eq!(t1, 1);
    assert_eq!(t2, 2);
    assert_eq!(w.head(), 2);

    drop(w);

    // A new handle sees the same committed records (durability across reopen).
    let w = wal::Wal::open(&root).expect("reopen");
    assert_eq!(w.head(), 2);
    let records = w.replay().expect("replay");
    assert_eq!(
        records,
        vec![
            wal::WalRecord { tx: 1, op: "upsert".into(), payload: "src/bank.ag".into() },
            wal::WalRecord { tx: 2, op: "delete".into(), payload: "src/gone.ag".into() },
        ]
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn torn_tail_is_truncated_on_recovery() {
    use std::io::{Seek, SeekFrom, Write};

    let root = temp_root("torntail");
    {
        let mut w = wal::Wal::open(&root).expect("open");
        w.append("a", "1").expect("a");
        w.append("b", "2").expect("b");
    }

    // Simulate a crash mid-append: a trailing partial record.
    let path = root.join(".aegis").join("wal.log");
    let mut f = std::fs::OpenOptions::new().write(true).append(true).open(&path).expect("open wal");
    let json = "{\"tx\":3,\"op\":\"c\",\"payload\":\"3\"}";
    let len = json.len() as u32;
    let partial = format!("{}{}", char::from((len & 0xff) as u8), "{\"tx\":3,\"op\":\"");
    f.seek(SeekFrom::End(0)).expect("seek");
    f.write_all(partial.as_bytes()).expect("write torn tail");
    f.sync_all().expect("sync");
    drop(f);

    // Recovery must drop the torn tail and report the previous head.
    let w = wal::Wal::open(&root).expect("recover");
    assert_eq!(w.head(), 2, "torn tail must be discarded");
    let records = w.replay().expect("replay");
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].tx, 2);

    // And the file is actually truncated, not just logically ignored.
    let data = std::fs::read(&path).expect("read wal");
    let text = String::from_utf8_lossy(&data);
    assert!(
        !text.contains("{\"tx\":3"),
        "trailing partial record must be physically removed"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rollback_to_truncates_and_never_reuses_tx_ids() {
    let root = temp_root("rollback");
    let mut w = wal::Wal::open(&root).expect("open");
    for i in 1..=5 {
        w.append("ops", &format!("payload {}", i)).expect("append");
    }
    assert_eq!(w.head(), 5);

    let removed = w.rollback_to(3).expect("rollback to tx 3");
    assert_eq!(removed, 2, "tx 4 and tx 5 must be removed");

    let survived = w.replay().expect("replay");
    assert_eq!(survived.len(), 3);
    assert_eq!(survived[2].payload, "payload 3");
    assert_eq!(w.head(), 3);

    // Monotonicity: the next transaction continues after the rollback point.
    let t = w.append("ops", "post-rollback").expect("append after rollback");
    assert_eq!(t, 4, "tx ids must never be reused");
    assert_eq!(w.head(), 4);

    let records = w.replay().expect("replay");
    assert_eq!(records.len(), 4);
    assert_eq!(records[3].payload, "post-rollback");

    // A rollback to a missing tx must fail cleanly.
    assert!(w.rollback_to(99).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn payload_preserves_quotes_newlines_and_utf8() {
    let root = temp_root("escaping");
    let mut w = wal::Wal::open(&root).expect("open");
    let tricky = "line1\nline2 \"quoted\" \\ backslash \u{00e9}\u{ad9c}";
    w.append("upsert", tricky).expect("append");
    drop(w);

    let w = wal::Wal::open(&root).expect("reopen");
    let records = w.replay().expect("replay");
    assert_eq!(records[0].payload, tricky);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn append_then_open_only_assigns_monotonic_ids() {
    let root = temp_root("monotonic");
    let mut w = wal::Wal::open(&root).expect("open");
    let ids: Vec<u64> = (0..10).map(|i| w.append("x", &i.to_string()).unwrap()).collect();
    assert_eq!(ids, (1..=10).collect::<Vec<u64>>());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rewrite_atomically_replaces_log_and_keeps_tx_monotonic() {
    let root = temp_root("rewrite");
    let mut w = wal::Wal::open(&root).expect("open");
    let mut ids: Vec<u64> = Vec::new();
    for i in 1..=4 {
        ids.push(w.append("chunk", &format!("item {}", i)).expect("append"));
    }
    drop(w);

    // Compaction: replace the log with a subset, fresh tx ids after the old head.
    wal::Wal::rewrite(&root, &[("chunk", "item 1"), ("chunk", "item 3")]).expect("rewrite");

    let w = wal::Wal::open(&root).expect("reopen");
    let records = w.replay().expect("replay");
    assert_eq!(records.len(), 2, "only the rewritten records survive");
    assert_eq!(records[0].payload, "item 1");
    assert_eq!(records[1].payload, "item 3");
    assert!(
        records[0].tx > ids[3] && records[1].tx > records[0].tx,
        "rewrite assigns fresh monotonic tx ids after {}",
        ids[3]
    );

    // Transaction ids continue monotonic after the rewrite, never reused.
    let mut w = wal::Wal::open(&root).expect("reopen for append");
    let t = w.append("chunk", "post-rewrite").expect("append after rewrite");
    assert!(t > records[1].tx, "append after rewrite continues past the rewritten head");

    // Rewriting to the empty set also works (a rollback to nothing).
    drop(w);
    wal::Wal::rewrite(&root, &[]).expect("rewrite empty");
    let w = wal::Wal::open(&root).expect("reopen empty");
    assert_eq!(w.replay().expect("replay").len(), 0, "empty rewrite clears the log");
    let _ = std::fs::remove_dir_all(&root);
}