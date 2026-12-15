//! Actions on a real process that the test starts itself.

use std::process::{Command, Stdio};
use std::time::Duration;

use radon_core::actions;
use radon_core::ntproc::ProcQuery;

fn find(pid: u32) -> Option<radon_core::ntproc::RawProc> {
    ProcQuery::default().query().unwrap().into_iter().find(|p| p.pid == pid)
}

#[test]
fn suspend_resume_kill_own_child() {
    let mut child = Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .expect("ping");
    let pid = child.id();
    std::thread::sleep(Duration::from_millis(300));

    let p = find(pid).expect("process is visible in the snapshot");
    assert_eq!(p.ppid, std::process::id(), "parent is the test process");
    assert!(!p.suspended);

    let key = (pid, p.create_time);
    assert!(actions::kill((pid, p.create_time + 1)).is_err());
    actions::suspend(key, false).expect("suspend");
    assert!(
        find(pid).unwrap().suspended,
        "after NtSuspendProcess all threads are suspended"
    );

    actions::suspend(key, true).expect("resume");
    assert!(!find(pid).unwrap().suspended);

    actions::set_priority(key, 0x4000).expect("below normal priority");
    assert_eq!(find(pid).unwrap().base_priority, 6);

    actions::kill(key).expect("terminate");
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(1), "TerminateProcess with exit code 1");
    assert!(find(pid).is_none());
}

#[test]
fn critical_names() {
    assert!(actions::is_critical("CSRSS.EXE"));
    assert!(actions::is_critical("System"));
    assert!(!actions::is_critical("chrome.exe"));
}
