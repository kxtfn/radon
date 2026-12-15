use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use radon_core::collector::{Cmd, Collector};

/// While the window is minimized nobody drains the channel: nothing may pile up there.
#[test]
fn minimized_sends_nothing() {
    let c = Collector::spawn(Duration::from_millis(100), Arc::new(|| {}));
    c.flags.minimized.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(300));
    c.take_latest();
    for _ in 0..5 {
        c.send(Cmd::Restore);
        std::thread::sleep(Duration::from_millis(150));
    }
    assert!(c.take_latest().is_none(), "snapshots were queued while minimized");
    c.flags.minimized.store(false, Ordering::Relaxed);
    c.send(Cmd::Restore);
    assert!(next(&c).seq > 0, "no snapshot after restore");
}

fn next(c: &Collector) -> Arc<radon_core::collector::Snapshot> {
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(s) = c.take_latest() {
            return s;
        }
        assert!(std::time::Instant::now() < deadline, "no snapshot");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn one_manual_snapshot_while_paused() {
    use std::process::{Command, Stdio};
    let c = Collector::spawn(Duration::from_millis(100), Arc::new(|| {}));
    let before = next(&c);
    c.send(Cmd::SetPaused(true));
    std::thread::sleep(Duration::from_millis(300));
    let before = c.take_latest().unwrap_or(before);
    let mut child = Command::new("ping")
        .args(["-n", "8", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    c.send(Cmd::Restore);
    std::thread::sleep(Duration::from_millis(310));
    assert!(c.take_latest().is_none());
    c.send(Cmd::RefreshNow);
    let after = next(&c);
    let _ = child.kill();
    let _ = child.wait();
    assert!(after.get(child.id()).is_some());
    assert_eq!(after.seq, before.seq + 1);
    assert_eq!(after.manual_seq, before.manual_seq + 1);
    assert_ne!(after.sampled_at, before.sampled_at);
    std::thread::sleep(Duration::from_millis(310));
    assert!(c.take_latest().is_none());
}

#[test]
fn ui_stall_keeps_only_latest() {
    let c = Collector::spawn(Duration::from_millis(100), Arc::new(|| {}));
    let before = next(&c);
    std::thread::sleep(Duration::from_secs(10));
    c.send(Cmd::SetPaused(true));
    let (reply, rx) = std::sync::mpsc::channel();
    c.send(Cmd::CheckTargets { apps: false, reply });
    rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    let last = c.take_latest().unwrap();
    assert!(last.seq > before.seq + 2);
    assert!(c.take_latest().is_none());
    c.send(Cmd::RefreshNow);
    assert_eq!(next(&c).seq, last.seq + 1);
}
