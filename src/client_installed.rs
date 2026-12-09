//! Installati di un client remoto: lettura, cache su disco, TTL (T30).
//!
//! `--remote-list-installed` stampa un solo array JSON dopo eventuali righe
//! di rumore; la cache sta in `<stato>/client-installed/<client>.json`.

use std::path::{Path, PathBuf};

/// Un pacchetto installato sul client come lo stampa
/// `--remote-list-installed` (`repository` e `build_time` possono mancare).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InstalledPkg {
    pub cpv: String,
    pub slot: String,
    pub repository: Option<String>,
    pub build_time: Option<u64>,
}

/// Cache su disco degli installati di un client.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub at: u64,
    pub packages: Vec<InstalledPkg>,
}

/// TTL di default della cache in secondi.
const DEFAULT_TTL_SECS: u64 = 3600;

/// Legge l'array JSON degli installati dal log (ANSI e `\r` ignorati).
///
/// Prende la riga che comincia con `[` e finisce con `]`, anche dopo righe
/// di rumore; senza una riga così, o con JSON non valido, è un errore.
pub fn parse_listing(log: &str) -> Result<Vec<InstalledPkg>, String> {
    let cleaned = crate::ansi::strip_ansi(log).replace('\r', "");
    let line = cleaned
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with('[') && l.ends_with(']'))
        .ok_or_else(|| crate::i18n::t("elenco degli installati non trovato nel log"))?;
    serde_json::from_str::<Vec<InstalledPkg>>(line)
        .map_err(|_| crate::i18n::t("elenco degli installati illeggibile"))
}

/// File di cache di un client (`<dir>/<client>.json`).
///
/// Solo nomi `[a-z0-9_-]` (come `is_valid_name` in `src/clients.rs`): gli
/// altri non toccano mai il disco.
pub fn cache_file(dir: &Path, client: &str) -> Option<PathBuf> {
    if client.is_empty()
        || !client
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(dir.join(format!("{client}.json")))
}

/// Legge la cache di un client; file mancante o rotto significa `None`.
pub fn read_snapshot(dir: &Path, client: &str) -> Option<Snapshot> {
    let path = cache_file(dir, client)?;
    let content = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str::<Snapshot>(&content).ok()
}

