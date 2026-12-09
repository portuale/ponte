//! Ledger lato server dei merge remoti (P57).
//!
//! Legge `<pkgdir>/remote-ledger/<host>`, dove ogni riga è
//! `<ts> <repo> <commit> <cpv>` e restano le ultime 50 in ordine di file.

use std::path::{Path, PathBuf};

/// Una riga del ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerLine {
    /// Unix timestamp della riga.
    pub ts: u64,
    /// Nome del repository.
    pub repo: String,
    /// Commit registrato.
    pub commit: String,
    /// `category/package-version` installato.
    pub cpv: String,
}

/// Parsea il contenuto di un file ledger: una riga = quattro campi
/// separati da spazi `<ts> <repo> <commit> <cpv>`. Le righe illeggibili
/// (vuote, campi mancanti, `ts` non numerico) si saltano; restano le
/// ultime 50, in ordine di file.
pub fn parse_ledger(text: &str) -> Vec<LedgerLine> {
    let mut out: Vec<LedgerLine> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(ts_raw), Some(repo), Some(commit), Some(cpv), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let Ok(ts) = ts_raw.parse::<u64>() else {
            continue;
        };
        out.push(LedgerLine {
            ts,
            repo: repo.to_owned(),
            commit: commit.to_owned(),
            cpv: cpv.to_owned(),
        });
    }
    if out.len() > 50 {
        out.drain(..out.len() - 50);
    }
    out
}

/// Rende un hostname sicuro per il nome del file: ogni carattere che non
/// è ASCII alfanumerico, `.`, `-`, `_` diventa `_` (come in portuale).
pub fn sanitize_hostname(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Percorso del ledger di `host`: `<pkgdir>/remote-ledger/<host sanificato>`.
pub fn ledger_file(pkgdir: &Path, host: &str) -> PathBuf {
    pkgdir.join("remote-ledger").join(sanitize_hostname(host))
}

/// Esito della lettura del ledger lato server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerRead {
    /// `PONTE_PKGDIR` non impostato.
    NotConfigured,
    /// File assente.
    Missing,
    /// Errore di lettura diverso dall'assenza.
    Unreadable(String),
    /// Righe lette (file presente, anche vuoto).
    Lines(Vec<LedgerLine>),
}

/// Legge il ledger lato server di `host`: mai panic, gli errori di I/O
/// (diversi dall'assenza) diventano `Unreadable` con il messaggio.
pub fn read_server_ledger(pkgdir: Option<&Path>, host: &str) -> LedgerRead {
    let Some(dir) = pkgdir else {
        return LedgerRead::NotConfigured;
    };
    let path = ledger_file(dir, host);
    match std::fs::read_to_string(&path) {
        Ok(text) => LedgerRead::Lines(parse_ledger(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => LedgerRead::Missing,
        Err(e) => LedgerRead::Unreadable(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_four_fields() {
        let lines = parse_ledger("1700000000 gentoo abc123 dev-libs/alpha-1.2\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(
            lines[0],
            LedgerLine {
                ts: 1700000000,
                repo: "gentoo".to_owned(),
                commit: "abc123".to_owned(),
                cpv: "dev-libs/alpha-1.2".to_owned(),
            }
        );
    }

    #[test]
    fn parse_skips_bad_lines() {
        let text = [
            "1700000000 gentoo abc123 dev-libs/alpha-1.2",
            "",
            "not-a-ts gentoo abc123 dev-libs/alpha-1.2",
            "1700000001 gentoo only-two",
            "1700000002 gentoo abc124 dev-libs/beta-1.0 extra-field",
            "   ",
            "1700000003 gentoo def456 dev-libs/gamma-3.0",
        ]
        .join("\n");
        let lines = parse_ledger(&text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].ts, 1700000000);
        assert_eq!(lines[0].cpv, "dev-libs/alpha-1.2");
        assert_eq!(lines[1].ts, 1700000003);
        assert_eq!(lines[1].cpv, "dev-libs/gamma-3.0");
    }

    #[test]
    fn parse_keeps_only_the_last_fifty() {
        let mut text = String::new();
        for n in 0..60u64 {
            text.push_str(&format!("{n} gentoo commit{n} cat/pkg-{n}\n"));
        }
        let lines = parse_ledger(&text);
        assert_eq!(lines.len(), 50);
        assert_eq!(lines.first().expect("first").ts, 10);
        assert_eq!(lines.last().expect("last").ts, 59);
        assert_eq!(lines[0].cpv, "cat/pkg-10");
        assert_eq!(lines[49].cpv, "cat/pkg-59");
    }

    #[test]
    fn sanitize_replaces_unsafe_characters() {
        assert_eq!(sanitize_hostname("host.example.com"), "host.example.com");
        assert_eq!(sanitize_hostname("my-host_01"), "my-host_01");
        assert_eq!(sanitize_hostname("a/b:c d"), "a_b_c_d");
        assert_eq!(sanitize_hostname("host@lan!"), "host_lan_");
    }

    #[test]
    fn ledger_file_is_under_remote_ledger() {
        let path = ledger_file(Path::new("/var/cache/binpkgs"), "a/b");
        assert_eq!(path, Path::new("/var/cache/binpkgs/remote-ledger/a_b"));
    }

    #[test]
    fn read_not_configured() {
        assert_eq!(
            read_server_ledger(None, "host.example.com"),
            LedgerRead::NotConfigured
        );
    }

    #[test]
    fn read_missing_file() {
        let dir = std::env::temp_dir().join(format!(
            "ponte-ledger-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        assert_eq!(
            read_server_ledger(Some(dir.as_path()), "no-such-host"),
            LedgerRead::Missing
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_directory_is_unreadable() {
        let base = std::env::temp_dir().join(format!(
            "ponte-ledger-unreadable-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let target = ledger_file(&base, "host.example.com");
        std::fs::create_dir_all(&target).expect("ledger path as a directory");
        match read_server_ledger(Some(base.as_path()), "host.example.com") {
            LedgerRead::Unreadable(msg) => assert!(!msg.is_empty()),
            other => panic!("expected Unreadable, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_returns_lines() {
        let base = std::env::temp_dir().join(format!(
            "ponte-ledger-lines-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let target = ledger_file(&base, "host.example.com");
        std::fs::create_dir_all(target.parent().expect("parent")).expect("ledger dir");
        std::fs::write(
            &target,
            "1700000000 gentoo abc123 dev-libs/alpha-1.2\nbad line\n1700000001 gentoo def456 dev-libs/beta-2.0\n",
        )
        .expect("ledger file");
        match read_server_ledger(Some(base.as_path()), "host.example.com") {
            LedgerRead::Lines(lines) => {
                assert_eq!(lines.len(), 2);
                assert_eq!(lines[0].ts, 1700000000);
                assert_eq!(lines[0].commit, "abc123");
                assert_eq!(lines[1].ts, 1700000001);
                assert_eq!(lines[1].cpv, "dev-libs/beta-2.0");
            }
            other => panic!("expected Lines, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
