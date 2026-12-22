//! Atom validation for everything handed to the `portuale` subprocess.
//!
//! Atoms are allowlisted (never blocklisted): anything outside the shape is
//! rejected before any spawn, so no `sh -c` or metacharacter can smuggle a
//! second command in. Validation mirrors the design-spec allowlist
//! `^[a-z0-9][a-z0-9+_.-]*/[a-zA-Z0-9+_.-]+(/[0-9][^ ]*)?$`, implemented by
//! hand because `regex` is not a product dependency.

/// Validate `s` as a package atom; return it unchanged on success.
///
/// Rejects shell metacharacters (`;`, `&`, `|`, `$`, backtick, parentheses)
/// and any whitespace outright, then enforces the category/package (plus
/// optional `/version`) shape. Note: operator prefixes such as `=` or `>=`
/// are *not* accepted by this allowlist.
pub fn validate_atom(s: &str) -> Result<String, String> {
    if s.is_empty() {
        return Err("invalid atom: empty".to_owned());
    }
    // Portage: atoms never contain these; the CLI is always spawned without
    // a shell, but rejecting them here keeps error messages actionable and
    // makes accidental `sh -c` reuse safe.
    if s.contains([';', '&', '|', '$', '`', '(', ')']) || s.chars().any(char::is_whitespace) {
        return Err(format!("invalid atom {s:?}: shell metacharacters rejected"));
    }
    let (category, rest) = s
        .split_once('/')
        .ok_or_else(|| format!("invalid atom {s:?}: expected category/package"))?;
    let mut cat_chars = category.chars();
    match cat_chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return Err(format!("invalid atom {s:?}: bad category {category:?}")),
    }
    if !cat_chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+_.-".contains(c)) {
        return Err(format!("invalid atom {s:?}: bad category {category:?}"));
    }
    let (package, version) = match rest.split_once('/') {
        Some((p, v)) => (p, Some(v)),
        None => (rest, None),
    };
    if package.is_empty()
        || !package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+_.-".contains(c))
    {
        return Err(format!("invalid atom {s:?}: bad package {package:?}"));
    }
    if let Some(v) = version {
        // Mirrors `(/[0-9][^ ]*)?`: a leading digit, then anything but a
        // space (whitespace was already rejected globally above).
        if !matches!(v.chars().next(), Some(c) if c.is_ascii_digit()) || v.contains(' ') {
            return Err(format!("invalid atom {s:?}: bad version {v:?}"));
        }
    }
    Ok(s.to_owned())
}

/// Validate the `value` of a `POST /api/v1/config/{use,keywords,mask}`
/// body; returns it trimmed on success.
///
/// Values are file content, never a shell argv, so the critical rejections
/// are structural: a newline would smuggle extra lines into the package.*
/// file and a `#` would silently comment out the rest of the line (both
/// corrupt config semantics). Shell metacharacters are rejected too, so a
/// value can never become executable if it is ever interpolated. `<`, `>`,
/// `=`, `~`, `*`, and `?` stay allowed: mask values legitimately carry
/// version operators (`>=cat/pkg-1.0`). `kind` selects the per-file token
/// shape (`use`, `keywords`, or `mask`).
pub fn validate_config_value(kind: &str, value: &str) -> Result<String, String> {
    let trimmed = value.trim().to_owned();
    if trimmed.is_empty() {
        return Err("invalid value: empty".to_owned());
    }
    if trimmed.contains(['\n', '\r', '\0'])
        || trimmed.chars().any(|c| c.is_control())
        || trimmed.contains([';', '&', '|', '$', '`', '(', ')'])
        || trimmed.contains('#')
    {
        return Err(format!(
            "invalid value {value:?}: newlines, comments, and shell metacharacters rejected"
        ));
    }
    let bad_token = match kind {
        "use" => trimmed.split_whitespace().any(|tok| !is_use_token(tok)),
        "keywords" => trimmed.split_whitespace().any(|tok| !is_keyword_token(tok)),
        // Mask values are free-form constraints (`>=cat/pkg-1.0`); the
        // shared structural check above is the whole allowlist.
        _ => false,
    };
    if bad_token {
        return Err(format!(
            "invalid value {value:?}: not a valid {kind} token list"
        ));
    }
    Ok(trimmed)
}

