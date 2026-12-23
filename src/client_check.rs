//! Esito della verifica di un client remoto (P53).
//!
//! Legge il log del preflight (`mrg`) e lo stato registrato in
//! [`Client::last_check`]: niente job, solo testo e tempi.

use crate::clients::{Client, ClientStore, LastCheck};
use crate::i18n::t;
use crate::jobs::JobManager;
use crate::remote_diag::RemoteReport;

/// Esito letto dal log di verifica di un client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub ok: bool,
    pub unreachable: bool,
    pub failures: Vec<String>,
}

/// Legge il log del preflight: toglie ANSI e `\r`, poi decide l'esito.
///
/// Codice 255 = irraggiungibile; codice 0 con riga
/// `>>> Remote preflight <host>: ok` = ok; resto = fallito con l'elenco
/// dei dettagli (senza duplicati e senza il prefisso `mrg:   `).
pub fn parse_preflight(log: &str, exit_code: Option<i32>) -> CheckOutcome {
    if exit_code == Some(255) {
        return CheckOutcome {
            ok: false,
            unreachable: true,
            failures: Vec::new(),
        };
    }
    let Some(code) = exit_code else {
        return CheckOutcome {
            ok: false,
            unreachable: false,
            failures: Vec::new(),
        };
    };
    let cleaned = crate::ansi::strip_ansi(log);
    let has_ok_summary = cleaned.lines().any(|line| {
        let t = line.trim();
        t.starts_with(">>> Remote preflight ") && t.ends_with(": ok")
    });
    if code == 0 && has_ok_summary {
        return CheckOutcome {
            ok: true,
            unreachable: false,
            failures: Vec::new(),
        };
    }
    let mut failures: Vec<String> = Vec::new();
    let mut after_header = false;
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("mrg: remote preflight ") && trimmed.ends_with(" failed:") {
            after_header = true;
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("mrg:   ") else {
            continue;
        };
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        if after_header {
            if !failures.iter().any(|f| f == rest) {
                failures.push(rest.to_owned());
            }
        } else if let Some((_, status)) = rest.split_once(": ")
            && (status == "fail" || status.starts_with("fail "))
            && !failures.iter().any(|f| f == rest)
        {
            failures.push(rest.to_owned());
        }
    }
    CheckOutcome {
        ok: false,
        unreachable: false,
        failures,
    }
}

/// Esito dagli eventi `remote_*`; senza eventi di preflight, dal testo del log.
pub fn preflight_outcome(
    report: Option<&RemoteReport>,
    log: &str,
    exit_code: Option<i32>,
) -> CheckOutcome {
    let Some(report) = report.filter(|r| r.checks > 0 || !r.errors.is_empty()) else {
        return parse_preflight(log, exit_code);
    };
    let unreachable =
        exit_code == Some(255) || report.errors.iter().any(|(r, _)| r == "unreachable");
    let mut failures: Vec<String> = Vec::new();
    if !unreachable {
        let details = if report.errors.is_empty() {
            &report.failed_checks
        } else {
            &report.errors
        };
        for (_, detail) in details {
            let detail = detail.trim().trim_start_matches("mrg:").trim().to_owned();
            if !detail.is_empty() && !failures.contains(&detail) {
                failures.push(detail);
            }
        }
    }
    CheckOutcome {
        ok: exit_code == Some(0) && report.errors.is_empty() && report.failed_checks.is_empty(),
        unreachable,
        failures,
    }
}

/// Motivo da mostrare: niente se ok, altrimenti il primo errore.
pub fn reason(o: &CheckOutcome) -> Option<String> {
    if o.ok {
        return None;
    }
    if o.unreachable {
        return Some(t("client irraggiungibile"));
    }
    if let Some(first) = o.failures.first() {
        return Some(first.clone());
    }
    Some(t("esito della verifica sconosciuto"))
}

