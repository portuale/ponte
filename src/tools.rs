//! Read-only `sestante` applets behind `/tools`.
//!
//! A static spec table maps an applet slug to a fixed argv prefix plus a
//! typed argument (none, atom, optional atom, absolute path) and an
//! optional flag allowlist. Nothing from the browser reaches an argv
//! without passing [`build_argv`]; there is never a shell. Short applets
//! run inline through [`cli::run_read`]; long ones (`qcheck`,
//! `revdep-rebuild --pretend`) are enqueued on the [`crate::jobs::JobManager`].
//! Applets print plain text (no `--json`).

use std::collections::HashMap;
use std::path::Path as FsPath;

use askama::Template;
use axum::{
    Form, Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::{AppState, api, cli, templates::render_html, validate};

/// How the single user-supplied argument is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgSpec {
    None,
    Atom,
    OptAtom,
    Path,
}

/// One allowed option of an applet. The browser may send either form; the
/// applet always receives `long` (checked by hand against `sestante`: the
/// help text does not list long forms). `long == ""` means "no option".
#[derive(Debug)]
pub struct Flag {
    pub short: &'static str,
    pub long: &'static str,
    /// Italian description shown next to the option.
    pub desc: &'static str,
}

const fn flag(short: &'static str, long: &'static str, desc: &'static str) -> Flag {
    Flag { short, long, desc }
}

/// A flag as the page shows it: `desc` is in the current language.
pub struct FlagView {
    pub long: &'static str,
    pub desc: String,
}

impl Flag {
    pub fn view(&self) -> FlagView {
        FlagView {
            long: self.long,
            desc: spec_text(self.desc),
        }
    }
}

/// Text of the static spec table (`Tool.desc`, `Flag.desc`) in the current
/// language. The table keeps the Italian source text; every entry is
/// listed here with a literal so `t(...)` can see it.
pub fn spec_text(it: &str) -> String {
    use crate::i18n::t;
    match it {
        "File installati da un pacchetto, o i pacchetti installati che corrispondono." => {
            t("File installati da un pacchetto, o i pacchetti installati che corrispondono.")
        }
        "file installati dal pacchetto" => t("file installati dal pacchetto"),
        "pacchetti installati che corrispondono" => t("pacchetti installati che corrispondono"),
        "Pacchetti installati che dipendono da un pacchetto." => {
            t("Pacchetti installati che dipendono da un pacchetto.")
        }
        "Keyword per architettura di tutte le versioni." => {
            t("Keyword per architettura di tutte le versioni.")
        }
        "Spazio occupato dai pacchetti installati." => {
            t("Spazio occupato dai pacchetti installati.")
        }
        "Storico e durata delle compilazioni." => t("Storico e durata delle compilazioni."),
        "solo l'ultima esecuzione di emerge" => t("solo l'ultima esecuzione di emerge"),
        "durata di ogni compilazione" => t("durata di ogni compilazione"),
        "durata media per pacchetto" => t("durata media per pacchetto"),
        "rimozioni" => t("rimozioni"),
        "compilazioni in corso" => t("compilazioni in corso"),
        "Messaggi elog di tutte le installazioni." => t("Messaggi elog di tutte le installazioni."),
        "A quale pacchetto appartiene un file." => t("A quale pacchetto appartiene un file."),
        "Verifica che i file installati non siano cambiati." => {
            t("Verifica che i file installati non siano cambiati.")
        }
        "Trova pacchetti con librerie rotte (anteprima)." => {
            t("Trova pacchetti con librerie rotte (anteprima).")
        }
        _ => it.to_owned(),
    }
}

/// One applet. `flags` is the allowlist for the optional `flag` field; an
/// entry with an empty `long` means "no flag" is allowed, otherwise the first entry
/// is the default.
#[derive(Debug)]
pub struct Tool {
    pub slug: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    /// argv after the sestante binary, before flag/argument.
    pub prefix: &'static [&'static str],
    pub arg: ArgSpec,
    pub flags: &'static [Flag],
    /// Long applets run as a job instead of inline.
    pub long: bool,
    /// Truncate the head (keep the end) when the display cap is exceeded.
    pub keep_tail: bool,
}

