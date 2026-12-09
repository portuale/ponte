//! Sidebar status (eix cache, last sync): read from file metadata only,
//! no subprocess, so it is cheap enough for the polled fragment on every
//! page (two `stat` calls and one tiny read). The agent line is a probe of
//! the agent with a few seconds of memory ([`crate::agent::AgentLink`]).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use askama::Template;
use axum::{extract::State, response::Html};

use crate::agent::AgentStatus;
use crate::templates::render_html;
use crate::{AppState, cache::format_age, installed::parse_stamp, pages_ops::fmt_ts};

fn mtime_secs(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(m.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

fn month(name: &str) -> Option<u32> {
    const M: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let n = name.to_ascii_lowercase();
    M.iter().position(|m| *m == n).map(|i| i as u32 + 1)
}

/// Epoch seconds of a `timestamp.chk` body such as
/// `Thu, 04 Dec 2026 06:08:01 +0000` (weekday optional, numeric offset
/// honoured, missing offset read as UTC). `None` when not in that shape.
pub fn parse_timestamp_chk(s: &str) -> Option<u64> {
    let line = s.lines().next()?.trim();
    let line = line.split_once(',').map_or(line, |(_, r)| r);
    let mut it = line.split_whitespace();
    let day: u32 = it.next()?.parse().ok()?;
    let mon = month(it.next()?)?;
    let year: u32 = it.next()?.parse().ok()?;
    let time = it.next()?;
    let tz = it.next().unwrap_or("+0000");
    if it.next().is_some() || !(1..=31).contains(&day) || !(1970..=9999).contains(&year) {
        return None;
    }
    let base = parse_stamp(&format!("{year:04}-{mon:02}-{day:02}T{time}"))?;
    let off = match tz {
        "GMT" | "UT" | "UTC" | "Z" => 0,
        _ => {
            let (sign, d) = match tz.split_at_checked(1)? {
                ("+", d) => (1i64, d),
                ("-", d) => (-1i64, d),
                _ => return None,
            };
            if d.len() != 4 || !d.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let (h, m): (i64, i64) = (d[..2].parse().ok()?, d[2..].parse().ok()?);
            sign * (h * 3600 + m * 60)
        }
    };
    u64::try_from(i64::try_from(base).ok()? - off).ok()
}

/// Last sync: the date inside the file, else the file's mtime.
fn sync_secs(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok()?;
    std::fs::read_to_string(path)
        .ok()
        .and_then(|b| parse_timestamp_chk(&b))
        .or_else(|| mtime_secs(path))
}

#[derive(Template)]
#[template(path = "sidebar_status.html")]
struct SidebarStatusTpl {
    agent_ok: bool,
    agent_text: String,
    agents: Vec<AgentRow>,
    multi: bool,
    eix_ok: bool,
    eix_text: String,
    sync_text: String,
    has_clients: bool,
    to_check_text: String,
    to_check_muted: bool,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One status row of the multi-agent sidebar (S43): the name plus the
/// already-translated reachability text.
struct AgentRow {
    name: String,
    ok: bool,
    text: String,
}

/// Reachability of one agent link as `(ok, text)`, same words as the
/// single-agent line.
fn agent_view(status: AgentStatus) -> (bool, String) {
    match status {
        AgentStatus::NotConfigured => (false, crate::i18n::t("portuale-agent non configurato")),
        AgentStatus::Up { jobs: 0, .. } => (true, crate::i18n::t("portuale-agent raggiungibile")),
        AgentStatus::Up { jobs, active } => (
            true,
            crate::i18n::tf(
                "portuale-agent raggiungibile · {0} job, {1} attivi",
                &[&jobs, &active],
            ),
        ),
        AgentStatus::Down(why) => (
            false,
            crate::i18n::tf("portuale-agent non raggiungibile: {0}", &[&why]),
        ),
    }
}

pub(crate) async fn fragment_sidebar_status(State(state): State<AppState>) -> Html<String> {
    let now = now_secs();
    let snapshot = state.agent_snapshot();
    let multi = snapshot.len() > 1;
    let mut agents = Vec::new();
    if multi {
        for (name, link) in &snapshot {
            let (ok, text) = agent_view(link.status().await);
            agents.push(AgentRow {
                name: name.clone(),
                ok,
                text,
            });
        }
    }
    // The one-agent row probes the one configured link (`snapshot[0]`),
    // never `state.agent`: with a single named agent (e.g. only
    // `PONTE_AGENTS=alpha`) `state.agent` stays the unconfigured
    // `default` link on purpose, so the terminal gate and the job lanes
    // agree on it.
    let (agent_ok, agent_text) = if snapshot.len() == 1 {
        let (_, link) = &snapshot[0];
        agent_view(link.status().await)
    } else {
        agent_view(state.agent.status().await)
    };
    let eix = mtime_secs(&state.config.eix_cache());
    let sync = sync_secs(&state.config.sync_timestamp());
    let max_age = crate::client_check::max_age_secs(
        std::env::var("PONTE_CLIENT_CHECK_MAX_AGE").ok().as_deref(),
    );
    let clients = state.clients.list();
    let has_clients = !clients.is_empty();
    let to_check = clients
        .iter()
        .filter(|c| {
            crate::client_check::state(c, now, max_age) != crate::client_check::CheckState::Ok
        })
        .count();
    let to_check_text = crate::i18n::tf("Client da verificare: {0}", &[&to_check]);
    Html(render_html(SidebarStatusTpl {
        agent_ok,
        agent_text,
        agents,
        multi,
        eix_ok: eix.is_some(),
        eix_text: eix.map_or_else(
            || crate::i18n::t("eix: cache assente"),
            |t| crate::i18n::tf("eix: aggiornata il {0}", &[&fmt_ts(t)]),
        ),
        sync_text: sync.map_or_else(
            || crate::i18n::t("ultimo sync: sconosciuto"),
            |t| {
                crate::i18n::tf(
                    "ultimo sync: {0} ({1} fa)",
                    &[&fmt_ts(t), &format_age(now.saturating_sub(t))],
                )
            },
        ),
        has_clients,
        to_check_text,
        to_check_muted: to_check == 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc2822_like() {
        // 2026-12-04T06:08:01Z
        let want = parse_stamp("2026-12-04T06:08:01").unwrap();
        assert_eq!(
            parse_timestamp_chk("Fri, 04 Dec 2026 06:08:01 +0000\n"),
            Some(want)
        );
        assert_eq!(parse_timestamp_chk("04 Dec 2026 06:08:01 GMT"), Some(want));
    }

    #[test]
    fn honours_offset() {
        let utc = parse_stamp("2026-12-04T06:08:01").unwrap();
        assert_eq!(
            parse_timestamp_chk("Fri, 04 Dec 2026 08:08:01 +0200"),
            Some(utc)
        );
        assert_eq!(
            parse_timestamp_chk("Fri, 03 Dec 2026 22:38:01 -0730"),
            Some(utc)
        );
    }

    #[test]
    fn invalid_is_none() {
        for bad in [
            "",
            "garbage",
            "Fri, 04 Foo 2026 06:08:01 +0000",
            "Fri, 04 Dec 2026 06:08:01 +00",
            "Fri, 99 Dec 2026 06:08:01 +0000",
            "Fri, 04 Dec 2026 6am +0000",
        ] {
            assert_eq!(parse_timestamp_chk(bad), None, "{bad}");
        }
    }
}
