//! Catalog pages: package page (`/packages/{cat}/{pkg}`), the `--pretend`
//! preview shared with the Discover detail panel, and the world-set helper
//! used by the Installed table.
//!
//! Read-only: every state change is a plain `POST` form against the existing
//! operations/config API (works without JS; htmx only enhances).

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::{
    extract::{Path, Query, State},
    response::Html,
};

use crate::templates::{eix_cache_error, render_html};
use crate::{AppState, api, cli, eix, pretend, validate};

/// Atoms listed in the world file (blank/`#` lines skipped).
pub(crate) fn world_set(state: &AppState) -> HashSet<String> {
    std::fs::read_to_string(&state.config.world_file)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(ToString::to_string)
        .collect()
}

/// `portuale emerge --pretend --json <atom>`: one display line per merge
/// entry (`N`/`U`/`R` as in emerge), or a human-readable reason.
pub(crate) async fn pretend_preview(state: &AppState, atom: &str) -> Result<Vec<String>, String> {
    let argv = vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        "--pretend".to_owned(),
        "--json".to_owned(),
        atom.to_owned(),
    ];
    let out = cli::run_read(&argv, api::READ_TIMEOUT_MS)
        .await
        .map_err(|e| format!("anteprima non disponibile: {e}"))?;
    if out.exit != 0 {
        return Err(format!("anteprima fallita (exit {})", out.exit));
    }
    let entries = pretend::parse_entries(&out.stdout)
        .map_err(|e| format!("output pretend illeggibile: {e}"))?;
    Ok(entries
        .into_iter()
        // Only what would change: the full graph is mostly `already_installed`.
        .filter(|e| e.outcome != "already_installed")
        .map(|e| match (e.outcome.as_str(), e.from_version) {
            ("upgrade", Some(from)) => {
                format!("U  {}/{}  {} → {}", e.category, e.package, from, e.version)
            }
            ("new", _) => format!("N  {}/{}-{}", e.category, e.package, e.version),
            ("rebuild" | "reinstall", _) => {
                format!("R  {}/{}-{}", e.category, e.package, e.version)
            }
            (other, _) => format!("{other}  {}/{}-{}", e.category, e.package, e.version),
        })
        .collect())
}

/// Status of a version's keyword string for this host's arch (`amd64`):
/// `(css class suffix, label)`.
fn keyword_status(keywords: &str) -> (&'static str, &'static str) {
    let has = |k: &str| keywords.split_whitespace().any(|w| w == k);
    if has("amd64") {
        ("st", "stabile")
    } else if has("~amd64") {
        ("te", "~testing")
    } else if has("-amd64") || has("-*") {
        ("ma", "escluso")
    } else {
        ("none", "non keyword")
    }
}

struct VerRow {
    version: String,
    slot: String,
    repo: String,
    keywords: String,
    kw_class: &'static str,
    kw_label: &'static str,
    masked: bool,
    installed: bool,
}

struct UseFlag {
    name: String,
    off: bool,
}

#[derive(Template)]
#[template(path = "package.html")]
struct PackagePage {
    title: String,
    active: &'static str,
    cat: String,
    pkg: String,
    cp: String,
    has_error: bool,
    error: String,
    description: String,
    homepage: String,
    license: String,
    installed: String,
    best: String,
    in_world: bool,
    versions: Vec<VerRow>,
    use_flags: Vec<UseFlag>,
    use_input: String,
    use_cmd: String,
    use_error: String,
    has_preview: bool,
    preview: Vec<String>,
    preview_error: String,
}

/// `package.use` flag tokens only: no whitespace tricks, no options.
fn valid_flag(token: &str) -> bool {
    let name = token.strip_prefix('-').unwrap_or(token);
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '@' | '.'))
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
}

