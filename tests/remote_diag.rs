//! S30: la tabella di riconoscimento lavora su log veri (fixture).

use ponte_daemon::remote_diag::{Cause, TABLE, diagnose};
use std::path::PathBuf;

fn log(name: &str) -> String {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "fixtures",
        "remote-logs",
        name,
    ]
    .iter()
    .collect();
    let text = std::fs::read_to_string(&path).expect("fixture leggibile");
    // Le righe `# origine:` documentano la fonte e possono citare le
    // sottostringhe cercate: la diagnosi lavora solo sulle righe vere.
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn diagnosed(name: &str, exit_code: Option<i32>) -> ponte_daemon::remote_diag::Diagnosis {
    diagnose(&log(name), exit_code)
        .unwrap_or_else(|| panic!("{name} con rc {exit_code:?}: nessuna diagnosi"))
}

#[test]
fn recognizes_unreachable_rc_255() {
    let found = diagnosed("unreachable.log", Some(255));
    assert_eq!(found.cause, Cause::Unreachable);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
    // Il testo basta da solo: le run vere tengono rc 1 sul client irraggiungibile.
    assert_eq!(
        diagnose(&log("unreachable.log"), Some(1))
            .expect("unreachable con rc 1")
            .cause,
        Cause::Unreachable
    );
}

#[test]
fn recognizes_clock_skew() {
    let found = diagnosed("clock-skew.log", Some(1));
    assert_eq!(found.cause, Cause::ClockSkew);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
}

#[test]
fn recognizes_host_key_changed_from_ssh_message() {
    // Il messaggio di ssh basta da solo, senza rc.
    let found = diagnosed("host-key-changed.log", None);
    assert_eq!(found.cause, Cause::HostKeyChanged);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
    // Senza righe note, rc 255 da solo vale come cambio host-key.
    assert_eq!(
        diagnose(&log("unknown.log"), Some(255))
            .expect("rc 255 senza righe note")
            .cause,
        Cause::HostKeyChanged
    );
}

#[test]
fn recognizes_root_not_writable() {
    let found = diagnosed("root-not-writable.log", Some(1));
    assert_eq!(found.cause, Cause::RootNotWritable);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
}

#[test]
fn recognizes_arch_mismatch() {
    let found = diagnosed("arch-mismatch.log", Some(1));
    assert_eq!(found.cause, Cause::ArchMismatch);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
}

#[test]
fn recognizes_no_writable_binary_dir() {
    let found = diagnosed("no-writable-binary-dir.log", Some(1));
    assert_eq!(found.cause, Cause::NoWritableBinaryDir);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
}

#[test]
fn recognizes_ledger_mismatch() {
    let found = diagnosed("ledger-mismatch.log", Some(1));
    assert_eq!(found.cause, Cause::LedgerMismatch);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
}

#[test]
fn recognizes_unit_failed() {
    let found = diagnosed("unit-failed.log", Some(1));
    assert_eq!(found.cause, Cause::UnitFailed);
    assert!(!found.message.is_empty());
    assert!(!found.remedy.is_empty());
}

#[test]
fn unknown_log_gives_none() {
    assert!(diagnose(&log("unknown.log"), Some(0)).is_none());
    assert!(diagnose(&log("unknown.log"), None).is_none());
}

#[test]
fn first_matching_rule_wins_in_table_order() {
    // Forma reale (stages.rs:208): portuale avvolge lo stderr di ssh nel suo
    // «mrg: client … unreachable:», quindi il warning ssh deve vincere.
    let both = "mrg: client remoto unreachable:\nWARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.";
    let pos = |cause: Cause| {
        TABLE
            .iter()
            .position(|rule| rule.cause == cause)
            .expect("causa in tabella")
    };
    assert!(pos(Cause::HostKeyChanged) < pos(Cause::Unreachable));
    assert_eq!(
        diagnose(both, Some(255))
            .expect("almeno una riga coincide")
            .cause,
        Cause::HostKeyChanged
    );
}

#[test]
fn message_and_remedy_never_empty() {
    assert!(!TABLE.is_empty());
    for rule in TABLE {
        assert!(!(rule.message)().is_empty(), "{:?}", rule.cause);
        assert!(!(rule.remedy)().is_empty(), "{:?}", rule.cause);
    }
}
