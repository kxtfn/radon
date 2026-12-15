//! Действия над настоящим процессом, который тест запускает сам.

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

    let p = find(pid).expect("процесс виден в снимке");
    assert_eq!(p.ppid, std::process::id(), "родитель — тестовый процесс");
    assert!(!p.suspended);

    actions::suspend(pid, false).expect("приостановить");
    assert!(
        find(pid).unwrap().suspended,
        "после NtSuspendProcess все потоки приостановлены"
    );

    actions::suspend(pid, true).expect("возобновить");
    assert!(!find(pid).unwrap().suspended);

    actions::set_priority(pid, 0x4000).expect("приоритет ниже среднего");
    assert_eq!(find(pid).unwrap().base_priority, 6);

    actions::kill(pid).expect("завершить");
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(1), "TerminateProcess с кодом 1");
    assert!(find(pid).is_none());
}

#[test]
fn critical_names() {
    assert!(actions::is_critical("CSRSS.EXE"));
    assert!(actions::is_critical("System"));
    assert!(!actions::is_critical("chrome.exe"));
}