pub static TOOLS: &[Tool] = &[
    Tool {
        slug: "qlist",
        title: "qlist",
        desc: "File installati da un pacchetto, o i pacchetti installati che corrispondono.",
        prefix: &["qlist"],
        arg: ArgSpec::Atom,
        flags: &[
            flag("", "", "file installati dal pacchetto"),
            flag(
                "-I",
                "--installed",
                "pacchetti installati che corrispondono",
            ),
        ],
        long: false,
        keep_tail: false,
    },
    Tool {
        slug: "depends",
        title: "equery depends",
        desc: "Pacchetti installati che dipendono da un pacchetto.",
        prefix: &["equery", "depends"],
        arg: ArgSpec::Atom,
        flags: &[],
        long: false,
        keep_tail: false,
    },
    Tool {
        slug: "eshowkw",
        title: "eshowkw",
        desc: "Keyword per architettura di tutte le versioni.",
        prefix: &["eshowkw"],
        arg: ArgSpec::Atom,
        flags: &[],
        long: false,
        keep_tail: false,
    },
    Tool {
        slug: "qsize",
        title: "qsize",
        desc: "Spazio occupato dai pacchetti installati.",
        prefix: &["qsize"],
        arg: ArgSpec::OptAtom,
        flags: &[],
        long: false,
        keep_tail: false,
    },
    Tool {
        slug: "qlop",
        title: "qlop",
        desc: "Storico e durata delle compilazioni.",
        prefix: &["qlop"],
        arg: ArgSpec::OptAtom,
        flags: &[
            flag("-l", "--lastmerge", "solo l'ultima esecuzione di emerge"),
            flag("-t", "--time", "durata di ogni compilazione"),
            flag("-a", "--average", "durata media per pacchetto"),
            flag("-u", "--unmerge", "rimozioni"),
            flag("-r", "--running", "compilazioni in corso"),
        ],
        long: false,
        keep_tail: true,
    },
    Tool {
        slug: "elogv",
        title: "elogv",
        desc: "Messaggi elog di tutte le installazioni.",
        prefix: &["elogv"],
        arg: ArgSpec::None,
        flags: &[],
        long: false,
        keep_tail: false,
    },
    Tool {
        slug: "qfile",
        title: "qfile",
        desc: "A quale pacchetto appartiene un file.",
        prefix: &["qfile"],
        arg: ArgSpec::Path,
        flags: &[],
        long: false,
        keep_tail: false,
    },
    Tool {
        slug: "qcheck",
        title: "qcheck",
        desc: "Verifica che i file installati non siano cambiati.",
        prefix: &["qcheck"],
        arg: ArgSpec::OptAtom,
        flags: &[],
        long: true,
        keep_tail: false,
    },
    Tool {
        slug: "revdep-rebuild",
        title: "revdep-rebuild --pretend",
        desc: "Trova pacchetti con librerie rotte (anteprima).",
        prefix: &["revdep-rebuild", "--pretend"],
        arg: ArgSpec::None,
        flags: &[],
        long: true,
        keep_tail: false,
    },
];

pub fn find(slug: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.slug == slug)
}

/// Longest accepted path argument, in bytes.
const MAX_PATH_LEN: usize = 4096;
/// Bytes of stdout shown in HTML before the "troncato" note.
pub const DISPLAY_CAP: usize = 256 * 1024;
/// Bytes of stderr kept as `stderr_tail`.
const STDERR_TAIL: usize = 2048;

/// Validate an absolute filesystem path: no NUL/control characters, no
/// `..` component, bounded length.
pub fn validate_path(s: &str) -> Result<String, String> {
    use crate::i18n::{t, tf};
    if s.is_empty() {
        return Err(t("percorso non valido: vuoto"));
    }
    if s.len() > MAX_PATH_LEN {
        return Err(t("percorso non valido: troppo lungo"));
    }
    if s.chars().any(char::is_control) {
        return Err(t("percorso non valido: caratteri di controllo"));
    }
    let quoted = format!("{s:?}");
    if !s.starts_with('/') {
        return Err(tf(
            "percorso {0} non valido: deve essere assoluto",
            &[&quoted],
        ));
    }
    if FsPath::new(s)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
        || s.split('/').any(|p| p == "..")
    {
        return Err(tf("percorso {0} non valido: '..' non ammesso", &[&quoted]));
    }
    Ok(s.to_owned())
}

