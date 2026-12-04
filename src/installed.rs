//! Extra columns of the Installati table, read with the real tools:
//!
//! - slot and repository: `sestante qlist --installed --verbose --slots
//!   --repo` prints `cat/pkg-ver:slot::repo`, straight from the installed
//!   database (about 10 ms for 2,100 packages);
//! - installation date: the last merge of each `cat/pkg-ver` in
//!   `emerge.log`, from `sestante qlop --merge --verbose` (one line per
//!   merge: ISO time, the marker, `cat/pkg-ver`; about 0.12 s). Packages
//!   merged before the log starts, or by other means, have no date.
//!
//! Both parsers are lenient: unknown lines are skipped, because a missing
//! column must never break the table.

use std::collections::HashMap;

/// Argv (after the `sestante` binary) of the slot/repository listing.
pub(crate) const QLIST_ARGS: &[&str] = &["qlist", "--installed", "--verbose", "--slots", "--repo"];

/// Argv (after the `sestante` binary) of the merge history.
pub(crate) const QLOP_ARGS: &[&str] = &["qlop", "--merge", "--verbose"];

/// Slot and repository of one installed `cat/pkg-ver`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SlotRepo {
    pub slot: String,
    pub repo: String,
}

/// `cat/pkg-ver:slot::repo` lines into `cat/pkg-ver` → slot and repo.
pub fn parse_qlist(stdout: &str) -> HashMap<String, SlotRepo> {
    stdout
        .lines()
        .filter_map(|line| {
            let (head, repo) = line.trim().rsplit_once("::")?;
            let (cpv, slot) = head.split_once(':')?;
            Some((
                cpv.to_owned(),
                SlotRepo {
                    slot: slot.to_owned(),
                    repo: repo.to_owned(),
                },
            ))
        })
        .collect()
}

/// Epoch seconds of a naive `YYYY-MM-DDTHH:MM:SS` stamp, read as UTC
/// (qlop prints the server's local time; ponte labels dates UTC like the
/// rest of the UI, which is exact on a UTC host).
pub(crate) fn parse_stamp(s: &str) -> Option<u64> {
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(str::parse::<i64>);
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.split(':').map(str::parse::<i64>);
    let (h, mi, sec) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    // days-from-civil
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + sec).ok()
}

/// `<time> >>> cat/pkg-ver` lines into `cat/pkg-ver` → epoch of the last
/// merge (the log is chronological; the latest line wins).
pub fn parse_qlop(stdout: &str) -> HashMap<String, u64> {
    let mut last = HashMap::new();
    for line in stdout.lines() {
        let mut it = line.split_whitespace();
        let (Some(stamp), Some(">>>"), Some(cpv)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        if let Some(ts) = parse_stamp(stamp) {
            let e = last.entry(cpv.to_owned()).or_insert(ts);
            *e = (*e).max(ts);
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qlist_lines_give_slot_and_repo() {
        let m = parse_qlist(
            "app-shells/bash-5.2:0::gentoo\ndev-lang/rust-1.80:stable/1.80::gentoo\nnoise\n",
        );
        assert_eq!(m["app-shells/bash-5.2"].slot, "0");
        assert_eq!(m["app-shells/bash-5.2"].repo, "gentoo");
        assert_eq!(m["dev-lang/rust-1.80"].slot, "stable/1.80");
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn qlop_keeps_the_last_merge_and_skips_noise() {
        let m = parse_qlop(
            "2026-09-20T09:39:05 >>> app-shells/bash-5.2\n2025-02-22T22:46:56 >>> app-shells/bash-5.2\nbad line\n1970-01-02T00:00:01 >>> a/b-1\n",
        );
        assert_eq!(m["app-shells/bash-5.2"], 1_789_897_145);
        assert_eq!(m["a/b-1"], 86_401);
    }
}
