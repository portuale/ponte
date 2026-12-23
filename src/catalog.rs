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

use crate::templates::{PendingKind, eix_cache_error, pending_html, render_html, url_encode};
use crate::{AppState, api, eix, pretend, validate};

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
/// entry (`N`/`U`/`R` as in emerge), or a human-readable reason; waits at
/// most `wait`, then hands back the [`crate::cache::View`] of the running
/// computation so the page can show the progress (backlog P23).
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

/// Cache namespace of the `eix --exact` reads behind the detail panel and
/// the package page (one slot per package, see `cache::MAX_SLOTS`).
pub(crate) const EXACT_NS: &str = "exact";

/// `sestante eix --json --exact <cp>` through the read cache, waiting at
/// most `wait` for a fresh value (the detail panel shows "calcolo in
/// corso" past that). Same pinned argv as `api::detail`.
pub(crate) async fn exact_ready(
    state: &AppState,
    cp: &str,
    wait: std::time::Duration,
) -> Result<crate::cache::ReadResult, crate::cache::View> {
    let argv = eix::exact_argv(&state.config.sestante_bin, cp);
    state
        .cache
        .lookup_ready(EXACT_NS, &argv, api::READ_TIMEOUT_MS, wait)
        .await
}

/// [`exact_ready`] for the package page, which waits for the fresh value.
async fn exact_fresh(state: &AppState, cp: &str) -> crate::cache::ReadResult {
    let argv = eix::exact_argv(&state.config.sestante_bin, cp);
    state
        .cache
        .lookup_fresh(EXACT_NS, &argv, api::READ_TIMEOUT_MS)
        .await
}

/// How the preview is laid out: a section of the package page, or the
/// `cmdbox` of the Discover detail panel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewStyle {
    Page,
    Box,
}

#[derive(Template)]
#[template(path = "package_preview.html")]
struct PreviewTpl {
    boxed: bool,
    has_preview: bool,
    preview: Vec<String>,
    preview_error: String,
}

/// The `emerge --pretend` preview of `cp` for a page or panel: the preview
/// itself when it is ready (or cached) within `wait`, else the "calcolo in
/// corso" block polling `/fragments/package-preview/<cat>/<pkg>`, which
/// replaces only that block (backlog P26).
pub(crate) async fn render_preview(
    state: &AppState,
    cp: &str,
    style: PreviewStyle,
    wait: std::time::Duration,
) -> String {
    let boxed = style == PreviewStyle::Box;
    match pretend_preview_ready(state, cp, wait).await {
        Ok(res) => {
            let (has_preview, preview, preview_error) = match res {
                Ok(lines) => (true, lines, String::new()),
                Err(e) => (false, Vec::new(), e),
            };
            render_html(PreviewTpl {
                boxed,
                has_preview,
                preview,
                preview_error,
            })
        }
        Err(view) => {
            let (cat, pkg) = cp.split_once('/').unwrap_or((cp, ""));
            let url = format!(
                "/fragments/package-preview/{}/{}{}",
                url_encode(cat),
                url_encode(pkg),
                if boxed { "?v=box" } else { "" }
            );
            pending_html(&view, url, PendingKind::Block)
        }
    }
}

/// `GET /fragments/package-preview/{cat}/{pkg}[?v=box]`: the preview block
/// alone, polled while it computes.
pub(crate) async fn package_preview(
    State(state): State<AppState>,
    Path((cat, pkg)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let cp = format!("{cat}/{pkg}");
    let style = if params.get("v").is_some_and(|v| v == "box") {
        PreviewStyle::Box
    } else {
        PreviewStyle::Page
    };
    if let Err(e) = validate::validate_atom(&cp) {
        return Html(render_html(PreviewTpl {
            boxed: style == PreviewStyle::Box,
            has_preview: false,
            preview: Vec::new(),
            preview_error: e,
        }));
    }
    Html(render_preview(&state, &cp, style, crate::pages_ops::PLAN_WAIT).await)
}

fn preview_argv(state: &AppState, atom: &str) -> Vec<String> {
    state.for_agent_parity(vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        "--pretend".to_owned(),
        "--json".to_owned(),
        atom.to_owned(),
    ])
}

