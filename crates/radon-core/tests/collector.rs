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
    while c.rx.try_recv().is_ok() {}
    for _ in 0..5 {
        c.send(Cmd::RefreshNow);
        std::thread::sleep(Duration::from_millis(150));
    }
    assert!(c.rx.try_recv().is_err(), "snapshots were queued while minimized");
    c.flags.minimized.store(false, Ordering::Relaxed);
    c.send(Cmd::RefreshNow);
    assert!(
        c.rx.recv_timeout(Duration::from_secs(3)).is_ok(),
        "no snapshot after restore"
    );
}
