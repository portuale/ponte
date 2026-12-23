//! Ledger di un client letto dal client stesso (P63).
//!
//! `mrg --remote-list-ledger` stampa un solo array JSON, dalla riga più
//! vecchia; la cache sta in `<stato>/client-ledger/<client>.json`, con la
//! stessa regola di quella degli installati.

use std::path::Path;

use crate::client_installed::cache_file;

/// Righe tenute in cache: le ultime.
const KEPT: usize = 50;

/// Una riga del ledger del client.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Line {
    pub ts: u64,
    pub repo: String,
    pub commit: String,
    pub cpv: String,
}

/// Cache su disco del ledger di un client.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub at: u64,
    pub lines: Vec<Line>,
}

/// Legge l'array JSON dal log, anche dopo righe di rumore; `None` se manca.
pub fn parse_listing(log: &str) -> Option<Vec<Line>> {
    let cleaned = crate::ansi::strip_ansi(log).replace('\r', "");
    let mut lines: Vec<Line> = cleaned
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('[') && l.ends_with(']'))
        .find_map(|l| serde_json::from_str(l).ok())?;
    if lines.len() > KEPT {
        lines.drain(..lines.len() - KEPT);
    }
    Some(lines)
}

pub fn read_snapshot(dir: &Path, client: &str) -> Option<Snapshot> {
    let content = std::fs::read_to_string(cache_file(dir, client)?).ok()?;
    serde_json::from_str(&content).ok()
}

fn write_snapshot(dir: &Path, client: &str, snapshot: &Snapshot) -> std::io::Result<()> {
    let Some(path) = cache_file(dir, client) else {
        return Ok(());
    };
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(snapshot)?)?;
    std::fs::rename(&tmp, &path)
}

/// Mette in cache i job `client-ledger` riusciti più recenti della cache.
pub fn absorb_finished(jobs: &crate::jobs::JobManager, dir: &Path, client: &str) {
    for job in jobs.list() {
        if job.kind != "client-ledger"
            || job.target_host.as_deref() != Some(client)
            || job.status != crate::jobs::Status::Done
            || read_snapshot(dir, client).is_some_and(|s| s.at >= job.created_at)
        {
            continue;
        }
        let Some(lines) = jobs
            .log_path(&job.id)
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| parse_listing(&String::from_utf8_lossy(&b)))
        else {
            continue;
        };
        let _ = write_snapshot(
            dir,
            client,
            &Snapshot {
                at: job.created_at,
                lines,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_is_read_after_warnings_and_empty_is_empty() {
        let log = "mrg: ledger line 2 is malformed\n[{\"ts\":1700000000,\"repo\":\"__unknown__\",\"commit\":\"unknown\",\"cpv\":\"dev-libs/alpha-1.2\"}]\n";
        let lines = parse_listing(log).expect("array");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].cpv, "dev-libs/alpha-1.2");
        assert_eq!(parse_listing("[]\n"), Some(Vec::new()));
        assert_eq!(parse_listing("mrg: client unreachable\n"), None);
    }
}