/// Registra l'esito delle verifiche finite sui client (P53).
///
/// Per ogni job di `kind == "client-check"`, terminale e non annullato, con
/// `target_host` di un client esistente il cui `last_check` e' assente o piu'
/// vecchio del job: legge il log e salva `LastCheck`. Idempotente: la
/// condizione `at < job.created_at` rende la seconda chiamata un no-op; un
/// errore di salvataggio non fa panic (si riprova alla prossima chiamata).
pub fn record_finished(jobs: &JobManager, clients: &ClientStore) {
    for job in jobs.list() {
        if job.kind != "client-check" {
            continue;
        }
        if !job.status.is_terminal() {
            continue;
        }
        if job.status == crate::jobs::Status::Cancelled {
            continue;
        }
        let Some(name) = job.target_host.as_deref() else {
            continue;
        };
        let Some(client) = clients.get(name) else {
            continue;
        };
        if let Some(last) = &client.last_check
            && !(last.at < job.created_at)
        {
            continue;
        }
        let log = jobs
            .log_path(&job.id)
            .and_then(|p| std::fs::read(&p).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let outcome = preflight_outcome(job.remote.as_ref(), &log, job.exit_code);
        let mut updated = client;
        updated.last_check = Some(LastCheck {
            at: job.created_at,
            ok: outcome.ok,
            reason: reason(&outcome),
        });
        let _ = clients.update(name, updated);
    }
}

/// Stato della verifica registrato per un client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Never,
    Ok,
    Stale,
    Failed,
}

/// La verifica è vecchia quando `now - last.at` supera `max_age`.
pub fn is_stale(last: &LastCheck, now: u64, max_age: u64) -> bool {
    if last.at > now {
        return false;
    }
    now - last.at > max_age
}

/// Secondi dopo cui la verifica è vecchia (assente, non numerico o 0 = 86400).
pub fn max_age_secs(env: Option<&str>) -> u64 {
    match env.map(str::trim).and_then(|s| s.parse::<u64>().ok()) {
        Some(v) if v != 0 => v,
        _ => 86400,
    }
}

