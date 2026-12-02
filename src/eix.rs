//! Parser for `sestante eix --json` output plus the search `limit` clamp.
//!
//! Verified against the real CLI: `crates/sestante/src/applets/eix.rs`
//! (`--json` selects `Output::Json` in `common.rs`, one JSON object per
//! line from `package_json`: `category`/`name`/`description`/`homepage`/
//! `licenses`/`versions[]`/`installed[]`). Unknown extra keys are ignored
//! so new eix fields never break parsing.

use serde::{Deserialize, Serialize};

/// One search hit served by `GET /api/v1/packages/search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchItem {
    pub category: String,
    pub package: String,
    #[serde(default)]
    pub versions: Vec<String>,
    #[serde(default)]
    pub installed: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
}

/// Detail served by `GET /api/v1/packages/{cat}/{pkg}`: the subset of the
/// eix `--exact` hit the UI needs. `installed_version` is the first
/// installed version, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detail {
    pub cp: String,
    #[serde(default)]
    pub available_versions: Vec<String>,
    #[serde(default)]
    pub installed_version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EixVersion {
    #[serde(default)]
    version: String,
    #[serde(default)]
    slot: String,
    #[serde(default)]
    keywords: String,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    masked: bool,
}

#[derive(Debug, Deserialize)]
struct EixInstalled {
    #[serde(default)]
    version: String,
}

/// Raw eix `--json` line (`package_json` in `eix.rs`).
#[derive(Debug, Deserialize)]
struct RawHit {
    category: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    licenses: Option<String>,
    #[serde(default)]
    versions: Vec<EixVersion>,
    #[serde(default)]
    installed: Vec<EixInstalled>,
}

fn hit_item(raw: RawHit) -> SearchItem {
    SearchItem {
        category: raw.category,
        package: raw.name,
        versions: raw.versions.into_iter().map(|v| v.version).collect(),
        installed: raw.installed.into_iter().map(|v| v.version).collect(),
        description: raw.description.filter(|s| !s.is_empty()),
        homepage: raw.homepage.filter(|s| !s.is_empty()),
    }
}

/// Parse `sestante eix --json` stdout: one JSON object per line, blank
/// lines skipped. A non-empty unparseable line is an error.
pub fn parse_search(stdout: &str) -> Result<Vec<SearchItem>, String> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<RawHit>(line)
                .map(hit_item)
                .map_err(|e| format!("invalid eix --json line: {e}"))
        })
        .collect()
}

/// Parse the first hit of `sestante eix --json --exact <cp>` stdout into
/// a [`Detail`]; empty output means the package was not found.
pub fn parse_detail(stdout: &str, cp: &str) -> Result<Detail, String> {
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| format!("package not found: {cp}"))?;
    let raw: RawHit =
        serde_json::from_str(line).map_err(|e| format!("invalid eix --json line: {e}"))?;
    Ok(Detail {
        cp: cp.to_owned(),
        available_versions: raw.versions.into_iter().map(|v| v.version).collect(),
        installed_version: raw.installed.into_iter().next().map(|v| v.version),
        description: raw.description.filter(|s| !s.is_empty()),
        homepage: raw.homepage.filter(|s| !s.is_empty()),
        license: raw.licenses.filter(|s| !s.is_empty()),
    })
}

/// One available version with the per-version eix fields the package page
/// shows (slot, keywords, repo, masked); missing fields stay empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionInfo {
    pub version: String,
    pub slot: String,
    pub keywords: String,
    pub repo: String,
    pub masked: bool,
}

/// Per-version detail of the first hit of `sestante eix --json --exact`.
pub fn parse_versions(stdout: &str) -> Result<Vec<VersionInfo>, String> {
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| "package not found".to_owned())?;
    let raw: RawHit =
        serde_json::from_str(line).map_err(|e| format!("invalid eix --json line: {e}"))?;
    Ok(raw
        .versions
        .into_iter()
        .map(|v| VersionInfo {
            version: v.version,
            slot: v.slot,
            keywords: v.keywords,
            repo: v.repo,
            masked: v.masked,
        })
        .collect())
}

/// Clamp the `limit` query param: default 50, pinned to `1..=200`.
/// Missing or unparseable values fall back to the default (never 400).
pub fn clamp_limit(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200)
}

/// argv for an exact `category/package` lookup. sestante's eix does not match
/// `--exact cat/pkg` (exit 1, "No matches found"); it needs `--category cat`
/// plus the bare package name. `cp` must already be validated.
pub fn exact_argv(sestante_bin: &str, cp: &str) -> Vec<String> {
    let (cat, pkg) = cp.split_once('/').unwrap_or(("", cp));
    let mut argv = vec![
        sestante_bin.to_owned(),
        "eix".to_owned(),
        "--json".to_owned(),
    ];
    if !cat.is_empty() {
        argv.push("--category".to_owned());
        argv.push(cat.to_owned());
    }
    argv.push("--exact".to_owned());
    argv.push(pkg.to_owned());
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = r#"{"category":"app-shells","name":"bash","description":"Bourne-Again SHell","homepage":"https://gnu.org","licenses":"GPL-3","versions":[{"version":"5.2","slot":"0","keywords":"amd64","eapi":"8","repo":"gentoo","masked":false}],"installed":[{"version":"5.2","slot":"0"}]}"#;

    #[test]
    fn parses_search_hit() {
        let v = parse_search(LINE).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].category, "app-shells");
        assert_eq!(v[0].package, "bash");
        assert_eq!(v[0].versions, vec!["5.2"]);
        assert_eq!(v[0].installed, vec!["5.2"]);
        assert_eq!(v[0].description.as_deref(), Some("Bourne-Again SHell"));
    }

    #[test]
    fn skips_blank_lines_and_rejects_garbage() {
        assert!(parse_search("\n  \n").unwrap().is_empty());
        assert!(parse_search("not json").is_err());
        assert!(parse_search("{\"category\":\"a\"}").is_err());
    }

    #[test]
    fn parses_detail_and_not_found() {
        let d = parse_detail(LINE, "app-shells/bash").unwrap();
        assert_eq!(d.cp, "app-shells/bash");
        assert_eq!(d.available_versions, vec!["5.2"]);
        assert_eq!(d.installed_version.as_deref(), Some("5.2"));
        assert_eq!(d.license.as_deref(), Some("GPL-3"));
        assert!(parse_detail("  \n", "a/b").is_err());
    }

    #[test]
    fn clamps_limit() {
        assert_eq!(clamp_limit(None), 50);
        assert_eq!(clamp_limit(Some("nope")), 50);
        assert_eq!(clamp_limit(Some("0")), 1);
        assert_eq!(clamp_limit(Some("10")), 10);
        assert_eq!(clamp_limit(Some("1000000")), 200);
    }

    #[test]
    fn exact_argv_splits_category() {
        assert_eq!(
            exact_argv("sestante", "sys-apps/portage"),
            [
                "sestante",
                "eix",
                "--json",
                "--category",
                "sys-apps",
                "--exact",
                "portage"
            ]
        );
    }
}
