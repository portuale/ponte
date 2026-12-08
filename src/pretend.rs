//! Parser for `portuale emerge --pretend --json` output.
//!
//! Verified against the real CLI (`portuale emerge --help`): `-p, --pretend`
//! resolves and prints the merge list, and the Portuale extension `--json`
//! dumps the resolved graph as one JSON line instead of the display. The
//! canonical argv is therefore `portuale emerge --pretend --json <target>`.
//! Shape reference: `crates/portuale/src/pretend/json.rs`, `print_json` —
//! `{"entries":[{category,package,merge_order,outcome,version,...}],...}`.

use serde::{Deserialize, Serialize};

/// One merge-list entry: the subset of the `--json` document the updates API
/// serves. Unknown extra fields are ignored so new `--json` detail fields
/// never break parsing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub category: String,
    pub package: String,
    pub outcome: String,
    /// Target version; empty when the entry carries none (e.g.
    /// `no_visible_candidate` emits no `version` key).
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub from_version: Option<String>,
    /// 0-based position in the dependency-first merge order, as emitted.
    #[serde(default)]
    pub merge_order: usize,
    /// `ebuild` or `binary` (absent for `no_visible_candidate`).
    #[serde(default)]
    pub source: Option<String>,
    /// `New` into a slot while another slot is installed.
    #[serde(default)]
    pub new_slot: bool,
    /// USE flags changed by a `reinstall` (as emitted by `--json`).
    #[serde(default)]
    pub changed_use: Vec<String>,
    /// Named on the command line / in `@world`.
    #[serde(default)]
    pub requested: bool,
    /// `category/package` of the entries that pulled this one in.
    #[serde(default)]
    pub required_by: Vec<String>,
}

/// Raw entry: `merge_order` falls back to the array index when absent so the
/// schedule order is never lost to a default zero.
#[derive(Debug, Deserialize)]
struct RawEntry {
    category: String,
    package: String,
    outcome: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    from_version: Option<String>,
    #[serde(default)]
    merge_order: Option<usize>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    new_slot: bool,
    #[serde(default)]
    changed_use: Vec<String>,
    #[serde(default)]
    requested: bool,
    #[serde(default)]
    required_by: Vec<serde_json::Value>,
}

/// Parse pretend `--json` stdout into entries, preserving `merge_order`.
///
/// One resolver slot conflict, reduced to what a banner needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotConflict {
    pub cp: String,
    pub slot: String,
    pub resolved_version: String,
    pub conflicting_atom: String,
}