/// The allowed option matching `flag` in either form.
pub fn find_flag(tool: &Tool, flag: &str) -> Option<&'static Flag> {
    let flag = flag.trim();
    tool.flags
        .iter()
        .find(|f| f.long == flag || (!f.short.is_empty() && f.short == flag))
}

/// Build `[bin, prefix.., flag?, arg?]` or the validation message.
pub fn build_argv(tool: &Tool, bin: &str, flag: &str, arg: &str) -> Result<Vec<String>, String> {
    let mut argv = vec![bin.to_owned()];
    argv.extend(tool.prefix.iter().map(|s| (*s).to_owned()));
    let flag = flag.trim();
    if tool.flags.is_empty() {
        if !flag.is_empty() {
            return Err(crate::i18n::tf(
                "opzione {0} non ammessa",
                &[&format!("{flag:?}")],
            ));
        }
    } else {
        let chosen = if flag.is_empty() {
            find_flag(tool, "").unwrap_or(&tool.flags[0])
        } else {
            find_flag(tool, flag).ok_or_else(|| {
                crate::i18n::tf("opzione {0} non ammessa", &[&format!("{flag:?}")])
            })?
        };
        if !chosen.long.is_empty() {
            argv.push(chosen.long.to_owned());
        }
    }
    let arg = arg.trim();
    match tool.arg {
        ArgSpec::None => {
            if !arg.is_empty() {
                return Err(crate::i18n::t("questo strumento non accetta argomenti"));
            }
        }
        ArgSpec::Atom => argv.push(validate::validate_atom(arg)?),
        ArgSpec::OptAtom => {
            if !arg.is_empty() {
                argv.push(validate::validate_atom(arg)?);
            }
        }
        ArgSpec::Path => argv.push(validate_path(arg)?),
    }
    Ok(argv)
}

/// Command line for display: the binary without its directory.
pub(crate) fn display_cmd(argv: &[String]) -> String {
    let mut parts = argv.to_vec();
    if let Some(first) = parts.first_mut() {
        *first = FsPath::new(first.as_str())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| first.clone());
    }
    parts.join(" ")
}

pub(crate) fn tail_str(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut i = s.len() - max;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

fn head_str(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut i = max;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    &s[..i]
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/tools/{slug}", get(tool_page))
        .route("/tools/{slug}/job", post(tool_job))
        .route(
            "/api/v1/tools/{slug}",
            get(tool_api).layer(axum::middleware::from_fn(api::italian_api)),
        )
}

#[derive(Default, serde::Deserialize)]
pub struct ToolForm {
    #[serde(default)]
    arg: String,
    #[serde(default)]
    flag: String,
    #[serde(default)]
    path: String,
}

impl ToolForm {
    /// `path` is the qfile form field name; it aliases `arg`.
    fn arg(&self) -> &str {
        if self.arg.is_empty() {
            &self.path
        } else {
            &self.arg
        }
    }
}

struct ResultView {
    command: String,
    exit: i32,
    stdout: String,
    truncated: bool,
}

#[derive(Template)]
#[template(path = "tool.html")]
struct ToolPage {
    title: String,
    active: &'static str,
    slug: &'static str,
    tool_title: &'static str,
    desc: String,
    long: bool,
    takes_arg: bool,
    arg_required: bool,
    is_path: bool,
    flags: Vec<FlagView>,
    arg: String,
    flag: String,
    error: Option<String>,
    result: Option<ResultView>,
}

fn page(tool: &'static Tool, form: &ToolForm) -> ToolPage {
    ToolPage {
        title: crate::i18n::t("Strumenti"),
        active: "tools",
        slug: tool.slug,
        tool_title: tool.title,
        desc: spec_text(tool.desc),
        long: tool.long,
        takes_arg: tool.arg != ArgSpec::None,
        arg_required: matches!(tool.arg, ArgSpec::Atom | ArgSpec::Path),
        is_path: tool.arg == ArgSpec::Path,
        flags: tool.flags.iter().map(Flag::view).collect(),
        arg: form.arg().to_owned(),
        flag: find_flag(tool, &form.flag).map_or_else(|| form.flag.clone(), |f| f.long.to_owned()),
        error: None,
        result: None,
    }
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(crate::i18n::t("applet sconosciuto")),
    )
        .into_response()
}

