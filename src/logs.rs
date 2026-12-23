//! `/logs`: read-only Portage log browser (elog messages, build logs,
//! emerge history) plus its JSON API.
//!
//! Nothing from the browser is ever used as a path or argv element
//! without validation: elog entries are addressed by `cpv` + date and
//! resolved to a file only from components that passed strict allowlists
//! *and* exist in the real directory listing; build logs are addressed by
//! an exact name taken from the listing. The elog listing comes from
//! `sestante elogv --json` (one parse per request, no cache: see `load_elog`).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};

use askama::Template;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    AppState,
    ansi::{ansi_to_html, escape_html, strip_ansi},
    api, cli,
    templates::render_html,
    tools,
};

/// Elog entries per page.
pub const PER_PAGE: usize = 100;
/// Lines shown by default for a build log.
pub const TAIL_LINES: usize = 400;
/// Bytes of a build log read/shown at most.
pub const VIEW_CAP: usize = 1024 * 1024;
/// Matching lines shown for a build-log text search.
const MAX_MATCH_LINES: usize = 2000;
/// Largest elog file read.
const ELOG_CAP: usize = 256 * 1024;
const MAX_QUERY_LEN: usize = 64;
/// Slots of the `qlop` cache ([`LogCache`]); the least recently used goes.
pub const LOG_CACHE_SLOTS: usize = 16;

// ------------------------------------------------------------------ qlop cache

/// What `stat` says about the file a command reads: device, inode, size and
/// mtime (ns). A different value means different contents (append, rotation,
/// replacement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileFp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_ns: i128,
}

impl FileFp {
    /// Follows symlinks (`/var/log/emerge.log` often is one); `None` when
    /// the file cannot be stat-ed, and then nothing is cached.
    fn of(path: &FsPath) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        Some(Self {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            mtime_ns: i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
        })
    }
}

#[derive(Debug)]
struct LogSlot {
    argv: Vec<String>,
    fp: FileFp,
    out: cli::Output,
    used: u64,
}

#[derive(Debug, Default)]
struct LogSlots {
    slots: Vec<LogSlot>,
    clock: u64,
}

/// Cache of the `sestante qlop` reads of the Emerge tab, with its own
/// validation: the fingerprint of `emerge.log` (the only file those runs
/// read), checked with one `stat` at every request, never through the
/// global watcher. A value is served only if the file is exactly as it was
/// when the value was computed, so it is never older than the file.
/// Bounded by [`LOG_CACHE_SLOTS`], least recently used evicted.
#[derive(Debug, Clone, Default)]
pub struct LogCache {
    inner: Arc<Mutex<LogSlots>>,
}

impl LogCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, argv: &[String], fp: FileFp) -> Option<cli::Output> {
        let mut st = self.inner.lock().expect("log cache lock");
        st.clock += 1;
        let clock = st.clock;
        let slot = st.slots.iter_mut().find(|s| s.argv == argv && s.fp == fp)?;
        slot.used = clock;
        Some(slot.out.clone())
    }

    fn put(&self, argv: &[String], fp: FileFp, out: &cli::Output) {
        let mut st = self.inner.lock().expect("log cache lock");
        st.clock += 1;
        let clock = st.clock;
        // The same argv with an older fingerprint is obsolete.
        st.slots.retain(|s| s.argv != argv);
        if st.slots.len() >= LOG_CACHE_SLOTS
            && let Some(i) = (0..st.slots.len()).min_by_key(|&i| st.slots[i].used)
        {
            st.slots.swap_remove(i);
        }
        st.slots.push(LogSlot {
            argv: argv.to_vec(),
            fp,
            out: out.clone(),
            used: clock,
        });
    }

    /// Run `argv` through the cache, keyed on it plus the fingerprint of
    /// `file`. The fingerprint is taken *before* the run: if the file
    /// changes meanwhile, the next request sees another one and recomputes.
    /// Failures (spawn, timeout, non-zero exit) and unreadable `file` are
    /// never cached.
    pub async fn run(
        &self,
        argv: &[String],
        file: &FsPath,
        timeout_ms: u64,
    ) -> Result<cli::Output, cli::CliError> {
        let Some(fp) = FileFp::of(file) else {
            return cli::run_read(argv, timeout_ms).await;
        };
        if let Some(out) = self.get(argv, fp) {
            return Ok(out);
        }
        let out = cli::run_read(argv, timeout_ms).await?;
        if out.exit == 0 {
            self.put(argv, fp, &out);
        }
        Ok(out)
    }

    /// Slots in use (tests).
    pub fn len(&self) -> usize {
        self.inner.lock().expect("log cache lock").slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The `emerge.log` that `sestante qlop` reads: `<ROOT>/var/log/emerge.log`,
/// `ROOT` taken from the environment exactly as sestante does (ponte passes
/// no `--root`).
fn emerge_log_path() -> PathBuf {
    let root = std::env::var_os("ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    root.join("var/log/emerge.log")
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/logs", get(logs_page))
        .route("/logs/elog", get(elog_view))
        .route("/logs/build", get(build_view))
        .route(
            "/api/v1/logs/elog",
            get(api_elog).layer(axum::middleware::from_fn(api::italian_api)),
        )
        .route(
            "/api/v1/logs/build",
            get(api_build).layer(axum::middleware::from_fn(api::italian_api)),
        )
}

// ---------------------------------------------------------------- validators

/// Elog level filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    All,
    Warn,
    Error,
    Qa,
}

impl Level {
    /// Empty means `all`; anything outside the allowlist is rejected.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "" | "all" => Ok(Self::All),
            "warn" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            "qa" => Ok(Self::Qa),
            _ => Err(crate::i18n::tf(
                "livello {0} non valido (all, warn, error, qa)",
                &[&format!("{s:?}")],
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Qa => "qa",
        }
    }

    fn matches(self, c: &Counts) -> bool {
        match self {
            Self::All => true,
            Self::Warn => c.warn > 0,
            Self::Error => c.error > 0,
            Self::Qa => c.qa > 0,
        }
    }
}

/// Package substring filter (passed to `elogv -f`): `[A-Za-z0-9+_./:-]`,
/// at most 64 bytes, no leading `-`. Empty is allowed (no filter).
pub fn validate_pkg_query(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.len() > MAX_QUERY_LEN {
        return Err(crate::i18n::tf(
            "ricerca troppo lunga (max {0})",
            &[&MAX_QUERY_LEN],
        ));
    }
    if s.starts_with('-') {
        return Err(crate::i18n::t("la ricerca non può iniziare con '-'"));
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "+_./:-".contains(c))
    {
        return Err(crate::i18n::t(
            "ricerca non valida: caratteri ammessi A-Z a-z 0-9 + _ . / : -",
        ));
    }
    Ok(s.to_owned())
}

/// Free text for the in-file search: printable, at most 64 bytes. It is
/// only ever matched against text and HTML-escaped on output.
pub fn validate_text_query(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.len() > MAX_QUERY_LEN {
        return Err(crate::i18n::tf(
            "ricerca troppo lunga (max {0})",
            &[&MAX_QUERY_LEN],
        ));
    }
    if s.chars().any(char::is_control) {
        return Err(crate::i18n::t("ricerca non valida: caratteri di controllo"));
    }
    Ok(s.to_owned())
}

/// One path component of a category / PF / log name.
fn ok_component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "+_.-".contains(c))
}