/// One `package.use` flag: optional leading `-`, then a letter/digit/_
/// start and `[A-Za-z0-9_+@.-]` rest (`-server`, `abi_x86_64`; `@` may
/// only follow the first char, so a leading-`@set` form is rejected).
fn is_use_token(tok: &str) -> bool {
    let tok = tok.strip_prefix('-').unwrap_or(tok);
    let mut chars = tok.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || "+_@.-".contains(c))
}

/// One `package.keywords` token: optional `~`/`-` stability prefix, then
/// an arch (`~amd64`, `-amd64`, `amd64`) or glob (`**`, `-*`).
fn is_keyword_token(tok: &str) -> bool {
    let tok = tok.strip_prefix(['~', '-']).unwrap_or(tok);
    !tok.is_empty()
        && tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c) || c == '*')
}

// ---------------------------------------------------------------------
// Free-text extra arguments (architecture §2.1): shell-words tokenizer
// plus a per-class option validator. The text comes from the browser, so
// nothing here may be trusted: no expansion, no shell, every token is
// checked against an allowlist before it can reach an argv.
// ---------------------------------------------------------------------

/// Maximum number of tokens and bytes per token accepted from the field.
const MAX_EXTRA_TOKENS: usize = 64;
const MAX_TOKEN_LEN: usize = 256;
/// The agent's ceilings (`portuale-agent-proto`, private there): a higher
/// value only makes a job the agent refuses.
pub const MAX_JOBS: u32 = 16;
const MAX_BACKTRACK: u32 = 100;

/// A rejected extra-argument token: `{error: invalid_arg, index, token,
/// reason}` in the API, an inline message under the field in the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidArg {
    pub index: usize,
    pub token: String,
    pub reason: String,
}

impl InvalidArg {
    fn new(index: usize, token: &str, reason: impl Into<String>) -> Self {
        Self {
            index,
            token: token.to_owned(),
            reason: reason.into(),
        }
    }

    /// Human message for the UI and the API `message` field.
    pub fn message(&self) -> String {
        let token = format!("{:?}", self.token);
        crate::i18n::tf(
            "argomento {0} ({1}) non valido: {2}",
            &[&(self.index + 1), &token, &self.reason],
        )
    }
}

/// Split `text` into tokens with shell-words rules and nothing else:
/// whitespace separates; `'…'` is literal; inside `"…"` a backslash
/// escapes only `"` and `\`; outside quotes a backslash escapes the next
/// char. There is NO expansion (`$VAR`, `~`, globs, backticks, `$( )`
/// stay literal) and `; | & >` are ordinary characters that the
/// validator then rejects.
pub fn split_words(text: &str) -> Result<Vec<String>, InvalidArg> {
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            '\'' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => {
                            return Err(InvalidArg::new(
                                tokens.len(),
                                &cur,
                                crate::i18n::t("apice singolo non chiuso"),
                            ));
                        }
                    }
                }
            }
            '"' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.peek() {
                            Some(&n) if n == '"' || n == '\\' => {
                                cur.push(n);
                                chars.next();
                            }
                            _ => cur.push('\\'),
                        },
                        Some(ch) => cur.push(ch),
                        None => {
                            return Err(InvalidArg::new(
                                tokens.len(),
                                &cur,
                                crate::i18n::t("doppio apice non chiuso"),
                            ));
                        }
                    }
                }
            }
            '\\' => {
                in_token = true;
                match chars.next() {
                    Some(n) => cur.push(n),
                    None => {
                        return Err(InvalidArg::new(
                            tokens.len(),
                            &cur,
                            crate::i18n::t("backslash finale senza carattere"),
                        ));
                    }
                }
            }
            c => {
                in_token = true;
                cur.push(c);
            }
        }
        if tokens.len() > MAX_EXTRA_TOKENS {
            return Err(InvalidArg::new(
                MAX_EXTRA_TOKENS,
                "",
                crate::i18n::tf("troppi argomenti (massimo {0})", &[&MAX_EXTRA_TOKENS]),
            ));
        }
    }
    if in_token {
        tokens.push(cur);
    }
    if tokens.len() > MAX_EXTRA_TOKENS {
        return Err(InvalidArg::new(
            MAX_EXTRA_TOKENS,
            "",
            crate::i18n::tf("troppi argomenti (massimo {0})", &[&MAX_EXTRA_TOKENS]),
        ));
    }
    Ok(tokens)
}