/// The `slot_conflicts` the resolver reported (empty if absent/unparseable).
/// `portuale emerge -p --json` exits 1 on conflicts but still prints the plan.
pub fn slot_conflict_list(stdout: &str) -> Vec<SlotConflict> {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(stdout.trim()) else {
        return Vec::new();
    };
    let text = |v: &serde_json::Value, k: &str| {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    doc.get("slot_conflicts")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|c| SlotConflict {
                    cp: format!("{}/{}", text(c, "category"), text(c, "package")),
                    slot: text(c, "slot"),
                    resolved_version: text(c, "resolved_version"),
                    conflicting_atom: text(c, "conflicting_atom"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Why the resolver gave up, from the `aborted` field of the JSON (`null`
/// when it finished: the plan is usable even with slot conflicts). `None`
/// also when the output is not a JSON document.
pub fn abort_reason(stdout: &str) -> Option<String> {
    let doc: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    let a = doc.get("aborted")?;
    if a.is_null() {
        return None;
    }
    let text = |k: &str| a.get(k).and_then(serde_json::Value::as_str);
    let members = || {
        a.get("members")
            .and_then(serde_json::Value::as_array)
            .map(|m| {
                m.iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    };
    Some(match text("reason") {
        Some("masked-dep") => crate::i18n::tf(
            "dipendenza mascherata {0} (richiesta da {1})",
            &[&text("atom").unwrap_or("?"), &text("parent").unwrap_or("?")],
        ),
        Some("unsatisfied-atom") => crate::i18n::tf(
            "dipendenza non soddisfacibile {0} (richiesta da {1})",
            &[&text("atom").unwrap_or("?"), &text("parent").unwrap_or("?")],
        ),
        Some("unserializable-cycle") => crate::i18n::tf("ciclo non ordinabile: {0}", &[&members()]),
        Some("virtual-cycle") => crate::i18n::tf("ciclo tra virtual: {0}", &[&members()]),
        Some(other) => other.to_owned(),
        None => crate::i18n::t("il resolver si è fermato"),
    })
}

/// What the catalog badges need from a plan (backlog P25): the packages
/// the plan upgrades and whether the plan is complete (resolver not aborted).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanIndex {
    upgrades: std::collections::HashSet<String>,
    complete: bool,
}

impl PlanIndex {
    /// `None` when `stdout` is not a plan document.
    pub fn from_stdout(stdout: &str) -> Option<Self> {
        let entries = parse_entries(stdout).ok()?;
        Some(Self {
            upgrades: entries
                .iter()
                .filter(|e| e.outcome == "upgrade")
                .map(|e| format!("{}/{}", e.category, e.package))
                .collect(),
            // Output with log lines around the JSON cannot vouch for completeness.
            complete: serde_json::from_str::<serde_json::Value>(stdout.trim()).is_ok()
                && abort_reason(stdout).is_none(),
        })
    }

    /// `Some(true)` when the plan upgrades `cp`; `Some(false)` when it does
    /// not and the plan is complete (so the absence means something);
    /// `None` when an aborted plan cannot tell.
    pub fn verdict(&self, cp: &str) -> Option<bool> {
        if self.upgrades.contains(cp) {
            Some(true)
        } else {
            self.complete.then_some(false)
        }
    }
}

/// Number of `slot_conflicts` the resolver reported.
pub fn slot_conflicts(stdout: &str) -> usize {
    slot_conflict_list(stdout).len()
}

/// Accepts the full one-line document (`{"entries":[...]}`), a bare JSON
/// array, or output with surrounding log lines (the line containing
/// `"entries"` wins).
pub fn parse_entries(stdout: &str) -> Result<Vec<Entry>, String> {
    let doc: serde_json::Value = serde_json::from_str(stdout.trim()).or_else(|_| {
        stdout
            .lines()
            .find(|line| line.contains("\"entries\""))
            .and_then(|line| serde_json::from_str(line.trim()).ok())
            .ok_or_else(|| "no {\"entries\": [...]} JSON found in pretend output".to_owned())
    })?;
    let array = match &doc {
        serde_json::Value::Array(items) => Some(items.as_slice()),
        serde_json::Value::Object(map) => map
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice),
        _ => None,
    }
    .ok_or_else(|| "pretend JSON has no \"entries\" array".to_owned())?;
    array
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let raw: RawEntry = serde_json::from_value(item.clone())
                .map_err(|e| format!("invalid pretend entry #{i}: {e}"))?;
            Ok(Entry {
                category: raw.category,
                package: raw.package,
                outcome: raw.outcome,
                version: raw.version,
                from_version: raw.from_version,
                merge_order: raw.merge_order.unwrap_or(i),
                source: raw.source,
                new_slot: raw.new_slot,
                changed_use: raw.changed_use,
                requested: raw.requested,
                required_by: raw
                    .required_by
                    .into_iter()
                    .filter_map(|r| {
                        Some(format!(
                            "{}/{}",
                            r.get("category")?.as_str()?,
                            r.get("package")?.as_str()?
                        ))
                    })
                    .collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pretend_upgrade_entry() {
        let v = parse_entries(include_str!("../tests/pretend_fixture.json")).unwrap();
        assert!(v.iter().any(|e| e.outcome == "upgrade"));
    }

    #[test]
    fn preserves_merge_order_and_versions() {
        let v = parse_entries(include_str!("../tests/pretend_fixture.json")).unwrap();
        assert_eq!(v.len(), 3);
        let upgrade = v.iter().find(|e| e.outcome == "upgrade").unwrap();
        assert_eq!(upgrade.category, "sys-apps");
        assert_eq!(upgrade.package, "portage");
        assert_eq!(upgrade.version, "3.0.66");
        assert_eq!(upgrade.from_version.as_deref(), Some("3.0.65"));
        assert_eq!(upgrade.merge_order, 0);
        // Order is the emitted one, not re-sorted.
        let orders: Vec<usize> = v.iter().map(|e| e.merge_order).collect();
        assert_eq!(orders, vec![0, 1, 2]);
    }

    #[test]
    fn parses_bare_array_and_missing_merge_order() {
        let v = parse_entries(
            r#"[{"category":"a","package":"b","outcome":"new","version":"1.0"},
                {"category":"c","package":"d","outcome":"upgrade","version":"2.0","from_version":"1.0"}]"#,
        )
        .unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].merge_order, 0);
        assert_eq!(v[1].merge_order, 1);
        assert_eq!(v[1].from_version.as_deref(), Some("1.0"));
    }

    #[test]
    fn skips_surrounding_log_lines() {
        let v = parse_entries("some log noise\n{\"entries\":[]}\n").unwrap();
        assert!(v.is_empty());
    }

    #[test]
    fn rejects_garbage_and_bad_entries() {
        assert!(parse_entries("not json at all").is_err());
        assert!(parse_entries("{\"entries\":[{\"package\":\"x\"}]}").is_err());
        assert!(parse_entries("[1,2]").is_err());
    }
}

/// One package `emerge --depclean --pretend --json` would remove: the
/// `{"removal":[...]}` document `print_removal_json` prints
/// (`crates/portuale/src/pretend/json.rs`), one line amid the advisory
/// text and the stats block.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Removal {
    pub category: String,
    pub package: String,
    pub version: String,
    /// Slot (major part only); empty when the document omits it.
    #[serde(default)]
    pub slot: String,
}

/// Parse a depclean pretend `--json` stdout into the removal list plus
/// the `preserved` libraries. The JSON line is found by its `"removal"`
/// key so surrounding advisory text never breaks parsing (same leniency
/// as [`parse_entries`]).
pub fn parse_removal(stdout: &str) -> Result<(Vec<Removal>, Vec<String>), String> {
    let doc: serde_json::Value = serde_json::from_str(stdout.trim()).or_else(|_| {
        stdout
            .lines()
            .find(|line| line.contains("\"removal\""))
            .and_then(|line| serde_json::from_str(line.trim()).ok())
            .ok_or_else(|| "no {\"removal\": [...]} JSON found in depclean output".to_owned())
    })?;
    let map = doc
        .as_object()
        .ok_or_else(|| "depclean JSON is not an object".to_owned())?;
    let items = map
        .get("removal")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "depclean JSON has no \"removal\" array".to_owned())?;
    let removal: Vec<Removal> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            serde_json::from_value(item.clone())
                .map_err(|e| format!("invalid removal entry #{i}: {e}"))
        })
        .collect::<Result<_, _>>()?;
    let preserved: Vec<String> = match map.get("preserved") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| format!("invalid \"preserved\" list: {e}"))?,
    };
    Ok((removal, preserved))
}