/// `YYYYMMDD-HHMMSS`.
fn ok_stamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 15
        && b[8] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 8 || c.is_ascii_digit())
}

/// `2026-10-08 15:11:07` -> `20261008-151107` (the elog file stamp).
pub fn compact_stamp(date: &str) -> Option<String> {
    let b = date.as_bytes();
    if b.len() != 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b' ' || b[13] != b':' {
        return None;
    }
    let s = format!(
        "{}{}{}-{}{}{}",
        &date[0..4],
        &date[5..7],
        &date[8..10],
        &date[11..13],
        &date[14..16],
        &date[17..19]
    );
    ok_stamp(&s).then_some(s)
}

/// `20261008-151107` -> `2026-10-08 15:11:07`.
fn pretty_stamp(s: &str) -> String {
    if !ok_stamp(s) {
        return s.to_owned();
    }
    format!(
        "{}-{}-{} {}:{}:{}",
        &s[0..4],
        &s[4..6],
        &s[6..8],
        &s[9..11],
        &s[11..13],
        &s[13..15]
    )
}

/// `<cat>:<pf>:<stamp>.log` -> `(cat, pf, stamp)`.
pub fn parse_build_name(name: &str) -> Option<(&str, &str, &str)> {
    let stem = name.strip_suffix(".log")?;
    let mut it = stem.split(':');
    let (cat, pf, stamp) = (it.next()?, it.next()?, it.next()?);
    (it.next().is_none() && ok_component(cat) && ok_component(pf) && ok_stamp(stamp))
        .then_some((cat, pf, stamp))
}

/// Percent-encode everything but RFC 3986 unreserved characters.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ----------------------------------------------------------------- pagination

/// Resolved page window.
#[derive(Debug, PartialEq, Eq)]
pub struct Window {
    pub page: usize,
    pub pages: usize,
    pub start: usize,
    pub end: usize,
}

/// Clamp `page` (1-based) into `1..=pages` and compute the slice bounds.
pub fn paginate(total: usize, page: usize, per: usize) -> Window {
    let pages = total.div_ceil(per).max(1);
    let page = page.clamp(1, pages);
    let start = ((page - 1) * per).min(total);
    Window {
        page,
        pages,
        start,
        end: (start + per).min(total),
    }
}

// ---------------------------------------------------------------- elog listing

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    #[serde(rename = "INFO", default)]
    pub info: u32,
    #[serde(rename = "WARN", default)]
    pub warn: u32,
    #[serde(rename = "ERROR", default)]
    pub error: u32,
    #[serde(rename = "LOG", default)]
    pub log: u32,
    #[serde(rename = "QA", default)]
    pub qa: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub cpv: String,
    pub date: String,
    #[serde(default)]
    pub counts: Counts,
}

/// Parse `elogv --json` NDJSON; unreadable lines are skipped.
pub fn parse_listing(stdout: &str) -> Vec<Entry> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Entry>(l.trim()).ok())
        .collect()
}

#[derive(Debug)]
enum LogErr {
    Invalid(String),
    NotFound,
    Timeout,
    Cli(String),
    Fs(String),
}

