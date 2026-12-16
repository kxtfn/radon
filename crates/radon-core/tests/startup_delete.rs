//! Changes the real system, so it is ignored by default:
//! `cargo test -p radon-core --test startup_delete -- --ignored --test-threads 1`
//! Works only on test entries named "RadonTest…" that it creates and removes itself.

use radon_core::startup::{self, Kind};

fn find(id: &str) -> Option<startup::Entry> {
    startup::scan().entries.into_iter().find(|e| e.id.ends_with(id))
}

#[test]
#[ignore]
fn run_value_disable_enable_delete() {
    let id = "RadonTestRun";
    startup::add_run(false, id, "C:\\Windows\\System32\\notepad.exe", true).unwrap();
    let e = find(id).expect("test Run value is listed");
    assert!(matches!(e.kind, Kind::Run { machine: false, .. }));
    startup::set_enabled(e.kind, &e.id, false).unwrap();
    assert!(!find(id).unwrap().enabled, "disabled");
    startup::set_enabled(e.kind, &e.id, true).unwrap();
    assert!(find(id).unwrap().enabled, "enabled again");
    startup::delete_entry(&e).unwrap();
    assert!(find(id).is_none(), "deleted");
}

#[test]
#[ignore]
fn task_disable_enable_delete() {
    let name = "RadonTestTask";
    let ok = std::process::Command::new("schtasks")
        .args([
            "/Create",
            "/F",
            "/TN",
            name,
            "/SC",
            "ONLOGON",
            "/TR",
            "C:\\Windows\\System32\\notepad.exe",
        ])
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "schtasks /Create (needs administrator rights)");
    let e = find(name).expect("test task is listed");
    assert_eq!(e.kind, Kind::Task);
    startup::with_com({
        let e = e.clone();
        move || {
            startup::set_enabled(e.kind, &e.id, false).unwrap();
            startup::set_enabled(e.kind, &e.id, true).unwrap();
            startup::delete_entry(&e).unwrap();
        }
    });
    assert!(find(name).is_none(), "deleted");
}