#[derive(Clone, Copy)]
enum Val {
    /// Plain switch: `--opt=x` is an error.
    None,
    /// Required package atom.
    Atom,
    /// Integer in `1..=max`; `optional` allows a bare switch (`--jobs`).
    Int { max: u32, optional: bool },
    /// Positive finite number.
    Float,
    /// One of a fixed list.
    Enum(&'static [&'static str]),
}

struct OptSpec {
    long: &'static str,
    short: Option<char>,
    val: Val,
}

const fn opt(long: &'static str, short: Option<char>, val: Val) -> OptSpec {
    OptSpec { long, short, val }
}

/// Options accepted inside an update job (`emerge -uDN …`). Verified
/// against portuale's OPTIONS table naming (`mrg.rs`); anything missing
/// here is rejected, never passed through.
const UPDATE_OPTS: &[OptSpec] = &[
    opt("update", Some('u'), Val::None),
    opt("deep", Some('D'), Val::None),
    opt("newuse", Some('N'), Val::None),
    opt("changed-use", Some('U'), Val::None),
    opt("changed-deps", None, Val::None),
    opt("complete-graph", None, Val::None),
    opt("emptytree", Some('e'), Val::None),
    opt("keep-going", None, Val::None),
    opt("noreplace", Some('n'), Val::None),
    opt("oneshot", Some('1'), Val::None),
    opt("usepkg", Some('k'), Val::None),
    opt("usepkgonly", Some('K'), Val::None),
    opt("getbinpkg", Some('g'), Val::None),
    opt("getbinpkgonly", Some('G'), Val::None),
    opt("buildpkg", Some('b'), Val::None),
    opt("verbose", Some('v'), Val::None),
    opt("quiet", Some('q'), Val::None),
    opt("with-bdeps", None, Val::Enum(&["y", "n"])),
    opt("exclude", None, Val::Atom),
    opt(
        "jobs",
        Some('j'),
        Val::Int {
            max: MAX_JOBS,
            // The agent refuses `--jobs` without a number.
            optional: false,
        },
    ),
    opt("load-average", None, Val::Float),
    opt(
        "backtrack",
        None,
        Val::Int {
            max: MAX_BACKTRACK,
            optional: false,
        },
    ),
];

/// Options that would turn the update job into another class of command:
/// dedicated actions exist for them.
const CLASS_LONG: &[&str] = &[
    "sync",
    "unmerge",
    "depclean",
    "config",
    "prune",
    "clean",
    "search",
    "searchdesc",
    "info",
    "resume",
    "metadata",
    "regen",
    "deselect",
    "rage-clean",
    "check-news",
    "list-sets",
    "version",
    "help",
];
const CLASS_SHORT: &[char] = &['C', 'c', 'P', 's', 'S', 'h', 'V'];
/// Options the runner governs itself.
const GOVERNED_LONG: &[&str] = &["ask", "color", "pretend"];
const GOVERNED_SHORT: &[char] = &['a', 'p'];
/// Options that move the target system.
const TARGET_LONG: &[&str] = &["root", "config-root", "sysroot", "prefix", "eroot", "broot"];

fn class_reason() -> String {
    crate::i18n::t(
        "cambia il tipo di comando (per --sync, --unmerge, --depclean, --config esistono azioni dedicate)",
    )
}

fn governed_reason() -> String {
    crate::i18n::t("opzione gestita da ponte, non modificabile qui")
}

fn target_reason() -> String {
    crate::i18n::t("sposta il sistema bersaglio: non ammessa")
}

fn long_reason(name: &str) -> Option<String> {
    if CLASS_LONG.contains(&name) {
        Some(class_reason())
    } else if GOVERNED_LONG.contains(&name) {
        Some(governed_reason())
    } else if TARGET_LONG.contains(&name) {
        Some(target_reason())
    } else {
        None
    }
}

fn short_reason(c: char) -> Option<String> {
    if CLASS_SHORT.contains(&c) {
        Some(class_reason())
    } else if GOVERNED_SHORT.contains(&c) {
        Some(governed_reason())
    } else {
        None
    }
}