impl LogErr {
    fn status(&self) -> StatusCode {
        match self {
            Self::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Cli(_) => StatusCode::BAD_GATEWAY,
            Self::Fs(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid_arg",
            Self::NotFound => "not_found",
            Self::Timeout => "timeout",
            Self::Cli(_) => "cli_error",
            Self::Fs(_) => "io_error",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Invalid(m) | Self::Cli(m) | Self::Fs(m) => m.clone(),
            Self::NotFound => crate::i18n::t("log non trovato"),
            Self::Timeout => cli::CliError::Timeout.to_string(),
        }
    }

    fn json(&self) -> Response {
        (
            self.status(),
            Json(json!({ "error": { "code": self.code(), "message": self.message() } })),
        )
            .into_response()
    }
}

impl From<cli::CliError> for LogErr {
    fn from(e: cli::CliError) -> Self {
        match e {
            cli::CliError::Timeout => Self::Timeout,
            e => Self::Cli(e.to_string()),
        }
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, LogErr> + Send + 'static,
) -> Result<T, LogErr> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| LogErr::Fs(e.to_string()))?
}

/// `elogv` and `qlop` exit 1, saying nothing, when there is nothing to list:
/// a fresh machine, or a filter that matches no entry.
fn nothing_listed(exit: i32, stderr: &str) -> bool {
    exit == 1 && stderr.trim().is_empty()
}

/// Run `sestante elogv --json [-f q]` and keep the entries matching `level`.
///
/// Not cached (backlog P35): it reads every file of
/// `<PORTAGE_LOGDIR>/elog`, a directory sestante resolves from the Portage
/// configuration and ponte cannot know reliably (`PONTE_LOG_DIR` is only a
/// hint), so no cheap, trustworthy fingerprint exists.
async fn load_elog(state: &AppState, level: Level, q: &str) -> Result<Vec<Entry>, LogErr> {
    let mut argv = vec![
        state.config.sestante_bin.clone(),
        "elogv".to_owned(),
        "--json".to_owned(),
    ];
    if !q.is_empty() {
        argv.push("-f".to_owned());
        argv.push(q.to_owned());
    }
    let out = cli::run_read(&argv, api::READ_TIMEOUT_MS).await?;
    if out.exit != 0 && !nothing_listed(out.exit, &out.stderr) {
        let tail = tools::tail_str(out.stderr.trim(), 512);
        return Err(LogErr::Cli(if tail.is_empty() {
            crate::i18n::tf("elogv: uscita con codice {0}", &[&out.exit])
        } else {
            tail.to_owned()
        }));
    }
    let mut entries = parse_listing(&out.stdout);
    entries.retain(|e| level.matches(&e.counts));
    Ok(entries)
}

fn page_param(q: &HashMap<String, String>) -> usize {
    q.get("page").and_then(|p| p.parse().ok()).unwrap_or(1)
}

fn elog_params(q: &HashMap<String, String>) -> Result<(Level, String), LogErr> {
    let level =
        Level::parse(q.get("level").map(String::as_str).unwrap_or("")).map_err(LogErr::Invalid)?;
    let text = validate_pkg_query(q.get("q").map(String::as_str).unwrap_or(""))
        .map_err(LogErr::Invalid)?;
    Ok((level, text))
}

// ------------------------------------------------------------------ build list

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildLog {
    pub name: String,
    pub cpv: String,
    pub stamp: String,
    pub size: u64,
}

/// Resolve the log directory once per request.
fn resolve_dir(dir: &FsPath) -> Result<PathBuf, LogErr> {
    std::fs::canonicalize(dir).map_err(|e| {
        LogErr::Fs(crate::i18n::tf(
            "directory dei log non leggibile: {0}",
            &[&e],
        ))
    })
}

/// `<dir>/*.log` regular files whose name parses, newest first.
fn list_build_logs(dir: &FsPath) -> Result<Vec<BuildLog>, LogErr> {
    let rd = std::fs::read_dir(dir).map_err(|e| {
        LogErr::Fs(crate::i18n::tf(
            "directory dei log non leggibile: {0}",
            &[&e],
        ))
    })?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((cat, pf, stamp)) = parse_build_name(&name) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else { continue };
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        out.push(BuildLog {
            cpv: format!("{cat}/{pf}"),
            stamp: stamp.to_owned(),
            size: meta.len(),
            name,
        });
    }
    out.sort_by(|a, b| b.stamp.cmp(&a.stamp).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

fn human_size(n: u64) -> String {
    const KB: f64 = 1024.0;
    let f = n as f64;
    if f < KB {
        format!("{n} B")
    } else if f < KB * KB {
        format!("{:.1} KB", f / KB)
    } else {
        format!("{:.1} MB", f / (KB * KB))
    }
}

// ------------------------------------------------------------------- elog text

/// One `LEVEL: phase` block of an elog file.
#[derive(Debug, PartialEq, Eq)]
pub struct Block {
    /// `LOG`/`WARN`/`INFO`/`ERROR`/`QA`, or empty for leading text.
    pub level: &'static str,
    pub phase: String,
    pub body: String,
}

impl Block {
    fn class(&self) -> &'static str {
        match self.level {
            "WARN" => "lv-warn",
            "ERROR" => "lv-error",
            "QA" => "lv-qa",
            _ => "lv-info",
        }
    }
}

const LEVELS: [&str; 5] = ["LOG", "WARN", "INFO", "ERROR", "QA"];