#[cfg(test)]
mod removal_tests {
    use super::*;

    const DOC: &str = "{\"removal\":[{\"category\":\"sys-apps\",\"package\":\"old\",\"version\":\"1.0\",\"slot\":\"0\",\"needed_libraries\":[],\"preserve_libs\":false}],\"preserved\":[\"libfoo.so\"]}";

    #[test]
    fn parses_removal_document() {
        let (removal, preserved) = parse_removal(DOC).unwrap();
        assert_eq!(
            removal,
            vec![Removal {
                category: "sys-apps".to_owned(),
                package: "old".to_owned(),
                version: "1.0".to_owned(),
                slot: "0".to_owned(),
            }]
        );
        assert_eq!(preserved, vec!["libfoo.so"]);
    }

    #[test]
    fn skips_advisory_text_around_removal_line() {
        let out = format!(
            " * Always study the list.\n>>> Calculating removal order...\n{DOC}\nNumber to remove: 1\n"
        );
        let (removal, preserved) = parse_removal(&out).unwrap();
        assert_eq!(removal.len(), 1);
        assert_eq!(preserved, vec!["libfoo.so"]);
    }

    #[test]
    fn rejects_garbage_and_bad_removal() {
        assert!(parse_removal("not json at all").is_err());
        assert!(parse_removal("{\"entries\":[]}").is_err());
        assert!(parse_removal("{\"removal\":[{\"package\":\"x\"}]}").is_err());
    }
}

#[cfg(test)]
mod abort_tests {
    use super::abort_reason;

    #[test]
    fn abort_reason_reads_the_aborted_field() {
        assert_eq!(abort_reason(r#"{"entries":[],"aborted":null}"#), None);
        assert_eq!(abort_reason(r#"{"entries":[]}"#), None);
        assert_eq!(abort_reason("not json"), None);
        assert_eq!(
            abort_reason(r#"{"aborted":{"reason":"virtual-cycle","members":["a/b","c/d"]}}"#)
                .as_deref(),
            Some("ciclo tra virtual: a/b, c/d")
        );
    }
}