/// Stato del client: mai verificato, ok, vecchio o fallito.
pub fn state(c: &Client, now: u64, max_age: u64) -> CheckState {
    match &c.last_check {
        None => CheckState::Never,
        Some(last) if !last.ok => CheckState::Failed,
        Some(last) if is_stale(last, now, max_age) => CheckState::Stale,
        _ => CheckState::Ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client_with(last_check: Option<LastCheck>) -> Client {
        Client {
            name: "client-01".to_owned(),
            agent: "default".to_owned(),
            host: "192.168.1.10".to_owned(),
            user: None,
            port: None,
            key_file: None,
            strict_host_key: None,
            root: None,
            etc_portage: None,
            vdb: None,
            edb: None,
            portuale_dir: None,
            ssh_args: None,
            portuale_binary: None,
            timeout: None,
            max_clock_skew: None,
            require_ledger_match: false,
            note: None,
            last_check,
        }
    }

    #[test]
    fn exit_255_is_unreachable() {
        let log = "mrg:   tool-floor: fail too old\nmrg: remote preflight h failed:\nmrg:   disk\n";
        let o = parse_preflight(log, Some(255));
        assert!(!o.ok, "255 non è ok: {o:?}");
        assert!(o.unreachable, "255 è irraggiungibile: {o:?}");
        assert!(o.failures.is_empty(), "255 non elenca errori: {o:?}");
    }

    #[test]
    fn summary_ok_exit_0_is_ok() {
        let log = "mrg:   bash-version: ok fine\n>>> Remote preflight myhost: ok\n";
        let o = parse_preflight(log, Some(0));
        assert!(o.ok, "riepilogo ok + 0 deve essere ok: {o:?}");
        assert!(!o.unreachable, "{o:?}");
        assert!(o.failures.is_empty(), "{o:?}");
    }

    #[test]
    fn gate_fail_exit_1_collects_failures() {
        let log = "mrg:   bash-version: ok fine\n\
            mrg:   tool-floor: fail too old\n\
            mrg: remote preflight myhost failed:\n\
            mrg:   tool-floor: fail too old\n\
            mrg:   disk not writable\n";
        let o = parse_preflight(log, Some(1));
        assert!(!o.ok, "{o:?}");
        assert!(!o.unreachable, "{o:?}");
        assert_eq!(
            o.failures,
            vec![
                "tool-floor: fail too old".to_owned(),
                "disk not writable".to_owned()
            ],
            "dettagli dopo l'intestazione + righe fail, senza duplicati: {o:?}"
        );
        assert!(
            !o.failures.iter().any(|f| f.contains("mrg:")),
            "senza prefisso mrg:: {o:?}"
        );
    }

    #[test]
    fn warn_only_fail_line_with_ok_summary_stays_ok() {
        let log = "mrg:   vdb-present: fail missing\n>>> Remote preflight myhost: ok\n";
        let o = parse_preflight(log, Some(0));
        assert!(o.ok, "un solo avviso con riepilogo ok resta ok: {o:?}");
        assert!(o.failures.is_empty(), "{o:?}");
    }

    #[test]
    fn ansi_and_cr_are_ignored() {
        let log = "\u{1b}[32mmrg:   bash-version: ok fine\u{1b}[0m\r\n\
            \u{1b}[32m>>> Remote preflight h: ok\u{1b}[0m\r\n";
        let o = parse_preflight(log, Some(0));
        assert!(o.ok, "ANSI e \\r non devono rompere la lettura: {o:?}");
        assert!(o.failures.is_empty(), "{o:?}");
    }

    #[test]
    fn missing_exit_code_is_not_ok() {
        let log = ">>> Remote preflight h: ok\n";
        let o = parse_preflight(log, None);
        assert!(!o.ok, "senza codice non è ok: {o:?}");
        assert!(!o.unreachable, "{o:?}");
        assert!(o.failures.is_empty(), "{o:?}");
    }

    #[test]
    fn ok_summary_with_exit_1_is_not_ok() {
        let log = ">>> Remote preflight h: ok\n";
        let o = parse_preflight(log, Some(1));
        assert!(!o.ok, "riepilogo ok ma codice 1 non è ok: {o:?}");
    }

    #[test]
    fn reason_unreachable() {
        let o = CheckOutcome {
            ok: false,
            unreachable: true,
            failures: Vec::new(),
        };
        assert_eq!(
            reason(&o),
            Some("client irraggiungibile".to_owned()),
            "{o:?}"
        );
    }

    #[test]
    fn reason_first_failure() {
        let o = CheckOutcome {
            ok: false,
            unreachable: false,
            failures: vec!["primo".to_owned(), "secondo".to_owned()],
        };
        assert_eq!(reason(&o), Some("primo".to_owned()), "{o:?}");
    }

    #[test]
    fn stale_boundary_is_strictly_greater() {
        let last = LastCheck {
            at: 100,
            ok: true,
            reason: None,
        };
        assert!(
            !is_stale(&last, 160, 60),
            "a parità di soglia non è vecchio"
        );
        assert!(is_stale(&last, 161, 60), "oltre la soglia è vecchio");
    }

    #[test]
    fn stale_with_future_timestamp_is_not_stale() {
        let last = LastCheck {
            at: 200,
            ok: true,
            reason: None,
        };
        assert!(!is_stale(&last, 100, 60), "orologio futuro non è vecchio");
    }

    #[test]
    fn max_age_default_and_override() {
        assert_eq!(max_age_secs(None), 86400);
        assert_eq!(max_age_secs(Some("non numerico")), 86400);
        assert_eq!(max_age_secs(Some("0")), 86400);
        assert_eq!(max_age_secs(Some("3600")), 3600);
    }

    #[test]
    fn state_never_ok_stale_failed() {
        assert_eq!(
            state(&client_with(None), 1000, 100),
            CheckState::Never,
            "senza verifica"
        );
        let fresh = client_with(Some(LastCheck {
            at: 950,
            ok: true,
            reason: None,
        }));
        assert_eq!(state(&fresh, 1000, 100), CheckState::Ok);
        let old = client_with(Some(LastCheck {
            at: 800,
            ok: true,
            reason: None,
        }));
        assert_eq!(state(&old, 1000, 100), CheckState::Stale);
        let failed_old = client_with(Some(LastCheck {
            at: 800,
            ok: false,
            reason: Some("x".to_owned()),
        }));
        assert_eq!(
            state(&failed_old, 1000, 100),
            CheckState::Failed,
            "fallita resta fallita anche se vecchia"
        );
    }
}