/// Split elog text (the format `sestante eread` prints) into blocks.
pub fn parse_elog(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    for line in text.lines() {
        let header = LEVELS.iter().find_map(|lv| {
            line.strip_prefix(lv)
                .and_then(|r| r.strip_prefix(':'))
                .map(|r| (*lv, r.trim().to_owned()))
        });
        if let Some((level, phase)) = header {
            blocks.push(Block {
                level,
                phase,
                body: String::new(),
            });
            continue;
        }
        if blocks.is_empty() {
            if line.trim().is_empty() {
                continue;
            }
            blocks.push(Block {
                level: "",
                phase: String::new(),
                body: String::new(),
            });
        }
        let b = blocks.last_mut().expect("block exists");
        if !b.body.is_empty() {
            b.body.push('\n');
        }
        b.body.push_str(line);
    }
    blocks
}

/// Resolve `cpv` + compact stamp to an elog file path, only through the
/// real directory listing, and read it (capped).
fn read_elog(root: &FsPath, cpv: &str, stamp: &str) -> Result<String, LogErr> {
    let (cat, pf) = cpv
        .split_once('/')
        .filter(|(c, p)| ok_component(c) && ok_component(p))
        .ok_or_else(|| {
            LogErr::Invalid(crate::i18n::tf(
                "cpv {0} non valido",
                &[&format!("{cpv:?}")],
            ))
        })?;
    if !ok_stamp(stamp) {
        return Err(LogErr::Invalid(crate::i18n::tf(
            "data {0} non valida",
            &[&format!("{stamp:?}")],
        )));
    }
    let elog_root = std::fs::canonicalize(root.join("elog")).map_err(|_| LogErr::NotFound)?;
    // Two layouts exist on real hosts: `elog/<cat>/<pf>:<stamp>.log` (older)
    // and `elog/<cat>:<pf>:<stamp>.log` (newer, flat). Either way the path
    // comes from the directory listing, never from the request.
    let find_in = |dir: &FsPath, want: &str| {
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .find(|e| e.file_name().to_string_lossy() == want)
    };
    let entry = find_in(&elog_root.join(cat), &format!("{pf}:{stamp}.log"))
        .or_else(|| find_in(&elog_root, &format!("{cat}:{pf}:{stamp}.log")))
        .ok_or(LogErr::NotFound)?;
    let path = std::fs::canonicalize(entry.path()).map_err(|_| LogErr::NotFound)?;
    if !path.starts_with(&elog_root) || !path.is_file() {
        return Err(LogErr::NotFound);
    }
    let mut buf = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(ELOG_CAP as u64).read_to_end(&mut buf))
        .map_err(|e| LogErr::Fs(e.to_string()))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

// ------------------------------------------------------------------ build text

/// Result of reading a build log for display.
struct BuildText {
    html: String,
    note: String,
}

fn read_window(path: &FsPath, tail: bool) -> Result<(String, bool, u64), LogErr> {
    let io = |e: std::io::Error| LogErr::Fs(e.to_string());
    let mut f = std::fs::File::open(path).map_err(io)?;
    let len = f.metadata().map_err(io)?.len();
    let start = if tail {
        len.saturating_sub(VIEW_CAP as u64)
    } else {
        0
    };
    f.seek(SeekFrom::Start(start)).map_err(io)?;
    let mut buf = Vec::new();
    f.take(VIEW_CAP as u64).read_to_end(&mut buf).map_err(io)?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    let cut = len > VIEW_CAP as u64;
    if tail && start > 0 {
        // Drop the (probably partial) first line.
        if let Some(i) = text.find('\n') {
            text.drain(..=i);
        }
    }
    Ok((text, cut, len))
}

/// Escape `line` with every case-insensitive (ASCII) occurrence of the
/// lowercase needle wrapped in `<mark>`.
fn highlight(line: &str, needle_lc: &str) -> String {
    let lc = line.to_ascii_lowercase();
    let mut out = String::new();
    let mut pos = 0;
    while let Some(i) = lc[pos..].find(needle_lc) {
        let s = pos + i;
        let e = s + needle_lc.len();
        out.push_str(&escape_html(&line[pos..s]));
        out.push_str("<mark>");
        out.push_str(&escape_html(&line[s..e]));
        out.push_str("</mark>");
        pos = e;
    }
    out.push_str(&escape_html(&line[pos..]));
    out
}

fn render_build_text(path: &FsPath, all: bool, q: &str) -> Result<BuildText, LogErr> {
    let searching = !q.is_empty();
    let (text, cut, _len) = read_window(path, !all && !searching)?;
    let lines: Vec<&str> = text.lines().collect();
    if searching {
        let needle = q.to_ascii_lowercase();
        let mut shown = Vec::new();
        let mut total = 0usize;
        for line in &lines {
            let plain = strip_ansi(line);
            if plain.to_ascii_lowercase().contains(&needle) {
                total += 1;
                if shown.len() < MAX_MATCH_LINES {
                    shown.push(highlight(&plain, &needle));
                }
            }
        }
        let mut note = crate::i18n::tf(
            "{0} righe corrispondenti a {1}",
            &[&total, &format!("{q:?}")],
        );
        if total > shown.len() {
            note.push_str(&crate::i18n::tf(
                " (mostrate le prime {0}: troncato)",
                &[&shown.len()],
            ));
        }
        if cut {
            note.push_str(&crate::i18n::t(
                "; ricerca limitata ai primi 1 MB del file (troncato)",
            ));
        }
        return Ok(BuildText {
            html: shown.join("\n"),
            note,
        });
    }
    if all {
        let note = if cut {
            crate::i18n::tf(
                "Mostrato solo il primo MB del file (troncato); {0} righe.",
                &[&lines.len()],
            )
        } else {
            crate::i18n::tf("{0} righe.", &[&lines.len()])
        };
        return Ok(BuildText {
            html: ansi_to_html(&text),
            note,
        });
    }
    let first = lines.len().saturating_sub(TAIL_LINES);
    let note = if first > 0 || cut {
        crate::i18n::tf(
            "Ultime {0} righe (il file è più lungo).",
            &[&(lines.len() - first)],
        )
    } else {
        crate::i18n::tf("{0} righe.", &[&lines.len()])
    };
    Ok(BuildText {
        html: ansi_to_html(&lines[first..].join("\n")),
        note,
    })
}