fn preview_lines(result: crate::cache::ReadResult) -> Result<Vec<String>, String> {
    let out = result.map_err(|e| crate::i18n::tf("anteprima non disponibile: {0}", &[&e]))?;
    if out.exit != 0 {
        return Err(crate::i18n::tf(
            "anteprima fallita (exit {0})",
            &[&out.exit],
        ));
    }
    let entries = pretend::parse_entries(&out.stdout)
        .map_err(|e| crate::i18n::tf("output pretend illeggibile: {0}", &[&e]))?;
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

/// Namespace of `portageq envvar` reads (`host_accept`). They depend only
/// on make.conf and the profile chain, which the cache watcher observes
/// (`cache::config_roots`, `dynamic_config_roots`), so a change drops them
/// (backlog P32).
pub(crate) const HOSTENV_NS: &str = "hostenv";

/// Namespace of `sestante equery uses <cp>` (one slot per package, cheap).
pub(crate) const USES_NS: &str = "uses";

/// Keyword acceptance of this host, through the read cache: `ARCH` of the
/// profile (falls back to the kernel machine name mapped to Gentoo's arch
/// names) and whether `ACCEPT_KEYWORDS` lists `~ARCH`. When
/// `ACCEPT_KEYWORDS` cannot be read only stable keywords count. A failed
/// `portageq` is not reused: it is retried on the next call.
pub(crate) async fn host_accept(state: &AppState) -> eix::Accept {
    let envvar = |name: &str| {
        let argv = vec![
            state.config.portuale_bin.clone(),
            "portageq".to_owned(),
            "envvar".to_owned(),
            name.to_owned(),
        ];
        async move {
            match state
                .cache
                .lookup_fresh(HOSTENV_NS, &argv, api::READ_TIMEOUT_MS)
                .await
            {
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
    eix::Accept { arch, testing }
}

/// Everything the «Aggiornabile» badge needs besides the eix data (backlog
/// P25), gathered once per request: host keywords, the per-package rule
/// files and, only if already cached and fresh, the default update plan.
pub(crate) struct Annotator {
    accept: eix::Accept,
    rules: crate::pkgrules::PkgRules,
    plan: Option<std::sync::Arc<crate::pretend::PlanIndex>>,
}

impl Annotator {
    pub(crate) async fn load(state: &AppState) -> Self {
        let accept = host_accept(state).await;
        let cfg = &state.config;
        let lines = |path: &std::path::Path| crate::pkgrules::read_rule_lines(path);
        let env_kw =
            crate::pkgrules::package_env_keywords(&cfg.package_env_file, &cfg.env_dir, &accept);
        let rules = crate::pkgrules::PkgRules::from_lines(
            &lines(&cfg.keywords_file),
            &lines(&cfg.unmask_file),
            &lines(&cfg.mask_file),
        )
        .with_env_keywords(&env_kw);
        Annotator {
            accept,
            rules,
            plan: crate::pages_ops::fresh_plan_index(state),
        }
    }

    pub(crate) fn items(&self, items: &mut [eix::SearchItem]) {
        for i in items {
            i.annotate(&self.accept, &self.rules, self.plan.as_deref());
        }
    }

    pub(crate) fn detail(&self, d: &mut eix::Detail) {
        d.annotate(&self.accept, &self.rules, self.plan.as_deref());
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
pub(crate) fn keyword_status(keywords: &str, arch: &str) -> (&'static str, String) {
    let has = |k: &str| keywords.split_whitespace().any(|w| w == k);
    if has(arch) || has("*") {
        ("st", crate::i18n::t("stabile"))
    } else if has(&format!("~{arch}")) || has("~*") {
        ("te", crate::i18n::t("~testing"))
    } else if has(&format!("-{arch}")) || has("-*") {
        ("ma", crate::i18n::t("escluso"))
    } else {
        ("none", crate::i18n::t("non keyword"))
    }
}

struct VerRow {
    version: String,
    slot: String,
    repo: String,
    keywords: String,
    kw_class: &'static str,
    kw_label: String,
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
    let out = state
        .cache
        .lookup_fresh(USES_NS, &argv, api::READ_TIMEOUT_MS)
        .await
        .map_err(|e| crate::i18n::tf("flag effettive non disponibili: {0}", &[&e]))?;
    if out.exit != 0 {
        return Err(crate::i18n::tf(
            "equery uses fallito (exit {0})",
            &[&out.exit],
        ));
    }
    Ok(parse_equery_uses(&out.stdout))
}

/// Un client registrato per il blocco «Installa su…» delle pagine del
/// pacchetto: solo ciò che il modulo mostra (nome e host).
pub(crate) struct InstallOnClient {
    pub name: String,
    pub host: String,
}

/// Client registrati per il modulo `POST /batches` delle pagine del
/// pacchetto (vuoto quando non ce n'è: la pagina resta identica).
pub(crate) fn install_on_clients(state: &AppState) -> Vec<InstallOnClient> {
    state
        .clients
        .list()
        .into_iter()
        .map(|c| InstallOnClient {
            name: c.name,
            host: c.host,
        })
        .collect()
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
    /// The agent is there: the edit can be applied with `euse`.
    has_agent: bool,
    /// Preview block (or its "calcolo in corso" placeholder), rendered HTML.
    preview_html: String,
    /// Client registrati per il blocco «Installa su…» (vuoto = nessun blocco,
    /// la pagina resta identica).
    install_on: Vec<InstallOnClient>,
    /// `content` of the no-JS `<meta http-equiv="refresh">`, or empty.
    refresh: String,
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
        (String::new(), crate::i18n::t("flag non valida"))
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
        has_agent: crate::maintenance::has_agent(&state),
        preview_html: String::new(),
        install_on: install_on_clients(&state),
        refresh: String::new(),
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
                Ok(_) => crate::i18n::t("il pacchetto non ha flag USE"),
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
            // Short wait: a cached value is inlined, a slow one is polled
            // by its own fragment instead of holding the page back.
            page.preview_html =
                render_preview(&state, &cp, PreviewStyle::Page, PREVIEW_PAGE_WAIT).await;
        }
        Err(e) => {
            page.has_error = true;
            page.error = e;
        }
    }
    page.refresh = crate::templates::refresh_content(
        &format!("/packages/{}", page.cp),
        &params,
        crate::templates::is_pending(&page.preview_html),
    );
    Html(render_html(page))
}

/// How long the package page waits for the preview before leaving it to
/// its own polling fragment.
const PREVIEW_PAGE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

async fn load_versions(
    state: &AppState,
    cp: &str,
) -> Result<(eix::Detail, Vec<eix::VersionInfo>), String> {
    validate::validate_atom(cp)?;
    if let Some(err) = eix_cache_error(state) {
        return Err(err);
    }
    let out = exact_fresh(state, cp)
        .await
        .map_err(|e| crate::i18n::tf("backend non disponibile: {0}", &[&e]))?;
    if out.exit != 0 {
        return Err(crate::i18n::tf("eix fallito (exit {0})", &[&out.exit]));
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
