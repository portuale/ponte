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
}

/// Parse pretend `--json` stdout into entries, preserving `merge_order`.
///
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