// ------------------------------------------------------------------- templates

struct Row {
    cpv: String,
    date: String,
    counts: Counts,
    href: String,
}

struct ElogTab {
    level: &'static str,
    q: String,
    total: usize,
    page: usize,
    pages: usize,
    rows: Vec<Row>,
    prev: Option<String>,
    next: Option<String>,
}

struct BuildRow {
    cpv: String,
    date: String,
    size: String,
    href: String,
}

struct EmergeTab {
    flag: String,
    atom: String,
    flags: Vec<tools::FlagView>,
    command: String,
    exit: Option<i32>,
    output: String,
    truncated: bool,
}

#[derive(Template)]
#[template(path = "logs.html")]
struct LogsPage {
    title: String,
    active: &'static str,
    tab: &'static str,
    error: Option<String>,
    elog: Option<ElogTab>,
    build: Option<Vec<BuildRow>>,
    emerge: Option<EmergeTab>,
}

impl LogsPage {
    fn new(tab: &'static str) -> Self {
        Self {
            title: crate::i18n::t("Log"),
            active: "logs",
            tab,
            error: None,
            elog: None,
            build: None,
            emerge: None,
        }
    }
}

#[derive(Template)]
#[template(path = "elog_view.html")]
struct ElogViewPage {
    title: String,
    active: &'static str,
    cpv: String,
    date: String,
    blocks: Vec<Block>,
}

#[derive(Template)]
#[template(path = "build_view.html")]
struct BuildViewPage {
    title: String,
    active: &'static str,
    name: String,
    cpv: String,
    date: String,
    size: String,
    all: bool,
    q: String,
    html: String,
    note: String,
}

fn error_page(tab: &'static str, e: &LogErr) -> Response {
    let mut tpl = LogsPage::new(tab);
    tpl.error = Some(e.message());
    (e.status(), Html(render_html(tpl))).into_response()
}

fn list_href(level: Level, q: &str, page: usize) -> String {
    let mut s = format!("/logs?s=elog&level={}", level.as_str());
    if !q.is_empty() {
        s.push_str("&q=");
        s.push_str(&urlencode(q));
    }
    if page > 1 {
        s.push_str(&format!("&page={page}"));
    }
    s
}

fn elog_href(cpv: &str, date: &str) -> String {
    match compact_stamp(date) {
        Some(stamp) => format!("/logs/elog?cpv={}&date={stamp}", urlencode(cpv)),
        None => String::new(),
    }
}

// -------------------------------------------------------------------- handlers

async fn logs_page(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    match q.get("s").map(String::as_str) {
        Some("build") => build_tab(&state).await,
        Some("emerge") => emerge_tab(&state, &q).await,
        _ => elog_tab(&state, &q).await,
    }
}

async fn elog_tab(state: &AppState, q: &HashMap<String, String>) -> Response {
    let (level, text) = match elog_params(q) {
        Ok(p) => p,
        Err(e) => return error_page("elog", &e),
    };
    let entries = match load_elog(state, level, &text).await {
        Ok(e) => e,
        Err(e) => return error_page("elog", &e),
    };
    let w = paginate(entries.len(), page_param(q), PER_PAGE);
    let rows = entries[w.start..w.end]
        .iter()
        .map(|e| Row {
            href: elog_href(&e.cpv, &e.date),
            cpv: e.cpv.clone(),
            date: e.date.clone(),
            counts: e.counts.clone(),
        })
        .collect();
    let mut tpl = LogsPage::new("elog");
    tpl.elog = Some(ElogTab {
        level: level.as_str(),
        prev: (w.page > 1).then(|| list_href(level, &text, w.page - 1)),
        next: (w.page < w.pages).then(|| list_href(level, &text, w.page + 1)),
        q: text,
        total: entries.len(),
        page: w.page,
        pages: w.pages,
        rows,
    });
    Html(render_html(tpl)).into_response()
}

async fn build_rows(state: &AppState) -> Result<Vec<BuildLog>, LogErr> {
    let dir = state.config.log_dir.clone();
    blocking(move || list_build_logs(&resolve_dir(&dir)?)).await
}

async fn build_tab(state: &AppState) -> Response {
    let logs = match build_rows(state).await {
        Ok(l) => l,
        Err(e) => return error_page("build", &e),
    };
    let mut tpl = LogsPage::new("build");
    tpl.build = Some(
        logs.into_iter()
            .map(|l| BuildRow {
                href: format!("/logs/build?f={}", urlencode(&l.name)),
                date: pretty_stamp(&l.stamp),
                size: human_size(l.size),
                cpv: l.cpv,
            })
            .collect(),
    );
    Html(render_html(tpl)).into_response()
}