/// Scrive la cache in modo atomico (`<file>.tmp` + rename).
///
/// Crea la cartella e non lascia mai un `.tmp` dietro: la scrittura va
/// prima nel `.tmp` e il rename lo sposta al posto giusto.
pub fn write_snapshot(dir: &Path, client: &str, snapshot: &Snapshot) -> Result<(), String> {
    let Some(path) = cache_file(dir, client) else {
        return Err(format!("invalid client name: {client}"));
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        return Err(format!("cannot create {}: {e}", dir.display()));
    }
    let json = serde_json::to_string_pretty(snapshot)
        .map_err(|e| format!("cannot encode snapshot: {e}"))?;
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Assorbe i job `client-installed` finiti nella cache su disco.
///
/// Per ogni job di `kind == "client-installed"`, terminale e non annullato,
/// con `exit_code == Some(0)` e `target_host` di un client esistente il cui
/// snapshot è assente o più vecchio del job: rilegge il log con
/// [`parse_listing`] e lo salva con [`write_snapshot`] (`at = job.created_at`).
/// Idempotente: la condizione `snapshot.at < job.created_at` rende la seconda
/// chiamata un no-op. I job falliti e i log illeggibili non toccano la cache.
pub fn absorb_finished(
    jobs: &crate::jobs::JobManager,
    dir: &Path,
    clients: &crate::clients::ClientStore,
) {
    for job in jobs.list() {
        if job.kind != "client-installed" {
            continue;
        }
        if !job.status.is_terminal() {
            continue;
        }
        if job.status == crate::jobs::Status::Cancelled {
            continue;
        }
        if job.exit_code != Some(0) {
            continue;
        }
        let Some(name) = job.target_host.as_deref() else {
            continue;
        };
        if clients.get(name).is_none() {
            continue;
        }
        if let Some(snap) = read_snapshot(dir, name)
            && !(snap.at < job.created_at)
        {
            continue;
        }
        let log = jobs
            .log_path(&job.id)
            .and_then(|p| std::fs::read(&p).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let Ok(packages) = parse_listing(&log) else {
            continue;
        };
        let _ = write_snapshot(
            dir,
            name,
            &Snapshot {
                at: job.created_at,
                packages,
            },
        );
    }
}

/// TTL della cache in secondi: default 3600, non numerico o 0 → default.
pub fn ttl_secs(env: Option<&str>) -> u64 {
    match env {
        None => DEFAULT_TTL_SECS,
        Some(s) => s
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|v| *v != 0)
            .unwrap_or(DEFAULT_TTL_SECS),
    }
}

/// La cache è scaduta quando `now - at > ttl` (mai underflow).
pub fn is_stale(at: u64, now: u64, ttl: u64) -> bool {
    now.saturating_sub(at) > ttl
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(cpv: &str, slot: &str, repo: Option<&str>, build: Option<u64>) -> InstalledPkg {
        InstalledPkg {
            cpv: cpv.to_owned(),
            slot: slot.to_owned(),
            repository: repo.map(str::to_owned),
            build_time: build,
        }
    }

    fn snap() -> Snapshot {
        Snapshot {
            at: 1_700_000_000,
            packages: vec![
                pkg(
                    "dev-libs/alpha-1.2",
                    "0/1",
                    Some("gentoo"),
                    Some(1_700_000_000),
                ),
                pkg("app-shells/bash-5.2", "0", None, None),
            ],
        }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ponte-client-installed-{0}-{1}-{2}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn parse_listing_reads_the_array_after_noise() {
        let log = "mrg: preamble ok\n\u{1b}[32m * \u{1b}[0m fetching\r\n[{\"cpv\":\"dev-libs/alpha-1.2\",\"slot\":\"0/1\",\"repository\":\"gentoo\",\"build_time\":1700000000}]\n";
        let out = parse_listing(log).expect("l'array dopo il rumore si legge");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].cpv, "dev-libs/alpha-1.2");
        assert_eq!(out[0].slot, "0/1");
        assert_eq!(out[0].repository.as_deref(), Some("gentoo"));
        assert_eq!(out[0].build_time, Some(1_700_000_000));
    }

    #[test]
    fn parse_listing_null_repository_and_build_time() {
        let log =
            "noise\n[{\"cpv\":\"a/b-1\",\"slot\":\"0\",\"repository\":null,\"build_time\":null}]\n";
        let out = parse_listing(log).expect("null si legge come None");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].cpv, "a/b-1");
        assert_eq!(out[0].repository, None);
        assert_eq!(out[0].build_time, None);
    }

    #[test]
    fn parse_listing_without_array_is_an_error() {
        let err = parse_listing("mrg: ok\nnothing here\n").expect_err("senza array è errore");
        assert!(!err.is_empty(), "messaggio utile: {err:?}");
        assert!(
            err.contains("non trovato"),
            "dice che l'elenco manca: {err:?}"
        );
    }

    #[test]
    fn parse_listing_invalid_json_is_an_error() {
        let err = parse_listing("[not json]\n").expect_err("JSON rotto è errore");
        assert!(!err.is_empty(), "messaggio utile: {err:?}");
        assert!(
            err.contains("illeggibile"),
            "dice che l'elenco è illeggibile: {err:?}"
        );
    }

    #[test]
    fn snapshot_roundtrip() {
        let dir = tmpdir("roundtrip");
        let want = snap();
        write_snapshot(&dir, "client-01", &want).expect("scrittura ok");
        let got = read_snapshot(&dir, "client-01").expect("rilettura ok");
        assert_eq!(got, want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_write_leaves_no_tmp_file() {
        let dir = tmpdir("notmp");
        write_snapshot(&dir, "client-01", &snap()).expect("scrittura ok");
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("cartella leggibile")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            entries.contains(&"client-01.json".to_owned()),
            "il file c'è: {entries:?}"
        );
        assert!(
            !entries.iter().any(|n| n.ends_with(".tmp")),
            "nessun .tmp resta: {entries:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_file_rejects_bad_names() {
        let dir = Path::new("/tmp/ponte-x");
        for good in ["client-01", "client_01"] {
            assert_eq!(
                cache_file(dir, good),
                Some(dir.join(format!("{good}.json"))),
                "accettato: {good:?}"
            );
        }
        for bad in ["", "Client-01", "a/b", "a b", "../x", "a.b", "a:b"] {
            assert_eq!(cache_file(dir, bad), None, "rifiutato: {bad:?}");
        }
    }

    #[test]
    fn read_snapshot_of_corrupt_file_is_none() {
        let dir = tmpdir("corrupt");
        std::fs::create_dir_all(&dir).expect("cartella ok");
        std::fs::write(dir.join("client-01.json"), "{oops").expect("file corrotto scritto");
        assert_eq!(read_snapshot(&dir, "client-01"), None);
        assert_eq!(read_snapshot(&dir, "missing-01"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ttl_default_and_override() {
        assert_eq!(ttl_secs(None), 3600);
        assert_eq!(ttl_secs(Some("abc")), 3600);
        assert_eq!(ttl_secs(Some("0")), 3600);
        assert_eq!(ttl_secs(Some("")), 3600);
        assert_eq!(ttl_secs(Some("60")), 60);
        assert_eq!(ttl_secs(Some(" 90 ")), 90);
    }

    #[test]
    fn is_stale_boundary() {
        assert!(
            !is_stale(100, 100 + 3600, 3600),
            "uguale al ttl non è scaduto"
        );
        assert!(
            is_stale(100, 100 + 3600 + 1, 3600),
            "oltre il ttl è scaduto"
        );
        assert!(!is_stale(200, 100, 10), "orologio indietro non è scaduto");
    }
}
