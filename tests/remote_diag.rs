//! S30: la tabella di riconoscimento lavora su log veri (fixture).

use ponte_daemon::remote_diag::{Cause, TABLE, diagnose, diagnose_run};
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
    // Le due righe confrontate da portuale compaiono nel messaggio.
    assert!(
        found
            .message
            .contains("9f2c4a1e gentoo sys-libs/zlib-1.3.1"),
        "{}",
        found.message
    );
    assert!(found.message.contains("nessuna riga"), "{}", found.message);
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

fn report(lines: &[&str]) -> ponte_daemon::remote_diag::RemoteReport {
    let mut report = ponte_daemon::remote_diag::RemoteReport::default();
    for line in lines {
        report.apply_value(&serde_json::from_str(line).expect("riga evento"));
    }
    report
}

#[test]
fn event_reason_wins_over_the_log_text() {
    let events = report(&[r#"{"ev":"remote_error","reason":"clock_skew","detail":"x"}"#]);
    let found = diagnose_run(Some(&events), "mrg: unreachable", Some(255)).expect("diagnosi");
    assert_eq!(found.cause, Cause::ClockSkew);
}

#[test]
fn other_reason_falls_back_to_checks_text_and_summary() {
    let root = report(&[
        r#"{"ev":"remote_preflight","name":"root-writable","ok":false,"detail":"no"}"#,
        r#"{"ev":"remote_error","reason":"other","detail":"no"}"#,
    ]);
    let cause = |r, log| diagnose_run(Some(r), log, Some(1)).map(|d| d.cause);
    assert_eq!(cause(&root, ""), Some(Cause::RootNotWritable));
    let other = report(&[r#"{"ev":"remote_error","reason":"other","detail":"x"}"#]);
    assert_eq!(
        cause(&other, "client merge failed"),
        Some(Cause::UnitFailed)
    );
    // Con gli eventi, un 255 senza altro non è un cambio di host-key.
    assert_eq!(diagnose_run(Some(&other), "", Some(255)), None);
    let summary = report(&[r#"{"ev":"remote_summary","merged":1,"failed":2,"skipped":0}"#]);
    assert_eq!(cause(&summary, ""), Some(Cause::UnitFailed));
}

#[test]
fn preflight_outcome_reads_the_events() {
    use ponte_daemon::client_check::preflight_outcome;
    let passed =
        report(&[r#"{"ev":"remote_preflight","name":"clock-skew","ok":true,"detail":"d"}"#]);
    assert!(preflight_outcome(Some(&passed), "", Some(0)).ok);
    let failed = report(&[
        r#"{"ev":"remote_preflight","name":"tool-floor","ok":false,"detail":"manca tar"}"#,
        r#"{"ev":"remote_error","reason":"other","detail":"mrg:   manca tar"}"#,
    ]);
    let outcome = preflight_outcome(Some(&failed), "", Some(1));
    assert!(!outcome.ok && !outcome.unreachable);
    assert_eq!(outcome.failures, ["manca tar"]);
    let gone = report(&[r#"{"ev":"remote_error","reason":"unreachable","detail":"x"}"#]);
    assert!(preflight_outcome(Some(&gone), "", Some(1)).unreachable);
}