/// `sestante euse -E <on> -D <off> -p <cp>` for the requested flag edit.
fn euse_command(cp: &str, tokens: &[&str]) -> String {
    let on: Vec<&str> = tokens
        .iter()
        .copied()
        .filter(|t| !t.starts_with('-'))
        .collect();
    let off: Vec<&str> = tokens.iter().filter_map(|t| t.strip_prefix('-')).collect();
    let mut parts = Vec::new();
    if !on.is_empty() {
        parts.push(format!("sestante euse -E {} -p {cp}", on.join(" ")));
    }
    if !off.is_empty() {
        parts.push(format!("sestante euse -D {} -p {cp}", off.join(" ")));
    }
    parts.join(" && ")
}

pub(crate) async fn package_page(
    State(state): State<AppState>,
    Path((cat, pkg)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let cp = format!("{cat}/{pkg}");
    let use_input = params.get("use").cloned().unwrap_or_default();
    let tokens: Vec<&str> = use_input.split_whitespace().collect();
    let (use_cmd, use_error) = if tokens.iter().all(|t| valid_flag(t)) {
        (euse_command(&cp, &tokens), String::new())
    } else {
        (String::new(), "flag non valida".to_owned())
    };
    let mut page = PackagePage {
        title: cp.clone(),
        active: "discover",
        cat,
        pkg,
        cp: cp.clone(),
        has_error: false,
        error: String::new(),
        description: String::new(),
        homepage: String::new(),
        license: String::new(),
        installed: String::new(),
        best: String::new(),
        in_world: world_set(&state).contains(&cp),
        versions: Vec::new(),
        use_flags: Vec::new(),
        use_input,
        use_cmd,
        use_error,
        has_preview: false,
        preview: Vec::new(),
        preview_error: String::new(),
    };
    // Current `package.use` lines for this atom (read-only view).
    if let Ok(lines) = api::read_config_lines(&state.config.use_file, Some(&cp)) {
        for line in lines {
            let mut it = line.split_whitespace();
            if it.next() == Some(cp.as_str()) {
                page.use_flags.extend(it.map(|f| UseFlag {
                    name: f.trim_start_matches('-').to_owned(),
                    off: f.starts_with('-'),
                }));
            }
        }
    }
    match load_versions(&state, &cp).await {
        Ok((d, versions)) => {
            page.description = d.description.unwrap_or_default();
            page.homepage = d.homepage.unwrap_or_default();
            page.license = d.license.unwrap_or_default();
            page.installed = d.installed_version.clone().unwrap_or_default();
            page.best = versions
                .iter()
                .rev()
                .find(|v| !v.masked)
                .map(|v| v.version.clone())
                .unwrap_or_default();
            page.versions = versions
                .into_iter()
                .map(|v| VerRow {
                    kw_class: keyword_status(&v.keywords).0,
                    kw_label: keyword_status(&v.keywords).1,
                    installed: d.installed_version.as_deref() == Some(v.version.as_str()),
                    version: v.version,
                    slot: v.slot,
                    repo: v.repo,
                    keywords: v.keywords,
                    masked: v.masked,
                })
                .collect();
            match pretend_preview(&state, &cp).await {
                Ok(lines) => {
                    page.has_preview = true;
                    page.preview = lines;
                }
                Err(e) => page.preview_error = e,
            }
        }
        Err(e) => {
            page.has_error = true;
            page.error = e;
        }
    }
    Html(render_html(page))
}

async fn load_versions(
    state: &AppState,
    cp: &str,
) -> Result<(eix::Detail, Vec<eix::VersionInfo>), String> {
    validate::validate_atom(cp)?;
    if let Some(err) = eix_cache_error(state) {
        return Err(err);
    }
    // Same pinned argv as `api::detail`.
    let argv = crate::eix::exact_argv(&state.config.sestante_bin, cp);
    let out = cli::run_read(&argv, api::READ_TIMEOUT_MS)
        .await
        .map_err(|e| format!("backend non disponibile: {e}"))?;
    if out.exit != 0 {
        return Err(format!("eix fallito (exit {})", out.exit));
    }
    let detail = eix::parse_detail(&out.stdout, cp)?;
    let versions = eix::parse_versions(&out.stdout)?;
    Ok((detail, versions))
}
