//! Readable diagnosis of failed remote runs (P58).
//!
//! Pure text matching over the job log: one [`TABLE`] row per cause, first
//! match wins. The ssh host-key warning is matched before the `unreachable`
//! wrapper portuale adds around ssh stderr (`stages.rs:208`, `ledger.rs:131`);
//! a bare rc 255 with no recognizable line falls back to host-key too.

use crate::i18n::t;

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

/// First [`TABLE`] row matching `log`/`exit_code`, or `None` when the log
/// shows no known cause.
pub fn diagnose(log: &str, exit_code: Option<i32>) -> Option<Diagnosis> {
    TABLE
        .iter()
        .find(|rule| rule.hits(log, exit_code))
        .map(|rule| Diagnosis {
            cause: rule.cause,
            message: (rule.message)(),
            remedy: (rule.remedy)(),
        })
}
