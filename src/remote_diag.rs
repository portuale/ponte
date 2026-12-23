//! Readable diagnosis of failed remote runs (P58, P66).
//!
//! portuale's `remote_*` events ([`RemoteReport`]) come first; the log text is
//! the fallback, for jobs without events and for causes portuale reports as
//! `other`. Pure text matching over the job log: one [`TABLE`] row per cause, first
//! match wins. The ssh host-key warning is matched before the `unreachable`
//! wrapper portuale adds around ssh stderr (`stages.rs:208`, `ledger.rs:131`);
//! a bare rc 255 with no recognizable line falls back to host-key too.

use crate::i18n::{t, tf};

/// Why a remote run failed, in [`TABLE`] order (first match wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    Unreachable,
    HostKeyChanged,
    ClockSkew,
    RootNotWritable,
    ArchMismatch,
    NoWritableBinaryDir,
    LedgerMismatch,
    UnitFailed,
    /// No [`TABLE`] row emits this: [`diagnose`] returns `None` instead.
    Unknown,
}

/// What the pages show above the log: the cause plus translated texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosis {
    pub cause: Cause,
    pub message: String,
    pub remedy: String,
}

/// How one [`Rule`] recognizes its cause in a failed remote log.
#[derive(Debug, Clone, Copy)]
pub enum Recognizer {
    /// The log contains this substring (a real portuale or ssh line).
    Contains(&'static str),
    /// Predicate over the whole log and the exit code (rc-based causes).
    Matches(fn(&str, Option<i32>) -> bool),
}

/// One row of [`TABLE`]: cause, how to spot it, texts via `t()`.
///
/// The texts are `fn` thunks (not `&str` keys) so the Italian source stays a
/// literal translation call: `LLM/tools/i18n_keys.py` only scans literal calls.
pub struct Rule {
    pub cause: Cause,
    pub on: Recognizer,
    pub message: fn() -> String,
    pub remedy: fn() -> String,
}

impl Rule {
    fn diagnosis(&self) -> Diagnosis {
        Diagnosis {
            cause: self.cause,
            message: (self.message)(),
            remedy: (self.remedy)(),
        }
    }