async fn tool_page(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    // elogv moved to the dedicated /logs page.
    if slug == "elogv" {
        return Redirect::to("/logs").into_response();
    }
    let Some(tool) = find(&slug) else {
        return not_found();
    };
    let form = ToolForm {
        arg: q.get("arg").cloned().unwrap_or_default(),
        flag: q.get("flag").cloned().unwrap_or_default(),
        path: q.get("path").cloned().unwrap_or_default(),
    };
    let mut tpl = page(tool, &form);
    // Inline run: only for short applets, and only once the form was
    // submitted (an argument, `run=1`, or no argument to ask for).
    let submitted = tool.arg == ArgSpec::None
        || q.contains_key("run")
        || q.contains_key("arg")
        || q.contains_key("path");
    if tool.long || !submitted {
        return Html(render_html(tpl)).into_response();
    }
    let argv = match build_argv(tool, &state.config.sestante_bin, &form.flag, form.arg()) {
        Ok(a) => a,
        Err(msg) => {
            tpl.error = Some(msg);
            return (StatusCode::UNPROCESSABLE_ENTITY, Html(render_html(tpl))).into_response();
        }
    };
    match cli::run_read(&argv, api::READ_TIMEOUT_MS).await {
        Ok(out) => {
            let shown = if tool.keep_tail {
                tail_str(&out.stdout, DISPLAY_CAP)
            } else {
                head_str(&out.stdout, DISPLAY_CAP)
            };
            if out.exit != 0 || (out.stdout.trim().is_empty() && !out.stderr.trim().is_empty()) {
                let tail = tail_str(out.stderr.trim(), STDERR_TAIL);
                tpl.error = Some(if tail.is_empty() {
                    crate::i18n::tf("uscita con codice {0}", &[&out.exit])
                } else {
                    tail.to_owned()
                });
            }
            tpl.result = Some(ResultView {
                command: display_cmd(&argv),
                exit: out.exit,
                truncated: shown.len() < out.stdout.len(),
                stdout: shown.to_owned(),
            });
        }
        Err(e) => tpl.error = Some(e.to_string()),
    }
    Html(render_html(tpl)).into_response()
}

async fn tool_job(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Form(form): Form<ToolForm>,
) -> Response {
    let Some(tool) = find(&slug).filter(|t| t.long) else {
        return not_found();
    };
    match build_argv(tool, &state.config.sestante_bin, &form.flag, form.arg()) {
        Ok(argv) => {
            let id = state.jobs.create("tool", argv);
            Redirect::to(&format!("/queue?job={id}")).into_response()
        }
        Err(msg) => {
            let mut tpl = page(tool, &form);
            tpl.error = Some(msg);
            (StatusCode::UNPROCESSABLE_ENTITY, Html(render_html(tpl))).into_response()
        }
    }
}