async fn emerge_tab(state: &AppState, q: &HashMap<String, String>) -> Response {
    let flag = q.get("flag").cloned().unwrap_or_default();
    let atom = q.get("atom").cloned().unwrap_or_default();
    let tool = tools::find("qlop").expect("qlop applet exists");
    let mut view = EmergeTab {
        flag: tools::find_flag(tool, &flag).map_or_else(|| flag.clone(), |f| f.long.to_owned()),
        atom: atom.clone(),
        flags: tool.flags.iter().map(tools::Flag::view).collect(),
        command: String::new(),
        exit: None,
        output: String::new(),
        truncated: false,
    };
    let mut tpl = LogsPage::new("emerge");
    let argv = match tools::build_argv(tool, &state.config.sestante_bin, &flag, &atom) {
        Ok(a) => a,
        Err(m) => {
            tpl.error = Some(m);
            tpl.emerge = Some(view);
            return (StatusCode::UNPROCESSABLE_ENTITY, Html(render_html(tpl))).into_response();
        }
    };
    view.command = tools::display_cmd(&argv);
    // `qlop --running` also looks at /proc: never cached. Every other flag
    // reads `emerge.log` only (see `LogCache`).
    let res = if argv.iter().any(|a| a == "--running") {
        cli::run_read(&argv, api::READ_TIMEOUT_MS).await
    } else {
        state
            .logs
            .run(&argv, &emerge_log_path(), api::READ_TIMEOUT_MS)
            .await
    };
    match res {
        Ok(out) => {
            let shown = tools::tail_str(&out.stdout, tools::DISPLAY_CAP);
            view.truncated = shown.len() < out.stdout.len();
            view.output = shown.to_owned();
            view.exit = Some(out.exit);
            if out.exit != 0 && !nothing_listed(out.exit, &out.stderr) {
                let tail = tools::tail_str(out.stderr.trim(), 2048);
                tpl.error = Some(if tail.is_empty() {
                    crate::i18n::tf("uscita con codice {0}", &[&out.exit])
                } else {
                    tail.to_owned()
                });
            }
        }
        Err(e) => tpl.error = Some(LogErr::from(e).message()),
    }
    tpl.emerge = Some(view);
    Html(render_html(tpl)).into_response()
}

async fn elog_view(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let cpv = q.get("cpv").cloned().unwrap_or_default();
    let stamp = q.get("date").cloned().unwrap_or_default();
    let dir = state.config.log_dir.clone();
    let (c, s) = (cpv.clone(), stamp.clone());
    match blocking(move || read_elog(&resolve_dir(&dir)?, &c, &s)).await {
        Ok(text) => Html(render_html(ElogViewPage {
            title: crate::i18n::t("Log"),
            active: "logs",
            blocks: parse_elog(&strip_ansi(&text)),
            date: pretty_stamp(&stamp),
            cpv,
        }))
        .into_response(),
        Err(e) => error_page("elog", &e),
    }
}

async fn build_view(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let name = q.get("f").cloned().unwrap_or_default();
    let all = q.get("all").is_some_and(|v| v == "1");
    let text = match validate_text_query(q.get("q").map(String::as_str).unwrap_or("")) {
        Ok(t) => t,
        Err(m) => return error_page("build", &LogErr::Invalid(m)),
    };
    if parse_build_name(&name).is_none() {
        return error_page(
            "build",
            &LogErr::Invalid(crate::i18n::tf(
                "nome {0} non valido",
                &[&format!("{name:?}")],
            )),
        );
    }
    let dir = state.config.log_dir.clone();
    let (n, t) = (name.clone(), text.clone());
    let res = blocking(move || {
        let dir = resolve_dir(&dir)?;
        // The path comes from the listing, never from the request.
        let log = list_build_logs(&dir)?
            .into_iter()
            .find(|l| l.name == n)
            .ok_or(LogErr::NotFound)?;
        let body = render_build_text(&dir.join(&log.name), all, &t)?;
        Ok((log, body))
    })
    .await;
    match res {
        Ok((log, body)) => Html(render_html(BuildViewPage {
            title: crate::i18n::t("Log"),
            active: "logs",
            date: pretty_stamp(&log.stamp),
            size: human_size(log.size),
            cpv: log.cpv,
            name: log.name,
            all,
            q: text,
            html: body.html,
            note: body.note,
        }))
        .into_response(),
        Err(e) => error_page("build", &e),
    }
}

async fn api_elog(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (level, text) = match elog_params(&q) {
        Ok(p) => p,
        Err(e) => return e.json(),
    };
    match load_elog(&state, level, &text).await {
        Ok(entries) => {
            let w = paginate(entries.len(), page_param(&q), PER_PAGE);
            Json(json!({
                "total": entries.len(),
                "page": w.page,
                "per_page": PER_PAGE,
                "items": &entries[w.start..w.end],
            }))
            .into_response()
        }
        Err(e) => e.json(),
    }
}