    fn hits(&self, log: &str, exit_code: Option<i32>) -> bool {
        match self.on {
            Recognizer::Contains(needle) => log.contains(needle),
            Recognizer::Matches(check) => check(log, exit_code),
        }
    }
}

/// Bare ssh death (rc 255) with no recognizable line in the log: the
/// host-key warning usually arrives wrapped in portuale's own `unreachable`
/// message, so when only the code survives assume the key changed.
fn is_rc_255(_log: &str, exit_code: Option<i32>) -> bool {
    exit_code == Some(255)
}

fn msg_unreachable() -> String {
    t("Il client non risponde: la connessione SSH si è interrotta.")
}
fn rem_unreachable() -> String {
    t("Controlla che il client sia acceso e raggiungibile in rete, poi riprova.")
}
fn msg_host_key_changed() -> String {
    t("La chiave SSH del client è cambiata e non corrisponde più a quella registrata.")
}
fn rem_host_key_changed() -> String {
    t("Controlla che il client sia quello giusto, aggiorna la chiave nota e riprova.")
}
fn msg_clock_skew() -> String {
    t("Gli orologi del server e del client sono troppo distanti tra loro.")
}
fn rem_clock_skew() -> String {
    t("Sincronizza l'orologio del client e riprova.")
}
fn msg_root_not_writable() -> String {
    t("La directory di destinazione sul client non è scrivibile.")
}
fn rem_root_not_writable() -> String {
    t("Accedi con un utente che può scriverci oppure cambia destinazione, poi riprova.")
}
fn msg_arch_mismatch() -> String {
    t("Il binario portuale non gira sull'architettura del client.")
}
fn rem_arch_mismatch() -> String {
    t("Prepara un binario per l'architettura del client, passalo con l'apposita opzione e riprova.")
}
fn msg_no_writable_binary_dir() -> String {
    t("Sul client non c'è una directory scrivibile per il binario portuale.")
}
fn rem_no_writable_binary_dir() -> String {
    t("Indica una directory che il tuo utente può scrivere, oppure accedi come root, e riprova.")
}
fn msg_ledger_mismatch() -> String {
    t("Il registro del client non coincide con quello registrato sul server.")
}
fn rem_ledger_mismatch() -> String {
    t("Controlla che nessun altro stia aggiornando lo stesso client, poi riprova.")
}
fn msg_unit_failed() -> String {
    t("L'installazione di un pacchetto sul client è fallita.")
}
fn rem_unit_failed() -> String {
    t("Leggi il log qui sotto, correggi l'errore e riprova.")
}

/// The only cause → message → remedy table: first matching row wins, so
/// the ssh host-key warning comes before [`Cause::Unreachable`] (portuale
/// wraps ssh stderr in its own `mrg: client … unreachable:` message) and the
/// bare rc 255 fallback comes after; [`Cause::Unknown`] has no row on purpose.
pub const TABLE: &[Rule] = &[
    Rule {
        cause: Cause::HostKeyChanged,
        on: Recognizer::Contains("REMOTE HOST IDENTIFICATION HAS CHANGED"),
        message: msg_host_key_changed,
        remedy: rem_host_key_changed,
    },
    Rule {
        cause: Cause::Unreachable,
        on: Recognizer::Contains("unreachable"),
        message: msg_unreachable,
        remedy: rem_unreachable,
    },
    Rule {
        cause: Cause::HostKeyChanged,
        on: Recognizer::Matches(is_rc_255),
        message: msg_host_key_changed,
        remedy: rem_host_key_changed,
    },
    Rule {
        cause: Cause::ClockSkew,
        on: Recognizer::Contains("clocks differ"),
        message: msg_clock_skew,
        remedy: rem_clock_skew,
    },
    Rule {
        cause: Cause::RootNotWritable,
        on: Recognizer::Contains("ROOT is not writable"),
        message: msg_root_not_writable,
        remedy: rem_root_not_writable,
    },
    Rule {
        cause: Cause::ArchMismatch,
        on: Recognizer::Contains("client architecture is"),
        message: msg_arch_mismatch,
        remedy: rem_arch_mismatch,
    },
    Rule {
        cause: Cause::NoWritableBinaryDir,
        on: Recognizer::Contains("no writable client directory"),
        message: msg_no_writable_binary_dir,
        remedy: rem_no_writable_binary_dir,
    },
    Rule {
        cause: Cause::LedgerMismatch,
        on: Recognizer::Contains("ledger provenance disagrees"),
        message: msg_ledger_mismatch,
        remedy: rem_ledger_mismatch,
    },
    Rule {
        cause: Cause::UnitFailed,
        on: Recognizer::Contains("client merge failed"),
        message: msg_unit_failed,
        remedy: rem_unit_failed,
    },
];

/// Errors and failed checks kept per run; more say nothing new.
const MAX_REPORTED: usize = 20;

/// What the `remote_*` events of one job said (portuale #1027).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemoteReport {
    /// Preflight gates reported, passed or not.
    pub checks: u32,
    /// The failed gates as `(name, detail)`.
    pub failed_checks: Vec<(String, String)>,
    /// The `remote_error` lines as `(reason, detail)`, in order.
    pub errors: Vec<(String, String)>,
    /// The closing counts of a resolve run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<RemoteSummary>,
}

/// Units merged, failed and skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemoteSummary {
    pub merged: u64,
    pub failed: u64,
    pub skipped: u64,
}