/// `NAME=value` (portage variable names): environment assignments are
/// never accepted in the field.
fn is_env_assignment(tok: &str) -> bool {
    match tok.split_once('=') {
        Some((name, _)) => {
            let mut chars = name.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// `@set` shape: `@` plus a lowercase-alphanumeric name (`@world`,
/// `@preserved-rebuild`). Existence is checked by portuale, not here.
fn validate_set(s: &str) -> bool {
    match s.strip_prefix('@') {
        Some(name) => {
            let mut chars = name.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
                && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
        }
        None => false,
    }
}

fn check_value(val: Val, name: &str, value: &str) -> Result<(), String> {
    match val {
        Val::None => Err(crate::i18n::tf("--{0} non accetta un valore", &[&name])),
        Val::Atom => validate_atom(value).map(|_| ()).map_err(|_| {
            crate::i18n::tf(
                "--{0} richiede un atomo categoria/pacchetto valido",
                &[&name],
            )
        }),
        Val::Int { max, .. } => match value.parse::<u32>() {
            Ok(n) if (1..=max).contains(&n) => Ok(()),
            _ => Err(crate::i18n::tf(
                "--{0} richiede un intero tra 1 e {1}",
                &[&name, &max],
            )),
        },
        Val::Float => match value.parse::<f64>() {
            Ok(n) if n.is_finite() && n > 0.0 => Ok(()),
            _ => Err(crate::i18n::tf(
                "--{0} richiede un numero positivo",
                &[&name],
            )),
        },
        Val::Enum(options) => {
            if options.contains(&value) {
                Ok(())
            } else {
                let list = options.join(", ");
                Err(crate::i18n::tf(
                    "--{0} richiede uno tra: {1}",
                    &[&name, &list],
                ))
            }
        }
    }
}

/// Validate tokenized extra arguments for an update job (class
/// `update`). Every token must be a known option of the allowlist (long,
/// short, `--opt=value`, `--opt value`, short clusters like `-uDN`), or a
/// positional atom/set. Returns the first offending token.
pub fn validate_update_argv(tokens: &[String]) -> Result<(), InvalidArg> {
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok.len() > MAX_TOKEN_LEN {
            return Err(InvalidArg::new(
                i,
                &tok[..32],
                crate::i18n::t("token troppo lungo"),
            ));
        }
        if tok.chars().any(char::is_control) {
            return Err(InvalidArg::new(
                i,
                tok,
                crate::i18n::t("caratteri di controllo non ammessi"),
            ));
        }
        if tok.contains([';', '|', '&', '>', '<', '$', '`', '(', ')']) {
            return Err(InvalidArg::new(
                i,
                tok,
                crate::i18n::t(
                    "metacarattere di shell: non c'è nessuna shell, il carattere resta letterale e non è ammesso",
                ),
            ));
        }
        if tok == "--" || tok == "-" {
            return Err(InvalidArg::new(
                i,
                tok,
                crate::i18n::t("separatore non ammesso"),
            ));
        }
        if let Some(rest) = tok.strip_prefix("--") {
            let (name, inline) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (rest, None),
            };
            if let Some(reason) = long_reason(name) {
                return Err(InvalidArg::new(i, tok, reason));
            }
            let Some(spec) = UPDATE_OPTS.iter().find(|o| o.long == name) else {
                return Err(InvalidArg::new(
                    i,
                    tok,
                    crate::i18n::t("opzione sconosciuta per questo comando"),
                ));
            };
            match (inline, spec.val) {
                (Some(v), val) => {
                    check_value(val, name, v).map_err(|r| InvalidArg::new(i, tok, r))?;
                }
                (None, Val::None) => {}
                (None, Val::Int { optional: true, .. }) => {
                    // `--jobs 4`: a following all-digit token is the value.
                    if let Some(next) = tokens.get(i + 1)
                        && !next.is_empty()
                        && next.chars().all(|c| c.is_ascii_digit())
                    {
                        check_value(spec.val, name, next)
                            .map_err(|r| InvalidArg::new(i + 1, next, r))?;
                        i += 1;
                    }
                }
                (None, val) => {
                    let Some(next) = tokens.get(i + 1) else {
                        return Err(InvalidArg::new(
                            i,
                            tok,
                            crate::i18n::tf("--{0} richiede un valore", &[&name]),
                        ));
                    };
                    check_value(val, name, next).map_err(|r| InvalidArg::new(i + 1, next, r))?;
                    i += 1;
                }
            }
        } else if tok.starts_with('-') {
            let cluster: Vec<char> = tok.chars().skip(1).collect();
            let mut k = 0;
            while k < cluster.len() {
                let c = cluster[k];
                if let Some(reason) = short_reason(c) {
                    return Err(InvalidArg::new(i, tok, reason));
                }
                let Some(spec) = UPDATE_OPTS.iter().find(|o| o.short == Some(c)) else {
                    return Err(InvalidArg::new(
                        i,
                        tok,
                        crate::i18n::tf("opzione corta sconosciuta: -{0}", &[&c]),
                    ));
                };
                if let Val::Int { .. } = spec.val {
                    // `-j4` or `-j 4` (digits only, never swallows an atom).
                    let attached: String = cluster[k + 1..].iter().collect();
                    if !attached.is_empty() {
                        check_value(spec.val, spec.long, &attached)
                            .map_err(|r| InvalidArg::new(i, tok, r))?;
                    } else if let Some(next) = tokens.get(i + 1)
                        && !next.is_empty()
                        && next.chars().all(|c| c.is_ascii_digit())
                    {
                        check_value(spec.val, spec.long, next)
                            .map_err(|r| InvalidArg::new(i + 1, next, r))?;
                        i += 1;
                    } else {
                        return Err(InvalidArg::new(
                            i,
                            tok,
                            crate::i18n::tf("--{0} richiede un valore", &[&spec.long]),
                        ));
                    }
                    break;
                }
                k += 1;
            }
        } else if is_env_assignment(tok) {
            return Err(InvalidArg::new(
                i,
                tok,
                crate::i18n::t("assegnazione d'ambiente non ammessa nel campo (niente VAR=valore)"),
            ));
        } else if tok.starts_with('@') {
            if !validate_set(tok) {
                return Err(InvalidArg::new(
                    i,
                    tok,
                    crate::i18n::t("set non valido (atteso @nome)"),
                ));
            }
        } else if let Err(e) = validate_atom(tok) {
            return Err(InvalidArg::new(
                i,
                tok,
                crate::i18n::tf("atteso un'opzione, un atomo o un @set ({0})", &[&e]),
            ));
        }
        i += 1;
    }
    Ok(())
}

/// Tokenize and validate the "Argomenti extra" field of an update job.
/// Empty/blank text is fine (no tokens). The returned vector goes
/// straight into an argv (`execve`, never `sh -c`).
pub fn parse_update_extra(text: &str) -> Result<Vec<String>, InvalidArg> {
    let tokens = split_words(text)?;
    validate_update_argv(&tokens)?;
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_shell_injection_atom() {
        assert!(validate_atom("; rm -rf /").is_err());
        assert!(validate_atom("sys-apps/portage").is_ok());
    }

    #[test]
    fn rejects_metacharacter_variants() {
        for bad in [
            "a/b|c",
            "a/b&c",
            "a/$(b)",
            "a/`b`",
            "a/b(c)",
            "sys-apps/port age",
            "sys-apps/portage\n",
            "",
            "=sys-apps/portage-3.0.66",
            ">=sys-apps/portage-3.0",
            "portage",
            "/portage",
            "Sys-Apps/portage",
            "sys-apps/",
        ] {
            assert!(validate_atom(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn accepts_plain_and_versioned_atoms() {
        for good in [
            "sys-apps/portage",
            "app-shells/bash",
            "x11-terms/gnome-terminal-3.52.2",
            "sys-kernel/gentoo-sources/6.6.21",
            "dev-libs/openssl-3.1.5",
        ] {
            assert_eq!(validate_atom(good).unwrap(), good);
        }
    }

    #[test]
    fn accepts_config_values_per_kind() {
        assert_eq!(
            validate_config_value("use", "  -server X abi_x86_64 ").unwrap(),
            "-server X abi_x86_64"
        );
        assert_eq!(
            validate_config_value("keywords", "~amd64").unwrap(),
            "~amd64"
        );
        assert_eq!(validate_config_value("keywords", "** -*").unwrap(), "** -*");
        assert_eq!(
            validate_config_value("mask", ">=sys-apps/hello-2.0").unwrap(),
            ">=sys-apps/hello-2.0"
        );
    }

    #[test]
    fn rejects_bad_config_values() {
        for (kind, bad) in [
            ("use", ""),
            ("use", "   "),
            ("use", "-server\nsys-apps/evil x"),
            ("use", "ok;evil"),
            ("use", "ok # comment"),
            ("use", "VIDEO_CARDS:intel"),
            ("keywords", "~amd64;evil"),
            ("keywords", ""),
            ("mask", ""),
            ("mask", "line1\nline2"),
            ("mask", "a#b"),
            ("mask", "has `backtick`"),
        ] {
            assert!(
                validate_config_value(kind, bad).is_err(),
                "{kind}:{bad:?} must be rejected"
            );
        }
    }

    fn extra(s: &str) -> Result<Vec<String>, InvalidArg> {
        parse_update_extra(s)
    }

    fn rejected(s: &str) -> InvalidArg {
        extra(s).expect_err(s)
    }

    #[test]
    fn getbinpkg_forms_are_accepted() {
        for ok in ["--getbinpkg", "-g", "--getbinpkgonly", "-G", "-gk"] {
            assert!(extra(ok).is_ok(), "{ok} must be accepted");
        }
        // They take no value.
        assert!(extra("--getbinpkg=y").is_err());
        assert!(extra("--getbinpkgonly=y").is_err());
    }

    #[test]
    fn split_words_follows_shell_words_without_expansion() {
        let w = |s: &str| split_words(s).unwrap();
        assert_eq!(w("  a   b "), vec!["a", "b"]);
        assert_eq!(
            w("--exclude 'dev-lang/rust'"),
            vec!["--exclude", "dev-lang/rust"]
        );
        assert_eq!(w(r#""a b" c"#), vec!["a b", "c"]);
        assert_eq!(w(r"a\ b"), vec!["a b"]);
        assert_eq!(w(r#""q\"x""#), vec![r#"q"x"#]);
        assert_eq!(w("''"), vec![""]);
        // No expansion: these stay literal.
        assert_eq!(
            w("$HOME ~ * `x` $(y)"),
            vec!["$HOME", "~", "*", "`x`", "$(y)"]
        );
        assert_eq!(w("a;b|c&d>e"), vec!["a;b|c&d>e"]);
        assert!(w("").is_empty());
    }

    #[test]
    fn split_words_rejects_unterminated_quotes() {
        assert!(split_words("'abc").is_err());
        assert!(split_words("\"abc").is_err());
        assert!(split_words("abc\\").is_err());
        let e = split_words("--deep 'oops").unwrap_err();
        assert_eq!(e.index, 1);
    }

    #[test]
    fn extra_accepts_valid_arguments() {
        for ok in [
            "",
            "   ",
            "--exclude dev-lang/rust --jobs 4",
            "--exclude=dev-lang/rust",
            "-j4",
            "-j 4",
            "--jobs=8",
            "--with-bdeps=y",
            "--with-bdeps n",
            "--load-average 3.5",
            "--backtrack=30",
            "-uDN",
            "--keep-going --usepkg",
            "sys-apps/portage @world",
            "--exclude 'dev-lang/rust'",
            "-v -q",
        ] {
            assert!(
                extra(ok).is_ok(),
                "{ok:?} must be accepted: {:?}",
                extra(ok)
            );
        }
        assert_eq!(
            extra("--exclude dev-lang/rust --jobs 4").unwrap(),
            vec!["--exclude", "dev-lang/rust", "--jobs", "4"]
        );
    }

    #[test]
    fn extra_rejects_shell_metacharacters_with_index_and_token() {
        for (text, idx, tok) in [
            ("--deep ; rm", 1, ";"),
            ("--deep | cat", 1, "|"),
            ("--deep & sleep", 1, "&"),
            ("--deep > /etc/passwd", 1, ">"),
            ("--deep $(id)", 1, "$(id)"),
            ("`id`", 0, "`id`"),
            ("--deep && x", 1, "&&"),
            ("--exclude a/b;c", 1, "a/b;c"),
        ] {
            let e = rejected(text);
            assert_eq!((e.index, e.token.as_str()), (idx, tok), "{text}");
        }
        // Quoted metacharacters are still literal characters: rejected.
        let e = rejected("'a;b'");
        assert_eq!((e.index, e.token.as_str()), (0, "a;b"));
    }

    #[test]
    fn extra_rejects_unknown_options() {
        for bad in [
            "--frobnicate",
            "--deep --nope=1",
            "-Z",
            "-uZ",
            "--Deep",
            "--",
            "-",
        ] {
            assert!(extra(bad).is_err(), "{bad:?} must be rejected");
        }
        let e = rejected("--deep --nope=1");
        assert_eq!((e.index, e.token.as_str()), (1, "--nope=1"));
        assert!(e.reason.contains("sconosciuta"));
    }

    #[test]
    fn extra_rejects_class_changing_options() {
        for bad in [
            "--sync",
            "--unmerge",
            "--depclean",
            "--config",
            "-C",
            "-c",
            "-uC",
            "--prune",
            "--clean",
            "--search",
            "--resume",
            "--deselect",
            "--sync=x",
        ] {
            let e = rejected(bad);
            assert!(
                e.reason.contains("cambia il tipo di comando"),
                "{bad:?}: {}",
                e.reason
            );
        }
    }

    #[test]
    fn extra_rejects_runner_governed_options() {
        for bad in [
            "--ask",
            "-a",
            "--color",
            "--color=y",
            "--pretend",
            "-p",
            "-uDa",
        ] {
            let e = rejected(bad);
            assert!(
                e.reason.contains("gestita da ponte"),
                "{bad:?}: {}",
                e.reason
            );
        }
    }

    #[test]
    fn extra_rejects_target_moving_options() {
        for bad in [
            "--root /mnt",
            "--root=/mnt",
            "--config-root=/x",
            "--sysroot /x",
            "--prefix=/home/u",
            "--eroot=/x",
            "--broot=/x",
        ] {
            let e = rejected(bad);
            assert!(
                e.reason.contains("sistema bersaglio"),
                "{bad:?}: {}",
                e.reason
            );
            assert_eq!(e.index, 0);
        }
    }

    #[test]
    fn extra_rejects_environment_assignments() {
        for bad in [
            "FOO=bar",
            "MAKEOPTS=-j99",
            "FEATURES=-sandbox",
            "_x=1",
            "A1=b",
        ] {
            let e = rejected(bad);
            assert!(e.reason.contains("assegnazione d'ambiente"), "{bad:?}");
        }
        let e = rejected("--deep USE=-ssl sys-apps/portage");
        assert_eq!((e.index, e.token.as_str()), (1, "USE=-ssl"));
    }

    #[test]
    fn extra_rejects_bad_positionals() {
        for bad in [
            "portage",
            "sys-apps",
            "/etc/passwd",
            "../x",
            "@",
            "@World",
            "@wor ld x",
            "=sys-apps/portage-1.0",
            "~/x",
            "*",
            "''",
        ] {
            assert!(extra(bad).is_err(), "{bad:?} must be rejected");
        }
        assert!(extra("@world").is_ok());
        assert!(extra("@preserved-rebuild").is_ok());
    }

    #[test]
    fn extra_rejects_bad_option_values() {
        for bad in [
            "--jobs",
            "-j",
            "--jobs=17",
            "--backtrack=101",
            "--jobs=0",
            "--jobs=999",
            "--jobs=x",
            "-j999",
            "--jobs=-1",
            "--load-average=0",
            "--load-average=nan",
            "--load-average",
            "--backtrack",
            "--backtrack=0",
            "--with-bdeps=maybe",
            "--exclude",
            "--exclude not-an-atom",
            "--exclude=a/b;c",
            "--deep=1",
        ] {
            assert!(extra(bad).is_err(), "{bad:?} must be rejected");
        }
        let e = rejected("--exclude");
        assert!(e.reason.contains("richiede un valore"));
        let e = rejected("--jobs 4 --exclude nope");
        assert_eq!((e.index, e.token.as_str()), (3, "nope"));
    }

    #[test]
    fn extra_rejects_control_chars_oversize_and_flood() {
        assert!(extra("'a\u{1}b'").is_err());
        assert!(extra(&"x".repeat(300)).is_err());
        let flood = "--deep ".repeat(100);
        let e = extra(&flood).unwrap_err();
        assert!(e.reason.contains("troppi"));
    }
}
