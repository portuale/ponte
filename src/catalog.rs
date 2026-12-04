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
    let result = state
        .cache
        .lookup_fresh("preview", &preview_argv(state, atom), api::READ_TIMEOUT_MS)
        .await;
    preview_lines(result)
}

/// Like [`pretend_preview`] for the detail panel: waits at most `wait`,
/// then hands back the [`crate::cache::View`] of the running computation so
/// the panel can show the progress (backlog P23).
pub(crate) async fn pretend_preview_ready(
    state: &AppState,
    atom: &str,
    wait: std::time::Duration,
) -> Result<Result<Vec<String>, String>, crate::cache::View> {
    state
        .cache
        .lookup_ready(
            "preview",
            &preview_argv(state, atom),
            api::READ_TIMEOUT_MS,
            wait,
        )
        .await
        .map(preview_lines)
}

fn preview_argv(state: &AppState, atom: &str) -> Vec<String> {
    vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        "--pretend".to_owned(),
        "--json".to_owned(),
        atom.to_owned(),
    ]
}

fn preview_lines(result: crate::cache::ReadResult) -> Result<Vec<String>, String> {
    let out = result.map_err(|e| format!("anteprima non disponibile: {e}"))?;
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

/// Keyword acceptance of this host, read once per process: `ARCH` of the
/// profile (falls back to the kernel machine name mapped to Gentoo's arch
/// names) and whether `ACCEPT_KEYWORDS` lists `~ARCH`. When
/// `ACCEPT_KEYWORDS` cannot be read only stable keywords count.
pub(crate) async fn host_accept(state: &AppState) -> eix::Accept {
    static ACCEPT: std::sync::OnceLock<eix::Accept> = std::sync::OnceLock::new();
    if let Some(a) = ACCEPT.get() {
        return a.clone();
    }
    let envvar = |name: &str| {
        let argv = vec![
            state.config.portuale_bin.clone(),
            "portageq".to_owned(),
            "envvar".to_owned(),
            name.to_owned(),
        ];
        async move {
            match cli::run_read(&argv, api::READ_TIMEOUT_MS).await {
                Ok(out) if out.exit == 0 => Some(out.stdout.trim().to_owned()),
                _ => None,
            }
        }
    };
    let arch = envvar("ARCH")
        .await
        .filter(|a| !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or_else(|| arch_from_machine(std::env::consts::ARCH).to_owned());
    let tilde = format!("~{arch}");
    let testing = envvar("ACCEPT_KEYWORDS")
        .await
        .is_some_and(|k| k.split_whitespace().any(|w| w == tilde));
    ACCEPT.get_or_init(|| eix::Accept { arch, testing }).clone()
}

/// Everything the «Aggiornabile» badge needs besides the eix data (backlog
/// P25), gathered once per request: host keywords, the per-package rule
/// files and, only if already cached and fresh, the default update plan.
pub(crate) struct Annotator {
    accept: eix::Accept,
    rules: crate::pkgrules::PkgRules,
    plan: Option<crate::pretend::PlanIndex>,
}

impl Annotator {
    pub(crate) async fn load(state: &AppState) -> Self {
        let accept = host_accept(state).await;
        let cfg = &state.config;
        let lines = |path: &std::path::Path| {
            crate::pages_ops::read_package_lines_max(path, usize::MAX)
                .0
                .into_iter()
                .map(|(_, line)| line)
                .collect::<Vec<_>>()
        };
        let rules = crate::pkgrules::PkgRules::from_lines(
            &lines(&cfg.keywords_file),
            &lines(&cfg.unmask_file),
            &lines(&cfg.mask_file),
        );
        Annotator {
            accept,
            rules,
            plan: crate::pages_ops::fresh_plan_index(state),
        }
    }

    pub(crate) fn items(&self, items: &mut [eix::SearchItem]) {
        for i in items {
            i.annotate(&self.accept, &self.rules, self.plan.as_ref());
        }
    }

    pub(crate) fn detail(&self, d: &mut eix::Detail) {
        d.annotate(&self.accept, &self.rules, self.plan.as_ref());
    }

    pub(crate) fn arch(&self) -> &str {
        &self.accept.arch
    }
}

/// Rust/kernel machine name → Gentoo keyword arch.
fn arch_from_machine(machine: &str) -> &str {
    match machine {
        "x86_64" => "amd64",
        "x86" | "i686" | "i586" => "x86",
        "aarch64" => "arm64",
        "powerpc64" => "ppc64",
        "powerpc" => "ppc",
        "riscv64" => "riscv",
        "loongarch64" => "loong",
        "s390x" => "s390",
        "sparc64" => "sparc",
        other => other,
    }
}

/// Status of a version's keyword string for `arch`:
/// `(css class suffix, label)`. `*`/`~*` (any arch) count like the arch.
pub(crate) fn keyword_status(keywords: &str, arch: &str) -> (&'static str, &'static str) {
    let has = |k: &str| keywords.split_whitespace().any(|w| w == k);
    if has(arch) || has("*") {
        ("st", "stabile")
    } else if has(&format!("~{arch}")) || has("~*") {
        ("te", "~testing")
    } else if has(&format!("-{arch}")) || has("-*") {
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
    /// Set for this package in `package.use`.
    pinned: bool,
}

/// `sestante equery uses <cp>` output: one `+flag` / `-flag` per line
/// (final setting). Other lines are ignored.
fn parse_equery_uses(stdout: &str) -> Vec<(String, bool)> {
    stdout
        .lines()
        .map(str::trim)
        .filter_map(|l| {
            let (off, name) = match l.as_bytes().first()? {
                b'+' => (false, &l[1..]),
                b'-' => (true, &l[1..]),
                _ => return None,
            };
            valid_flag(name).then(|| (name.to_owned(), off))
        })
        .collect()
}

/// Effective USE flags of `cp` from `sestante equery uses`.
async fn effective_uses(state: &AppState, cp: &str) -> Result<Vec<(String, bool)>, String> {
    let argv = vec![
        state.config.sestante_bin.clone(),
        "equery".to_owned(),
        "uses".to_owned(),
        cp.to_owned(),
    ];
    let out = cli::run_read(&argv, api::READ_TIMEOUT_MS)
        .await
        .map_err(|e| format!("flag effettive non disponibili: {e}"))?;
    if out.exit != 0 {
        return Err(format!("equery uses fallito (exit {})", out.exit));
    }
    Ok(parse_equery_uses(&out.stdout))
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
    /// `title` of the "Aggiornabile" badge; empty when not upgradable.
    upgrade_title: String,
    in_world: bool,
    versions: Vec<VerRow>,
    arch: String,
    use_flags: Vec<UseFlag>,
    /// Empty when `use_flags` holds the effective list; else why only the
    /// `package.use` settings are shown.
    use_note: String,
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
        upgrade_title: String::new(),
        in_world: world_set(&state).contains(&cp),
        versions: Vec::new(),
        arch: String::new(),
        use_flags: Vec::new(),
        use_note: String::new(),
        use_input,
        use_cmd,
        use_error,
        has_preview: false,
        preview: Vec::new(),
        preview_error: String::new(),
    };
    // Current `package.use` settings for this atom.
    let mut pinned: Vec<(String, bool)> = Vec::new();
    if let Ok(lines) = api::read_config_lines(&state.config.use_file, Some(&cp)) {
        for line in lines {
            let mut it = line.split_whitespace();
            if it.next() == Some(cp.as_str()) {
                pinned
                    .extend(it.map(|f| (f.trim_start_matches('-').to_owned(), f.starts_with('-'))));
            }
        }
    }
    let is_pinned = |name: &str| pinned.iter().any(|(n, _)| n == name);
    match effective_uses(&state, &cp).await {
        Ok(flags) if !flags.is_empty() => {
            page.use_flags = flags
                .into_iter()
                .map(|(name, off)| UseFlag {
                    pinned: is_pinned(&name),
                    name,
                    off,
                })
                .collect();
        }
        res => {
            page.use_note = match res {
                Err(e) => e,
                Ok(_) => "il pacchetto non ha flag USE".to_owned(),
            };
            page.use_flags = pinned
                .iter()
                .map(|(name, off)| UseFlag {
                    name: name.clone(),
                    off: *off,
                    pinned: true,
                })
                .collect();
        }
    }
    let annot = Annotator::load(&state).await;
    match load_versions(&state, &cp).await {
        Ok((mut d, versions)) => {
            annot.detail(&mut d);
            page.upgrade_title = eix::upgrade_title(&d.upgrades, d.in_plan);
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
            let arch = annot.arch();
            page.arch = arch.to_owned();
            page.versions = versions
                .into_iter()
                .map(|v| VerRow {
                    kw_class: keyword_status(&v.keywords, arch).0,
                    kw_label: keyword_status(&v.keywords, arch).1,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_status_follows_the_host_arch() {
        assert_eq!(keyword_status("amd64 ~arm64", "arm64").1, "~testing");
        assert_eq!(keyword_status("amd64 ~arm64", "amd64").1, "stabile");
        assert_eq!(keyword_status("-* ~arm64", "amd64").1, "escluso");
        assert_eq!(keyword_status("-arm64 amd64", "arm64").1, "escluso");
        assert_eq!(keyword_status("*", "ppc64").1, "stabile");
        assert_eq!(keyword_status("~*", "riscv").1, "~testing");
        assert_eq!(keyword_status("x86", "amd64").1, "non keyword");
        assert_eq!(arch_from_machine("aarch64"), "arm64");
    }

    #[test]
    fn parses_equery_uses_lines() {
        let out = "+net\n-nls\n!!! noise\n\n+python_targets_python3_14\n-\n";
        assert_eq!(
            parse_equery_uses(out),
            vec![
                ("net".to_owned(), false),
                ("nls".to_owned(), true),
                ("python_targets_python3_14".to_owned(), false),
            ]
        );
    }
}