async fn tool_api(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let err = |status: StatusCode, code: &str, message: String| {
        (
            status,
            Json(json!({ "error": { "code": code, "message": message } })),
        )
            .into_response()
    };
    let Some(tool) = find(&slug).filter(|t| !t.long) else {
        return err(StatusCode::NOT_FOUND, "not_found", "unknown applet".into());
    };
    let arg = q.get("arg").map(String::as_str).unwrap_or("");
    let flag = q.get("flag").map(String::as_str).unwrap_or("");
    let argv = match build_argv(tool, &state.config.sestante_bin, flag, arg) {
        Ok(a) => a,
        Err(m) => return err(StatusCode::UNPROCESSABLE_ENTITY, "invalid_arg", m),
    };
    match cli::run_read(&argv, api::READ_TIMEOUT_MS).await {
        Ok(out) => Json::<Value>(json!({
            "command": display_cmd(&argv),
            "exit": out.exit,
            "stdout": out.stdout,
            "stderr_tail": tail_str(out.stderr.trim(), STDERR_TAIL),
        }))
        .into_response(),
        Err(cli::CliError::Timeout) => err(
            StatusCode::GATEWAY_TIMEOUT,
            "timeout",
            cli::CliError::Timeout.to_string(),
        ),
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "cli_error",
            e.to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(slug: &str, flag: &str, arg: &str) -> Result<Vec<String>, String> {
        build_argv(find(slug).unwrap(), "/x/sestante", flag, arg)
    }

    #[test]
    fn exact_argv_per_applet() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            argv("qlist", "", "app-shells/bash").unwrap(),
            v(&["/x/sestante", "qlist", "app-shells/bash"])
        );
        assert_eq!(
            argv("qlist", "-I", "app-shells/bash").unwrap(),
            v(&["/x/sestante", "qlist", "--installed", "app-shells/bash"])
        );
        assert_eq!(
            argv("qlist", "--installed", "app-shells/bash").unwrap(),
            v(&["/x/sestante", "qlist", "--installed", "app-shells/bash"])
        );
        assert_eq!(
            argv("qlop", "-r", "").unwrap(),
            v(&["/x/sestante", "qlop", "--running"])
        );
        assert_eq!(
            argv("qlop", "--average", "app-shells/bash").unwrap(),
            v(&["/x/sestante", "qlop", "--average", "app-shells/bash"])
        );
        assert_eq!(
            argv("depends", "", "app-shells/bash").unwrap(),
            v(&["/x/sestante", "equery", "depends", "app-shells/bash"])
        );
        assert_eq!(argv("qsize", "", "").unwrap(), v(&["/x/sestante", "qsize"]));
        assert_eq!(
            argv("qlop", "", "").unwrap(),
            v(&["/x/sestante", "qlop", "--lastmerge"])
        );
        assert_eq!(
            argv("revdep-rebuild", "", "").unwrap(),
            v(&["/x/sestante", "revdep-rebuild", "--pretend"])
        );
        assert_eq!(
            argv("qfile", "", "/usr/bin/ssh").unwrap(),
            v(&["/x/sestante", "qfile", "/usr/bin/ssh"])
        );
    }

    #[test]
    fn rejects_bad_atoms() {
        for bad in [
            "app-shells/bash; rm -rf /",
            "a/b|c",
            "a/b$(x)",
            "`x`/y",
            "-I",
            "--help",
            "bash",
            "a b/c",
            "",
        ] {
            assert!(argv("eshowkw", "", bad).is_err(), "{bad:?}");
        }
        assert!(argv("qsize", "", "-f").is_err());
        assert!(argv("qcheck", "", "x/y&z").is_err());
    }

    #[test]
    fn rejects_bad_paths() {
        for bad in [
            "usr/bin/ssh",
            "../etc/passwd",
            "/usr/../etc/passwd",
            "/usr/bin/..",
            "-x",
            "--help",
            "/a\nb",
            "/a\0b",
            "",
        ] {
            assert!(argv("qfile", "", bad).is_err(), "{bad:?}");
        }
        assert!(argv("qfile", "", &format!("/{}", "a".repeat(5000))).is_err());
        assert!(argv("qfile", "", "/usr/lib/..foo/x").is_ok());
    }

    #[test]
    fn rejects_bad_flags_and_args() {
        assert!(argv("qlop", "-n", "").is_err());
        assert!(argv("qlop", "-l; ls", "").is_err());
        assert!(argv("qlop", "--last", "").is_err());
        assert!(argv("qlop", "--running=1", "").is_err());
        assert!(argv("qlist", "-v", "a/b").is_err());
        assert!(argv("eshowkw", "-I", "a/b").is_err());
        assert!(argv("elogv", "", "a/b").is_err());
        assert!(argv("revdep-rebuild", "", "a/b").is_err());
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let s = "è".repeat(10);
        assert_eq!(head_str(&s, 5).len(), 4);
        assert_eq!(tail_str(&s, 5).len(), 4);
    }
}