async fn api_build(State(state): State<AppState>) -> Response {
    match build_rows(&state).await {
        Ok(logs) => {
            let items: Vec<_> = logs
                .iter()
                .map(|l| {
                    json!({
                        "name": l.name,
                        "cpv": l.cpv,
                        "date": pretty_stamp(&l.stamp),
                        "size": l.size,
                    })
                })
                .collect();
            Json(json!({ "total": items.len(), "items": items })).into_response()
        }
        Err(e) => e.json(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn level_allowlist() {
        assert_eq!(Level::parse("").unwrap(), Level::All);
        assert_eq!(Level::parse("warn").unwrap(), Level::Warn);
        assert_eq!(Level::parse("qa").unwrap(), Level::Qa);
        assert!(Level::parse("WARN").is_err());
        assert!(Level::parse("warn;ls").is_err());
    }

    #[test]
    fn pkg_query_charset() {
        assert_eq!(
            validate_pkg_query(" dev-libs/foo+_.:1 ").unwrap(),
            "dev-libs/foo+_.:1"
        );
        assert_eq!(validate_pkg_query("").unwrap(), "");
        for bad in [
            "-f", "--help", "a b", "a;b", "a$b", "a`b", "é", "a\nb", "a|b", "a*",
        ] {
            assert!(validate_pkg_query(bad).is_err(), "{bad:?}");
        }
        assert!(validate_pkg_query(&"a".repeat(64)).is_ok());
        assert!(validate_pkg_query(&"a".repeat(65)).is_err());
    }

    #[test]
    fn text_query_rules() {
        assert_eq!(validate_text_query(" error: x ").unwrap(), "error: x");
        assert!(validate_text_query("a\u{1b}b").is_err());
        assert!(validate_text_query(&"a".repeat(65)).is_err());
    }

    #[test]
    fn names_and_stamps() {
        assert_eq!(
            parse_build_name("dev-libs:binpkgrmpkg-1.0:20261005-144735.log"),
            Some(("dev-libs", "binpkgrmpkg-1.0", "20261005-144735"))
        );
        for bad in [
            "../x:y:20261005-144735.log",
            "a:b:20261005-144735.txt",
            "a:b.log",
            "a:b:c:20261005-144735.log",
            "a/b:c:20261005-144735.log",
            "a:b:2026100-1447350.log",
            ".a:b:20261005-144735.log",
            ":b:20261005-144735.log",
        ] {
            assert_eq!(parse_build_name(bad), None, "{bad:?}");
        }
        assert_eq!(
            compact_stamp("2026-10-08 15:11:07").as_deref(),
            Some("20261008-151107")
        );
        assert_eq!(compact_stamp("2026-10-08T15:11:07"), None);
        assert_eq!(compact_stamp("2026-10-08 15:11:0é"), None);
        assert_eq!(pretty_stamp("20261008-151107"), "2026-10-08 15:11:07");
        assert!(ok_stamp("20261008-151107") && !ok_stamp("2026100a-151107"));
    }

    #[test]
    fn pagination() {
        assert_eq!(
            paginate(0, 1, 100),
            Window {
                page: 1,
                pages: 1,
                start: 0,
                end: 0
            }
        );
        assert_eq!(
            paginate(250, 3, 100),
            Window {
                page: 3,
                pages: 3,
                start: 200,
                end: 250
            }
        );
        assert_eq!(paginate(250, 99, 100).page, 3);
        assert_eq!(paginate(250, 0, 100).page, 1);
        assert_eq!(paginate(200, 2, 100).end, 200);
        assert_eq!(paginate(200, 2, 100).pages, 2);
    }

    #[test]
    fn listing_skips_garbage_and_filters() {
        let out = "{\"cpv\":\"a/b-1\",\"date\":\"2026-10-08 15:11:07\",\"counts\":{\"INFO\":0,\"WARN\":2,\"ERROR\":0,\"LOG\":1,\"QA\":0}}\nnot json\n\n{\"cpv\":\"c/d-2\",\"date\":\"2026-10-07 10:00:00\",\"counts\":{\"INFO\":1,\"WARN\":0,\"ERROR\":1,\"LOG\":0,\"QA\":0}}\n";
        let v = parse_listing(out);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].counts.warn, 2);
        assert!(Level::Warn.matches(&v[0].counts) && !Level::Warn.matches(&v[1].counts));
        assert!(Level::Error.matches(&v[1].counts));
        assert!(!Level::Qa.matches(&v[1].counts));
    }

    #[test]
    fn elog_blocks() {
        let b = parse_elog("LOG: install\nline one\nline two\nWARN: postinst\ndeprecated\n");
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].level, b[0].phase.as_str()), ("LOG", "install"));
        assert_eq!(b[0].body, "line one\nline two");
        assert_eq!(b[1].level, "WARN");
        assert_eq!(b[1].class(), "lv-warn");
        let p = parse_elog("stray\nERROR: x\n");
        assert_eq!(p[0].level, "");
        assert_eq!(p[1].level, "ERROR");
        assert!(parse_elog("").is_empty());
    }

    #[test]
    fn highlight_escapes_and_marks() {
        assert_eq!(
            highlight("A <b>Err</b> err", "err"),
            "A &lt;b&gt;<mark>Err</mark>&lt;/b&gt; <mark>err</mark>"
        );
        assert_eq!(highlight("è x", "x"), "è <mark>x</mark>");
    }

    #[test]
    fn encoding_and_size() {
        assert_eq!(urlencode("a/b c:é"), "a%2Fb%20c%3A%C3%A9");
        assert_eq!(human_size(10), "10 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
    }

    fn counting_argv(dir: &FsPath, tag: &str) -> Vec<String> {
        let counter = dir.join("runs");
        ["sh", "-c", "echo x >> \"$1\"; echo out-$2", "sh"]
            .iter()
            .map(|s| (*s).to_owned())
            .chain([counter.display().to_string(), tag.to_owned()])
            .collect()
    }

    fn runs(dir: &FsPath) -> usize {
        std::fs::read_to_string(dir.join("runs")).map_or(0, |t| t.lines().count())
    }

    #[tokio::test]
    async fn log_cache_follows_the_file_never_serves_old_data() {
        let d = std::env::temp_dir().join(format!("ponte-logcache-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("emerge.log");
        std::fs::write(&file, "one\n").unwrap();
        let cache = LogCache::new();
        let a = counting_argv(&d, "a");
        for _ in 0..3 {
            let out = cache.run(&a, &file, 5_000).await.unwrap();
            assert_eq!(out.stdout, "out-a\n");
        }
        assert_eq!(runs(&d), 1, "served from the cache");
        // Append: size changes -> recomputed on the very next request.
        std::fs::write(&file, "one\ntwo\n").unwrap();
        cache.run(&a, &file, 5_000).await.unwrap();
        assert_eq!(runs(&d), 2);
        cache.run(&a, &file, 5_000).await.unwrap();
        assert_eq!(runs(&d), 2);
        // Same size, other mtime (rewrite in place): also recomputed.
        let f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
        f.set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        cache.run(&a, &file, 5_000).await.unwrap();
        assert_eq!(runs(&d), 3);
        // Replacement by a rename (rotation): another inode.
        std::fs::write(d.join("new"), "xxxx\nyyyy\n").unwrap();
        std::fs::rename(d.join("new"), &file).unwrap();
        cache.run(&a, &file, 5_000).await.unwrap();
        assert_eq!(runs(&d), 4);
        assert_eq!(cache.len(), 1, "one slot per argv");
        // A missing file is never cached.
        std::fs::remove_file(&file).unwrap();
        cache.run(&a, &file, 5_000).await.unwrap();
        cache.run(&a, &file, 5_000).await.unwrap();
        assert_eq!(runs(&d), 6);
        std::fs::remove_dir_all(&d).ok();
    }

    #[tokio::test]
    async fn log_cache_is_bounded_lru_and_skips_failures() {
        let d = std::env::temp_dir().join(format!("ponte-logcache-lru-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("emerge.log");
        std::fs::write(&file, "x\n").unwrap();
        let cache = LogCache::new();
        let keep = counting_argv(&d, "keep");
        cache.run(&keep, &file, 5_000).await.unwrap();
        for i in 0..(LOG_CACHE_SLOTS * 2) {
            cache
                .run(&counting_argv(&d, &format!("n{i}")), &file, 5_000)
                .await
                .unwrap();
            // `keep` is used all the time: it must survive the eviction.
            cache.run(&keep, &file, 5_000).await.unwrap();
            assert!(cache.len() <= LOG_CACHE_SLOTS);
        }
        assert_eq!(cache.len(), LOG_CACHE_SLOTS);
        let before = runs(&d);
        cache.run(&keep, &file, 5_000).await.unwrap();
        assert_eq!(runs(&d), before, "the recently used slot was kept");
        let old = counting_argv(&d, "n0");
        cache.run(&old, &file, 5_000).await.unwrap();
        assert_eq!(runs(&d), before + 1, "the oldest one was evicted");
        // A non-zero exit is not cached.
        let bad: Vec<String> = ["sh", "-c", "echo x >> \"$1\"; exit 3", "sh"]
            .iter()
            .map(|s| (*s).to_owned())
            .chain([d.join("runs").display().to_string()])
            .collect();
        let n = runs(&d);
        assert_eq!(cache.run(&bad, &file, 5_000).await.unwrap().exit, 3);
        assert_eq!(cache.run(&bad, &file, 5_000).await.unwrap().exit, 3);
        assert_eq!(runs(&d), n + 2);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn elog_flat_layout_is_found() {
        let d = std::env::temp_dir().join(format!("ponte-logs-flat-{}", std::process::id()));
        std::fs::create_dir_all(d.join("elog")).unwrap();
        std::fs::write(
            d.join("elog/dev-libs:elogmsgpkg-1.0:20261011-211055.log"),
            "WARN: postinst\nx\n",
        )
        .unwrap();
        let t = read_elog(&d, "dev-libs/elogmsgpkg-1.0", "20261011-211055").unwrap();
        assert!(t.contains("WARN"));
        assert!(read_elog(&d, "dev-libs/elogmsgpkg-1.0", "20261011-000000").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn elog_path_never_escapes() {
        let d = std::env::temp_dir().join(format!("ponte-logs-unit-{}", std::process::id()));
        std::fs::create_dir_all(d.join("elog/a-b")).unwrap();
        std::fs::write(d.join("elog/a-b/p-1:20261008-151107.log"), "LOG: x\nhi\n").unwrap();
        std::fs::write(d.join("secret.log"), "s").unwrap();
        assert!(
            read_elog(&d, "a-b/p-1", "20261008-151107")
                .unwrap()
                .contains("hi")
        );
        for (cpv, st) in [
            ("a-b/../../secret", "20261008-151107"),
            ("../a-b/p-1", "20261008-151107"),
            ("a-b/p-1/x", "20261008-151107"),
            ("a-b/p-1", "20261008-1511"),
            ("a-b/p-2", "20261008-151107"),
        ] {
            assert!(read_elog(&d, cpv, st).is_err(), "{cpv}");
        }
        std::fs::remove_dir_all(&d).ok();
    }
}