impl RemoteReport {
    /// Fold one parsed event line in; other events change nothing.
    pub fn apply_value(&mut self, value: &serde_json::Value) {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned()
        };
        let number = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        match value.get("ev").and_then(|v| v.as_str()) {
            Some("remote_preflight") => {
                self.checks = self.checks.saturating_add(1);
                let failed = value.get("ok").and_then(serde_json::Value::as_bool) != Some(true);
                if failed && self.failed_checks.len() < MAX_REPORTED {
                    self.failed_checks.push((text("name"), text("detail")));
                }
            }
            Some("remote_error") => {
                if self.errors.len() < MAX_REPORTED {
                    self.errors.push((text("reason"), text("detail")));
                }
            }
            Some("remote_summary") => {
                self.summary = Some(RemoteSummary {
                    merged: number("merged"),
                    failed: number("failed"),
                    skipped: number("skipped"),
                });
            }
            _ => {}
        }
    }

    /// The first cause portuale named itself (`other` names none).
    fn named_cause(&self) -> Option<Cause> {
        self.errors
            .iter()
            .find_map(|(reason, _)| match reason.as_str() {
                "unreachable" => Some(Cause::Unreachable),
                "host_key_changed" => Some(Cause::HostKeyChanged),
                "clock_skew" => Some(Cause::ClockSkew),
                "ledger_mismatch" => Some(Cause::LedgerMismatch),
                "no_writable_binary_dir" => Some(Cause::NoWritableBinaryDir),
                "arch_mismatch" => Some(Cause::ArchMismatch),
                _ => None,
            })
    }
}

/// The texts of `cause`, from its first [`TABLE`] row.
fn of_cause(cause: Cause) -> Option<Diagnosis> {
    TABLE
        .iter()
        .find(|rule| rule.cause == cause)
        .map(Rule::diagnosis)
}

/// Diagnosis of a failed remote job: the events first, then the log text.
/// Without events this is [`diagnose`].
pub fn diagnose_run(
    report: Option<&RemoteReport>,
    log: &str,
    exit_code: Option<i32>,
) -> Option<Diagnosis> {
    let Some(report) = report else {
        return diagnose(log, exit_code);
    };
    if let Some(cause) = report.named_cause() {
        return of_cause(cause).map(|d| with_ledger_lines(d, log));
    }
    if report
        .failed_checks
        .iter()
        .any(|(name, _)| name == "root-writable")
    {
        return of_cause(Cause::RootNotWritable);
    }
    // portuale names a changed host key itself, so a bare rc 255 says nothing.
    TABLE
        .iter()
        .filter(|rule| !matches!(rule.on, Recognizer::Matches(_)))
        .find(|rule| rule.hits(log, exit_code))
        .map(Rule::diagnosis)
        .map(|d| with_ledger_lines(d, log))
        .or_else(|| {
            report
                .summary
                .filter(|summary| summary.failed > 0)
                .and_then(|_| of_cause(Cause::UnitFailed))
        })
}

/// First [`TABLE`] row matching `log`/`exit_code`, or `None` when the log
/// shows no known cause.
pub fn diagnose(log: &str, exit_code: Option<i32>) -> Option<Diagnosis> {
    TABLE
        .iter()
        .find(|rule| rule.hits(log, exit_code))
        .map(Rule::diagnosis)
        .map(|d| with_ledger_lines(d, log))
}

/// A ledger mismatch also shows the two newest lines portuale compared
/// (`mrg:   client: …` and `mrg:   server: …`), when the log has both.
fn with_ledger_lines(mut diagnosis: Diagnosis, log: &str) -> Diagnosis {
    if diagnosis.cause != Cause::LedgerMismatch {
        return diagnosis;
    }
    let line = |prefix: &str| {
        log.lines()
            .rev()
            .find_map(|l| l.trim().strip_prefix(prefix))
            .map(|l| match l.trim() {
                "(no ledger)" => t("nessuna riga"),
                other => other.to_owned(),
            })
    };
    if let (Some(client), Some(server)) = (line("mrg:   client: "), line("mrg:   server: ")) {
        diagnosis.message = tf(
            "{0} Client: {1} — server: {2}.",
            &[&diagnosis.message, &client, &server],
        );
    }
    diagnosis
}
