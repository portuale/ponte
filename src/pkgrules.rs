//! Per-package Portage rules for the «Aggiornabile» badge (backlog P25):
//! `package.accept_keywords`, `package.unmask` and `package.mask` lines,
//! parsed once per request and matched against eix versions.
//!
//! Supported atoms: `cat/pkg`, `*` globs anywhere in the category or package
//! name (`*/*`, `dev-python/foo-*`, `dev-python/py*`, `*/foo`),
//! `:slot[/subslot]`, `::repo` (matched against the repo of the eix version)
//! and the version operators `= ~ >= > <= <` (with `=…*` prefix globs).
//! An atom with a `[use]` part cannot be evaluated: eix gives no USE flags per
//! version and `equery uses` only the package's flags, not the version's. The
//! line is not applied; instead the versions it could cover are *uncertain*
//! (see [`Applicable::uncertain`]) and the badge is not shown for a slot with
//! an uncertain version newer than the installed one (backlog P34).
//!
//! `package.env` is supported only for `ACCEPT_KEYWORDS` (see
//! [`package_env_keywords`]).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;

use crate::eix::{Accept, VersionInfo, vercmp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    None,
    Eq,
    Tilde,
    Ge,
    Gt,
    Le,
    Lt,
}

/// A parsed package atom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Atom {
    op: Op,
    cat: String,
    pkg: String,
    version: Option<String>,
    glob: bool,
    slot: Option<String>,
    /// `::repo`: only versions from that repository.
    repo: Option<String>,
    /// The atom has a `[use]` part: not evaluable, see the module docs.
    use_dep: bool,
}

/// Simple glob: `*` matches any run of characters (also empty), everything
/// else is literal.
fn glob_match(pat: &str, text: &str) -> bool {
    if !pat.contains('*') {
        return pat == text;
    }
    let (p, t) = (pat.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// Slot without its `/subslot` part.
fn base(slot: &str) -> &str {
    slot.split('/').next().unwrap_or(slot)
}

/// Version part of `pkg-1.2.3-r1`; the package name keeps everything before.
fn split_version(pv: &str) -> Option<(&str, &str)> {
    let mut idx = pv.rfind('-')?;
    let tail = &pv[idx + 1..];
    if tail.len() > 1 && tail.starts_with('r') && tail[1..].bytes().all(|c| c.is_ascii_digit()) {
        idx = pv[..idx].rfind('-')?;
    }
    let (pkg, ver) = (&pv[..idx], &pv[idx + 1..]);
    (!pkg.is_empty() && ver.starts_with(|c: char| c.is_ascii_digit())).then_some((pkg, ver))
}

/// Version without a trailing `-rN`.
fn strip_revision(v: &str) -> &str {
    match v.rsplit_once("-r") {
        Some((r, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => r,
        _ => v,
    }
}

impl Atom {
    /// `None` for anything that is not a usable atom.
    pub fn parse(text: &str) -> Option<Atom> {
        let text = text.trim();
        let (s, use_dep) = match text.split_once('[') {
            Some((a, _)) => (a, true),
            None => (text, false),
        };
        let (s, repo) = match s.split_once("::") {
            Some((a, r)) => (a, Some(r.trim().to_owned()).filter(|r| !r.is_empty())),
            None => (s, None),
        };
        let (s, slot) = match s.split_once(':') {
            Some((a, b)) => (a, Some(b.trim_end_matches('=').to_owned())),
            None => (s, None),
        };
        let slot = slot.filter(|v| !v.is_empty() && v != "*");
        let (op, rest) = [
            (">=", Op::Ge),
            ("<=", Op::Le),
            (">", Op::Gt),
            ("<", Op::Lt),
            ("=", Op::Eq),
            ("~", Op::Tilde),
        ]
        .into_iter()
        .find_map(|(p, op)| s.strip_prefix(p).map(|r| (op, r)))
        .unwrap_or((Op::None, s));
        let (cat, pv) = rest.split_once('/')?;
        if cat.is_empty() || pv.is_empty() || pv.contains('/') {
            return None;
        }
        let (pkg, version, glob) = if op == Op::None {
            (pv, None, false)
        } else {
            let (pv, glob) = match pv.strip_suffix('*') {
                Some(p) if op == Op::Eq => (p, true),
                _ => (pv, false),
            };
            let (pkg, ver) = split_version(pv)?;
            (pkg, Some(ver.to_owned()), glob)
        };
        Some(Atom {
            op,
            cat: cat.to_owned(),
            pkg: pkg.to_owned(),
            version,
            glob,
            slot,
            repo,
            use_dep,
        })
    }

    /// Both category and package are literal (no `*`).
    fn is_exact(&self) -> bool {
        !self.cat.contains('*') && !self.pkg.contains('*')
    }

    fn matches_cp(&self, cat: &str, pkg: &str) -> bool {
        glob_match(&self.cat, cat) && glob_match(&self.pkg, pkg)
    }

    /// [`Atom::matches_version`] plus the `::repo` restriction; a version
    /// with an unknown (empty) repo is never covered by a repo atom.
    fn matches(&self, v: &VersionInfo) -> bool {
        if let Some(want) = &self.repo
            && *want != v.repo
        {
            return false;
        }
        self.matches_version(&v.version, &v.slot)
    }

    /// Does the atom cover `version` in `slot` (the package is already
    /// known to match)? An atom with a slot never covers an unknown slot.
    pub fn matches_version(&self, version: &str, slot: &str) -> bool {
        if let Some(want) = &self.slot {
            let ok = if want.contains('/') {
                want == slot
            } else {
                want == base(slot)
            };
            if !ok {
                return false;
            }
        }
        let Some(av) = &self.version else {
            return true;
        };
        match self.op {
            Op::None => true,
            Op::Eq if self.glob => version.starts_with(av.as_str()),
            Op::Eq => vercmp(version, av) == Ordering::Equal,
            Op::Tilde => vercmp(strip_revision(version), av) == Ordering::Equal,
            Op::Ge => vercmp(version, av) != Ordering::Less,
            Op::Gt => vercmp(version, av) == Ordering::Greater,
            Op::Le => vercmp(version, av) != Ordering::Greater,
            Op::Lt => vercmp(version, av) == Ordering::Less,
        }
    }
}

/// One `package.accept_keywords` line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct KwRule {
    /// Position among all keyword lines (file order matters for `-*`).
    seq: usize,
    atom: Atom,
    /// Empty means `~ARCH` of the host.
    keywords: Vec<String>,
}

#[derive(Debug, Default)]
struct CpRules {
    keywords: Vec<KwRule>,
    /// `package.env` lines that set `ACCEPT_KEYWORDS` (file order).
    env_kw: Vec<KwRule>,
    unmask: Vec<Atom>,
    mask: Vec<Atom>,
    /// Atoms with a `[use]` part from any file (never applied).
    uncertain: Vec<Atom>,
}

/// The three files, parsed and indexed by `category/package`.
#[derive(Debug, Default)]
pub struct PkgRules {
    by_cp: HashMap<String, CpRules>,
    /// Atoms with a `*` component (`*/*`, `dev-lang/*`).
    wild: CpRules,
}

/// Rules that apply to one package, in file order.
#[derive(Debug, Default)]
pub struct Applicable<'a> {
    keywords: Vec<&'a KwRule>,
    env_kw: Vec<&'a KwRule>,
    unmask: Vec<&'a Atom>,
    mask: Vec<&'a Atom>,
    uncertain: Vec<&'a Atom>,
}

/// Effective keyword acceptance for one version.
struct Eff {
    stable: bool,
    testing: bool,
    any_stable: bool,
    any_testing: bool,
    all: bool,
}

/// The host-arch keyword spellings a rule word is compared with.
struct Names<'a> {
    arch: &'a str,
    testing: String,
    off_stable: String,
    off_testing: String,
}

impl Eff {
    fn none() -> Eff {
        Eff {
            stable: false,
            testing: false,
            any_stable: false,
            any_testing: false,
            all: false,
        }
    }

    fn apply(&mut self, words: &[String], n: &Names) {
        for w in words {
            match w.as_str() {
                "**" => self.all = true,
                "*" => self.any_stable = true,
                "~*" => self.any_testing = true,
                "-*" => *self = Eff::none(),
                w if w == n.testing => {
                    self.testing = true;
                    self.stable = true;
                }
                w if w == n.arch => self.stable = true,
                w if w == n.off_stable => self.stable = false,
                w if w == n.off_testing => self.testing = false,
                _ => {}
            }
        }
    }
}

impl PkgRules {
    /// Build from the meaningful lines of the three files (comments and
    /// blank lines already dropped). Unparseable atoms are ignored.
    pub fn from_lines(keywords: &[String], unmask: &[String], mask: &[String]) -> Self {
        let mut rules = PkgRules::default();
        for (seq, line) in keywords.iter().enumerate() {
            let mut words = line.split_whitespace();
            let Some(atom) = words.next().and_then(Atom::parse) else {
                continue;
            };
            let slot = rules.slot_for(&atom);
            if atom.use_dep {
                slot.uncertain.push(atom);
                continue;
            }
            slot.keywords.push(KwRule {
                seq,
                atom,
                keywords: words.map(str::to_owned).collect(),
            });
        }
        for (lines, is_unmask) in [(unmask, true), (mask, false)] {
            for line in lines {
                let Some(atom) = line.split_whitespace().next().and_then(Atom::parse) else {
                    continue;
                };
                let slot = rules.slot_for(&atom);
                if atom.use_dep {
                    slot.uncertain.push(atom);
                } else if is_unmask {
                    slot.unmask.push(atom);
                } else {
                    slot.mask.push(atom);
                }
            }
        }
        rules
    }

    /// Add the `ACCEPT_KEYWORDS` that `package.env` assigns to atoms (see
    /// [`package_env_keywords`]): `ACCEPT_KEYWORDS` is incremental, so for
    /// the covered versions the words stack on the host's global keywords
    /// (`~amd64` alone adds testing to the already accepted `amd64`; `-*`
    /// in the value resets). Every covering line applies, in file order,
    /// and `package.accept_keywords` still applies on top.
    pub fn with_env_keywords(mut self, env: &[(String, Vec<String>)]) -> Self {
        for (seq, (atom, words)) in env.iter().enumerate() {
            let Some(atom) = Atom::parse(atom) else {
                continue;
            };
            if atom.use_dep {
                self.slot_for(&atom).uncertain.push(atom);
                continue;
            }
            self.slot_for(&atom).env_kw.push(KwRule {
                seq,
                atom,
                keywords: words.clone(),
            });
        }
        self
    }

    fn slot_for(&mut self, atom: &Atom) -> &mut CpRules {
        if atom.is_exact() {
            self.by_cp
                .entry(format!("{}/{}", atom.cat, atom.pkg))
                .or_default()
        } else {
            &mut self.wild
        }
    }

    pub fn is_empty(&self) -> bool {
        self.by_cp.is_empty()
            && self.wild.keywords.is_empty()
            && self.wild.env_kw.is_empty()
            && self.wild.unmask.is_empty()
            && self.wild.mask.is_empty()
            && self.wild.uncertain.is_empty()
    }

    /// Rules covering the package `cat/pkg` (cheap when there are none).
    pub fn for_cp(&self, cat: &str, pkg: &str) -> Applicable<'_> {
        let mut ap = Applicable::default();
        if self.is_empty() {
            return ap;
        }
        let exact = self.by_cp.get(&format!("{cat}/{pkg}"));
        for set in exact.into_iter().chain([&self.wild]) {
            ap.keywords
                .extend(set.keywords.iter().filter(|r| r.atom.matches_cp(cat, pkg)));
            ap.env_kw
                .extend(set.env_kw.iter().filter(|r| r.atom.matches_cp(cat, pkg)));
            ap.unmask
                .extend(set.unmask.iter().filter(|a| a.matches_cp(cat, pkg)));
            ap.mask
                .extend(set.mask.iter().filter(|a| a.matches_cp(cat, pkg)));
            ap.uncertain
                .extend(set.uncertain.iter().filter(|a| a.matches_cp(cat, pkg)));
        }
        ap.keywords.sort_by_key(|r| r.seq);
        ap.env_kw.sort_by_key(|r| r.seq);
        ap
    }
}

impl Applicable<'_> {
    /// A `[use]` line of some file could cover `v` (ignoring the USE part):
    /// whether `v` is masked or keyword-accepted cannot be known.
    pub fn uncertain(&self, v: &VersionInfo) -> bool {
        self.uncertain.iter().any(|a| a.matches(v))
    }

    /// Not masked once `package.unmask` / `package.mask` are applied on top
    /// of eix's `masked` (which already covers profile and `package.mask`).
    pub fn visible(&self, v: &VersionInfo) -> bool {
        if self.unmask.iter().any(|a| a.matches(v)) {
            return true;
        }
        !v.masked && !self.mask.iter().any(|a| a.matches(v))
    }

    /// Keyword acceptance of `v`: the host's globals adjusted by the
    /// matching `package.accept_keywords` lines.
    pub fn keyword_ok(&self, v: &VersionInfo, accept: &Accept) -> bool {
        if self.keywords.is_empty() && self.env_kw.is_empty() {
            // Common case, no allocation: only the host's globals count.
            return match crate::catalog::keyword_status(&v.keywords, &accept.arch).0 {
                "st" => true,
                "te" => accept.testing,
                _ => false,
            };
        }
        let mut eff = Eff {
            stable: true,
            testing: accept.testing,
            any_stable: false,
            any_testing: false,
            all: false,
        };
        let names = Names {
            arch: &accept.arch,
            testing: format!("~{}", accept.arch),
            off_stable: format!("-{}", accept.arch),
            off_testing: format!("-~{}", accept.arch),
        };
        // `package.env` stacks on the global keywords (incremental
        // variable): every covering line, in file order.
        for rule in &self.env_kw {
            if rule.atom.matches(v) {
                eff.apply(&rule.keywords, &names);
            }
        }
        for rule in &self.keywords {
            if !rule.atom.matches(v) {
                continue;
            }
            if rule.keywords.is_empty() {
                eff.apply(std::slice::from_ref(&names.testing), &names);
            } else {
                eff.apply(&rule.keywords, &names);
            }
        }
        if eff.all {
            return true;
        }
        let has = |f: fn(&str) -> bool| v.keywords.split_whitespace().any(f);
        match crate::catalog::keyword_status(&v.keywords, &accept.arch).0 {
            "st" if eff.stable => return true,
            "te" if eff.testing => return true,
            _ => {}
        }
        (eff.any_stable && has(|k| !k.starts_with(['-', '~'])))
            || (eff.any_testing && has(|k| k.starts_with('~')))
    }
}

/// Deepest directory nesting followed below a `package.*` directory.
const MAX_DIR_DEPTH: usize = 4;

/// Portage ignores hidden files and editor backups.
fn ignored_name(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || name.ends_with(".bak")
}

fn collect_files(dir: &Path, depth: usize, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(String, std::path::PathBuf)> = rd
        .filter_map(Result::ok)
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .filter(|(name, _)| !ignored_name(name))
        .collect();
    // Alphabetical, files and subdirectories together, like Portage.
    entries.sort();
    for (_, path) in entries {
        // `metadata` follows symlinks, as Portage does.
        match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => out.push(path),
            Ok(m) if m.is_dir() && depth < MAX_DIR_DEPTH => collect_files(&path, depth + 1, out),
            _ => {}
        }
    }
}

/// Meaningful lines (no blanks or `#` comments) of a `package.*` path: a
/// plain file, or a directory read recursively (at most [`MAX_DIR_DEPTH`]
/// levels below it, regular files only, alphabetical order, hidden files
/// and `~`/`.bak` backups skipped). A missing path yields no lines.
pub fn read_rule_lines(path: &Path) -> Vec<String> {
    read_rule_lines_labeled(path, usize::MAX)
        .0
        .into_iter()
        .map(|(_, line)| line)
        .collect()
}

/// [`read_rule_lines`] keeping the file each line comes from (the file name,
/// or for a directory its path relative to the directory's parent, e.g.
/// `package.use/sub/x`) and stopping at `max` lines. The flag tells whether
/// `path` is a directory. The Configurazione tab (P10) and the badge share
/// this reader so they never diverge.
pub fn read_rule_lines_labeled(path: &Path, max: usize) -> (Vec<(String, String)>, bool) {
    let is_dir = path.is_dir();
    let files = if is_dir {
        let mut v = Vec::new();
        collect_files(path, 0, &mut v);
        v
    } else {
        vec![path.to_path_buf()]
    };
    let base_dir = if is_dir { path.parent() } else { None };
    let mut out = Vec::new();
    for file in files {
        if out.len() >= max {
            break;
        }
        let label = match base_dir.and_then(|b| file.strip_prefix(b).ok()) {
            Some(rel) => rel.to_string_lossy().into_owned(),
            None => file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let content = std::fs::read_to_string(&file).unwrap_or_default();
        for line in content.lines().map(str::trim) {
            if !line.is_empty() && !line.starts_with('#') && out.len() < max {
                out.push((label.clone(), line.to_owned()));
            }
        }
    }
    (out, is_dir)
}

/// The `ACCEPT_KEYWORDS` words an env file (`/etc/portage/env/<name>`)
/// assigns, the last assignment winning; `None` when it does not set it or
/// needs shell evaluation. `$ACCEPT_KEYWORDS` / `${ACCEPT_KEYWORDS}` stand
/// for the host's global value; any other `$` makes the assignment unusable.
/// Nothing is executed. Other variables are ignored.
pub fn env_accept_keywords(content: &str, accept: &Accept) -> Option<Vec<String>> {
    let value = content
        .lines()
        .filter_map(crate::api::parse_make_conf_line)
        .filter(|(name, _)| name == "ACCEPT_KEYWORDS")
        .map(|(_, v)| v)
        .next_back()?;
    let mut words = Vec::new();
    for w in value.split_whitespace() {
        if w == "$ACCEPT_KEYWORDS" || w == "${ACCEPT_KEYWORDS}" {
            words.push(accept.arch.clone());
            if accept.testing {
                words.push(format!("~{}", accept.arch));
            }
        } else if w.contains(['$', '`']) {
            return None;
        } else {
            words.push(w.to_owned());
        }
    }
    Some(words)
}

/// `package.env` lines (`atom envfile…`) whose env files set
/// `ACCEPT_KEYWORDS`: `(atom, words)` in file order (with several env files
/// on a line their words stack, as the variable is incremental). Env file names are relative
/// to `env_dir`; absolute names and `..` are refused. Other variables are
/// ignored. Missing files yield an empty list.
pub fn package_env_keywords(
    package_env: &Path,
    env_dir: &Path,
    accept: &Accept,
) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for line in read_rule_lines(package_env) {
        let mut parts = line.split_whitespace();
        let Some(atom) = parts.next() else { continue };
        let mut words: Option<Vec<String>> = None;
        for name in parts {
            let safe = !name.starts_with('/') && name.split('/').all(|c| c != "..");
            if !safe {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(env_dir.join(name))
                && let Some(w) = env_accept_keywords(&text, accept)
            {
                words.get_or_insert_with(Vec::new).extend(w);
            }
        }
        if let Some(w) = words {
            out.push((atom.to_owned(), w));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Atom {
        Atom::parse(s).unwrap_or_else(|| panic!("{s} must parse"))
    }

    fn vi(version: &str, slot: &str, keywords: &str, masked: bool) -> VersionInfo {
        VersionInfo {
            version: version.into(),
            slot: slot.into(),
            keywords: keywords.into(),
            repo: String::new(),
            masked,
        }
    }

    fn vr(version: &str, repo: &str) -> VersionInfo {
        VersionInfo {
            repo: repo.into(),
            ..vi(version, "0", "~amd64", false)
        }
    }

    fn amd64(testing: bool) -> Accept {
        Accept {
            arch: "amd64".into(),
            testing,
        }
    }

    fn lines(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_atoms_with_operators_and_slots() {
        let x = a("dev-lang/python");
        assert_eq!(
            (x.op, x.cat.as_str(), x.pkg.as_str()),
            (Op::None, "dev-lang", "python")
        );
        let x = a(">=dev-lang/python-3.11.2-r1");
        assert_eq!(
            (x.op, x.pkg.as_str(), x.version.as_deref()),
            (Op::Ge, "python", Some("3.11.2-r1"))
        );
        let x = a("=dev-libs/foo-bar-2-1.2*");
        assert_eq!(
            (x.pkg.as_str(), x.version.as_deref(), x.glob),
            ("foo-bar-2", Some("1.2"), true)
        );
        assert_eq!(a("~sys-apps/x-1.0").op, Op::Tilde);
        let x = a("dev-lang/python:3.11");
        assert_eq!(x.slot.as_deref(), Some("3.11"));
        assert_eq!(
            a("dev-lang/python:3.11/3.11::gentoo[ssl]").slot.as_deref(),
            Some("3.11/3.11")
        );
        assert_eq!(a("dev-lang/python:*").slot, None);
        assert!(Atom::parse("python").is_none());
        assert!(Atom::parse(">=dev-lang/python").is_none());
        assert!(Atom::parse("").is_none());
    }

    #[test]
    fn matches_versions_and_slots() {
        assert!(a(">=app/x-1.2").matches_version("1.2", "0"));
        assert!(a(">=app/x-1.2").matches_version("1.10", "0"));
        assert!(!a(">app/x-1.2").matches_version("1.2-r0", "0"));
        assert!(a(">app/x-1.2").matches_version("1.2-r1", "0"));
        assert!(a("<app/x-1.2").matches_version("1.2_rc1", "0"));
        assert!(a("<=app/x-1.2").matches_version("1.2", "0"));
        assert!(a("=app/x-1.2").matches_version("1.2", "0"));
        assert!(!a("=app/x-1.2").matches_version("1.2-r1", "0"));
        assert!(a("=app/x-1.2*").matches_version("1.2.3", "0"));
        assert!(a("=app/x-1.2*").matches_version("1.2-r4", "0"));
        assert!(!a("=app/x-1.2*").matches_version("1.3", "0"));
        assert!(a("~app/x-1.2").matches_version("1.2-r3", "0"));
        assert!(!a("~app/x-1.2").matches_version("1.2.1", "0"));
        assert!(a("app/x:3.11").matches_version("9", "3.11/3.11"));
        assert!(!a("app/x:3.11").matches_version("9", "3.12"));
        assert!(!a("app/x:3.11").matches_version("9", ""));
        assert!(a("app/x:3.11/3.11").matches_version("9", "3.11/3.11"));
        assert!(!a("app/x:3.11/3.11").matches_version("9", "3.11/3.12"));
        assert!(a("app/x").matches_version("anything", "7"));
    }

    fn kw_ok(rules: &[&str], v: &VersionInfo, testing: bool) -> bool {
        PkgRules::from_lines(&lines(rules), &[], &[])
            .for_cp("app", "x")
            .keyword_ok(v, &amd64(testing))
    }

    #[test]
    fn keyword_lines_adjust_acceptance() {
        let t = vi("2", "0", "~amd64", false);
        let s = vi("1", "0", "amd64", false);
        assert!(!kw_ok(&[], &t, false));
        // A line without keywords means ~ARCH of the host.
        assert!(kw_ok(&["app/x"], &t, false));
        assert!(kw_ok(&["app/x ~amd64"], &t, false));
        // Other arch, other package, other version: no effect.
        assert!(!kw_ok(&["app/x ~arm64"], &t, false));
        assert!(!kw_ok(&["app/y ~amd64"], &t, false));
        assert!(!kw_ok(&[">=app/x-3 ~amd64"], &t, false));
        assert!(kw_ok(&[">=app/x-2 ~amd64"], &t, false));
        assert!(!kw_ok(&["app/x:1 ~amd64"], &t, false));
        assert!(kw_ok(&["app/x:0 ~amd64"], &t, false));
        // `**` accepts everything, even a version without keywords.
        assert!(kw_ok(&["app/x **"], &vi("9999", "0", "", false), false));
        // `*` = any stable keyword, `~*` = any testing keyword.
        assert!(kw_ok(&["app/x *"], &vi("2", "0", "arm64", false), false));
        assert!(!kw_ok(&["app/x *"], &vi("2", "0", "~arm64", false), false));
        assert!(kw_ok(&["app/x ~*"], &vi("2", "0", "~arm64", false), false));
        // `-*` drops the global acceptance (even stable ones).
        assert!(!kw_ok(&["app/x -*"], &s, true));
        assert!(kw_ok(&["app/x -* amd64"], &s, true));
        assert!(!kw_ok(&["app/x -* amd64"], &t, true));
        // Later lines win; `-~amd64` removes testing again.
        assert!(!kw_ok(&["app/x ~amd64", "app/x -~amd64"], &t, true));
        // Wildcard atoms apply to every package, in file order.
        assert!(kw_ok(&["*/* ~amd64"], &t, false));
        assert!(!kw_ok(&["*/* ~amd64", "app/x -*"], &t, false));
        assert!(kw_ok(&["app/x -*", "app/* ~amd64"], &t, false));
    }

    #[test]
    fn minus_star_and_arch_words_follow_portage_semantics() {
        let t = vi("2", "0", "~amd64", false);
        let s = vi("1", "0", "amd64", false);
        let other = vi("3", "0", "arm64", false);
        // `-*` clears the host's stable keywords too, for that package only.
        assert!(kw_ok(&[], &s, false));
        assert!(!kw_ok(&["app/x -*"], &s, false));
        assert!(!kw_ok(&["app/x -*"], &s, true));
        assert!(!kw_ok(&["app/x -*"], &t, true));
        // ... and a bare `-*` does not leak to other packages.
        let r = PkgRules::from_lines(&lines(&["app/x -*"]), &[], &[]);
        assert!(r.for_cp("app", "y").keyword_ok(&s, &amd64(false)));
        // `-*` also drops what an earlier line granted (`**`, `*`, `~*`).
        assert!(!kw_ok(&["app/x **", "app/x -*"], &other, false));
        assert!(!kw_ok(&["app/x *", "app/x -*"], &other, false));
        assert!(!kw_ok(&["app/x ~*", "app/x -*"], &t, false));
        // `-* arch`: only stable of the host arch.
        assert!(kw_ok(&["app/x -* amd64"], &s, true));
        assert!(!kw_ok(&["app/x -* amd64"], &t, true));
        // `-* ~arch`: `~arch` implies `arch`, so stable and testing pass.
        assert!(kw_ok(&["app/x -* ~amd64"], &s, false));
        assert!(kw_ok(&["app/x -* ~amd64"], &t, false));
        assert!(!kw_ok(&["app/x -* ~amd64"], &other, false));
        // `~arch` implies `arch` also on a stable host without the line.
        assert!(kw_ok(&["app/x ~amd64"], &s, false));
        // `-arch`: removes stable, a still-accepted `~arch` keeps testing.
        assert!(!kw_ok(&["app/x -amd64"], &s, false));
        assert!(!kw_ok(&["app/x -amd64"], &s, true));
        assert!(kw_ok(&["app/x -amd64"], &t, true));
        assert!(!kw_ok(&["app/x -amd64"], &t, false));
        // `-~arch`: removes testing only, stable stays.
        assert!(!kw_ok(&["app/x -~amd64"], &t, true));
        assert!(kw_ok(&["app/x -~amd64"], &s, true));
        // Words apply in order, across lines too.
        assert!(!kw_ok(&["app/x ~amd64 -amd64 -~amd64"], &t, false));
        assert!(!kw_ok(&["app/x ~amd64 -amd64 -~amd64"], &s, false));
        assert!(kw_ok(&["app/x -~amd64 ~amd64"], &t, false));
        assert!(kw_ok(&["app/x -amd64", "app/x ~amd64"], &s, false));
        // Another arch's words never touch the host.
        assert!(kw_ok(&["app/x -arm64 -~arm64"], &s, true));
        assert!(!kw_ok(&["app/x ~arm64"], &t, false));
        // A `-*` in a wildcard line then a specific line re-grants.
        assert!(kw_ok(&["*/* -*", "app/x amd64"], &s, false));
        assert!(!kw_ok(&["*/* -*", "app/x amd64"], &t, false));
    }

    #[test]
    fn labeled_reader_shares_rules_and_caps_lines() {
        let d = tmpdir("labeled");
        let root = d.join("package.use");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(
            root.join("b"),
            "b1
b2
",
        )
        .unwrap();
        std::fs::write(
            root.join("sub/y"),
            "# c
y1
",
        )
        .unwrap();
        std::fs::write(
            root.join(".hid"),
            "h
",
        )
        .unwrap();
        std::fs::write(
            root.join("x~"),
            "bk
",
        )
        .unwrap();
        let (rows, is_dir) = read_rule_lines_labeled(&root, 500);
        assert!(is_dir);
        let got: Vec<(&str, &str)> = rows.iter().map(|(f, l)| (f.as_str(), l.as_str())).collect();
        assert_eq!(
            got,
            [
                ("package.use/b", "b1"),
                ("package.use/b", "b2"),
                ("package.use/sub/y", "y1")
            ]
        );
        // The badge reader sees exactly the same lines.
        assert_eq!(read_rule_lines(&root), ["b1", "b2", "y1"]);
        // The cap stops the reading.
        assert_eq!(read_rule_lines_labeled(&root, 2).0.len(), 2);
        // A plain file is labeled by its name; a missing path is empty.
        let (rows, is_dir) = read_rule_lines_labeled(&root.join("b"), 500);
        assert!(!is_dir);
        assert_eq!(rows[0].0, "b");
        assert!(read_rule_lines_labeled(&d.join("nope"), 500).0.is_empty());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn unmask_and_mask_override_eix_flag() {
        let masked = vi("2", "0", "amd64", true);
        let open = vi("1", "0", "amd64", false);
        let rules =
            PkgRules::from_lines(&[], &lines(&[">=app/x-2"]), &lines(&["app/x:0", "app/y"]));
        let ap = rules.for_cp("app", "x");
        // package.unmask wins over eix `masked` and over package.mask.
        assert!(ap.visible(&masked));
        // package.mask hides what eix reports visible.
        assert!(!ap.visible(&open));
        let none = PkgRules::default();
        assert!(!none.for_cp("app", "x").visible(&masked));
        assert!(none.for_cp("app", "x").visible(&open));
        assert!(rules.for_cp("app", "z").visible(&open));
    }

    #[test]
    fn glob_matching() {
        assert!(glob_match("foo-*", "foo-bar"));
        assert!(glob_match("foo-*", "foo-"));
        assert!(!glob_match("foo-*", "foo"));
        assert!(glob_match("py*", "python"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("*foo", "xfoo"));
        assert!(!glob_match("*foo", "foox"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
        assert!(glob_match("a**", "a"));
        assert!(!glob_match("foo", "foo2"));
    }

    #[test]
    fn partial_name_globs_match_packages() {
        let x = a("dev-python/foo-*");
        assert!(x.matches_cp("dev-python", "foo-bar") && x.matches_cp("dev-python", "foo-"));
        assert!(!x.matches_cp("dev-python", "foo") && !x.matches_cp("dev-lang", "foo-bar"));
        assert!(!x.is_exact());
        let x = a("dev-python/py*");
        assert!(x.matches_cp("dev-python", "pytest") && !x.matches_cp("dev-python", "numpy"));
        let x = a("*/foo");
        assert!(x.matches_cp("app-misc", "foo") && !x.matches_cp("app-misc", "foo2"));
        let x = a("dev-*/foo");
        assert!(x.matches_cp("dev-libs", "foo") && !x.matches_cp("app-libs", "foo"));
        // With an operator the name glob stays in the package part.
        let x = a(">=dev-python/py*-1.0");
        assert!(x.matches_cp("dev-python", "pytest") && x.matches_version("1.1", "0"));
        assert!(!x.matches_version("0.9", "0"));
        // Through the rule index: keyword line on a glob covers the package.
        let t = vi("2", "0", "~amd64", false);
        let rules = PkgRules::from_lines(&lines(&["app/x-* ~amd64"]), &[], &[]);
        assert!(rules.for_cp("app", "x-y").keyword_ok(&t, &amd64(false)));
        assert!(!rules.for_cp("app", "x").keyword_ok(&t, &amd64(false)));
        assert!(!rules.for_cp("app", "z-y").keyword_ok(&t, &amd64(false)));
    }

    #[test]
    fn repo_atoms_limit_the_rule() {
        let x = a("app/x::guru");
        assert_eq!(x.repo.as_deref(), Some("guru"));
        assert!(x.matches(&vr("1", "guru")));
        assert!(!x.matches(&vr("1", "gentoo")));
        assert!(!x.matches(&vr("1", "")), "unknown repo never matches");
        assert!(a("app/x").matches(&vr("1", "")));
        let x = a(">=app/x-1:0::gentoo");
        assert!(x.matches(&vr("2", "gentoo")) && !x.matches(&vr("2", "guru")));
        let t_guru = vr("2", "guru");
        let t_gentoo = vr("2", "gentoo");
        let rules = PkgRules::from_lines(&lines(&["app/x::guru ~amd64"]), &[], &[]);
        let ap = rules.for_cp("app", "x");
        assert!(ap.keyword_ok(&t_guru, &amd64(false)));
        assert!(!ap.keyword_ok(&t_gentoo, &amd64(false)));
        let rules = PkgRules::from_lines(&[], &[], &lines(&["app/x::guru"]));
        let ap = rules.for_cp("app", "x");
        assert!(!ap.visible(&t_guru) && ap.visible(&t_gentoo));
    }

    #[test]
    fn use_dependency_lines_are_ignored_explicitly() {
        assert!(a("app/x[ssl]").use_dep);
        assert!(!a("app/x").use_dep);
        let t = vi("2", "0", "~amd64", false);
        let masked = vi("2", "0", "amd64", true);
        let rules = PkgRules::from_lines(
            &lines(&["app/x[ssl] ~amd64"]),
            &lines(&["app/x[ssl]"]),
            &lines(&["app/x[ssl]", "app/x:0[-ssl]"]),
        );
        assert!(!rules.is_empty());
        let ap = rules.for_cp("app", "x");
        assert!(ap.uncertain(&t) && ap.uncertain(&masked));
        assert!(!rules.for_cp("app", "y").uncertain(&t));
        assert!(!ap.keyword_ok(&t, &amd64(false)), "must not apply to all");
        assert!(!ap.visible(&masked));
        assert!(ap.visible(&vi("1", "0", "amd64", false)));
    }

    #[test]
    fn env_accept_keywords_parses_assignments_only() {
        let acc = amd64(false);
        let w = |c: &str| env_accept_keywords(c, &acc);
        assert_eq!(
            w("ACCEPT_KEYWORDS=\"~amd64\"\n"),
            Some(vec!["~amd64".into()])
        );
        assert_eq!(w("CFLAGS=-O3\n"), None);
        assert_eq!(
            w("export ACCEPT_KEYWORDS='amd64 ~amd64'\nACCEPT_KEYWORDS=amd64"),
            Some(vec!["amd64".into()])
        );
        assert_eq!(
            w("ACCEPT_KEYWORDS=\"${ACCEPT_KEYWORDS} ~amd64\""),
            Some(vec!["amd64".into(), "~amd64".into()])
        );
        assert_eq!(w("ACCEPT_KEYWORDS=\"$(echo x)\""), None);
        assert_eq!(w("ACCEPT_KEYWORDS=\"\"\n"), Some(vec![]));
    }

    #[test]
    fn package_env_stacks_on_global_keywords_for_covered_packages() {
        let t = vi("2", "0", "~amd64", false);
        let s = vi("1", "0", "amd64", false);
        let env = |atom: &str, words: &[&str]| {
            vec![(
                atom.to_owned(),
                words.iter().map(|w| (*w).to_owned()).collect(),
            )]
        };
        let rules = |env: &[(String, Vec<String>)]| PkgRules::default().with_env_keywords(env);
        // Stable host, env turns testing on for app/x only; `~amd64` alone
        // still accepts the stable versions (it implies `amd64`).
        let r = rules(&env("app/x", &["~amd64"]));
        assert!(r.for_cp("app", "x").keyword_ok(&t, &amd64(false)));
        assert!(r.for_cp("app", "x").keyword_ok(&s, &amd64(false)));
        assert!(!r.for_cp("app", "y").keyword_ok(&t, &amd64(false)));
        // Incremental: `amd64` does not take away the host's testing.
        let r = rules(&env("app/x", &["amd64"]));
        assert!(r.for_cp("app", "x").keyword_ok(&t, &amd64(true)));
        // `-*` resets, so the package is pinned to what follows.
        let r = rules(&env("app/x", &["-*", "amd64"]));
        assert!(!r.for_cp("app", "x").keyword_ok(&t, &amd64(true)));
        assert!(r.for_cp("app", "x").keyword_ok(&s, &amd64(true)));
        assert!(r.for_cp("app", "y").keyword_ok(&t, &amd64(true)));
        // `-~amd64` removes testing only for the covered package.
        let r = rules(&env("app/x", &["-~amd64"]));
        assert!(!r.for_cp("app", "x").keyword_ok(&t, &amd64(true)));
        // Versioned atom: other versions keep the host's keywords.
        let r = rules(&env(">=app/x-3", &["~amd64"]));
        assert!(!r.for_cp("app", "x").keyword_ok(&t, &amd64(false)));
        // package.accept_keywords still applies on top of the env value.
        let r = PkgRules::from_lines(&lines(&["app/x ~amd64"]), &[], &[])
            .with_env_keywords(&env("app/x", &["-*", "amd64"]));
        assert!(r.for_cp("app", "x").keyword_ok(&t, &amd64(false)));
        // Every covering line stacks, in file order.
        let mut e = env("app/x", &["~amd64"]);
        e.extend(env("app/*", &["-~amd64"]));
        let r = rules(&e);
        assert!(!r.for_cp("app", "x").keyword_ok(&t, &amd64(false)));
        let mut e = env("app/x", &["-~amd64"]);
        e.extend(env("app/*", &["~amd64"]));
        let r = rules(&e);
        assert!(r.for_cp("app", "x").keyword_ok(&t, &amd64(false)));
        // [use] atoms are ignored.
        let r = rules(&env("app/x[ssl]", &["~amd64"]));
        assert!(!r.for_cp("app", "x").keyword_ok(&t, &amd64(false)));
    }

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ponte-pkgrules-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn rule_lines_read_nested_directories_in_order() {
        let d = tmpdir("nested");
        let w = |rel: &str, text: &str| {
            let p = d.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        w("b", "b1\n");
        w("a/z", "a-z\n# c\n\n");
        w("a/sub/y", "a-sub-y\n");
        w("a/.hidden", "hidden\n");
        w("a/old~", "backup\n");
        w("a/old.bak", "backup\n");
        w(".dot/f", "hidden-dir\n");
        w("c/1/2/3/ok", "depth4\n");
        w("c/1/2/3/4/too-deep", "depth5\n");
        assert_eq!(
            read_rule_lines(&d),
            ["a-sub-y", "a-z", "b1", "depth4"],
            "alphabetical, files and dirs together"
        );
        // A plain file is read as is; a missing path gives nothing.
        assert_eq!(read_rule_lines(&d.join("b")), ["b1"]);
        assert!(read_rule_lines(&d.join("nope")).is_empty());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn package_env_reads_files_and_env_dir() {
        let d = tmpdir("env");
        std::fs::create_dir_all(d.join("env/sub")).unwrap();
        std::fs::write(
            d.join("env/testing"),
            "ACCEPT_KEYWORDS=\"~amd64\"\nCFLAGS=-O0\n",
        )
        .unwrap();
        std::fs::write(d.join("env/sub/flags"), "CFLAGS=-O0\n").unwrap();
        std::fs::write(d.join("env/stable"), "ACCEPT_KEYWORDS=-~amd64\n").unwrap();
        std::fs::write(
            d.join("package.env"),
            "# c\napp/x testing\napp/y sub/flags\napp/z testing stable\napp/w ../env/testing\napp/v missing\n",
        )
        .unwrap();
        let got = package_env_keywords(&d.join("package.env"), &d.join("env"), &amd64(false));
        assert_eq!(
            got,
            vec![
                ("app/x".to_owned(), vec!["~amd64".to_owned()]),
                (
                    "app/z".to_owned(),
                    vec!["~amd64".to_owned(), "-~amd64".to_owned()]
                ),
            ]
        );
        // package.env may also be a directory.
        std::fs::create_dir_all(d.join("pe")).unwrap();
        std::fs::write(d.join("pe/10"), "app/x testing\n").unwrap();
        let got = package_env_keywords(&d.join("pe"), &d.join("env"), &amd64(false));
        assert_eq!(got.len(), 1);
        assert!(package_env_keywords(&d.join("none"), &d.join("env"), &amd64(false)).is_empty());
        std::fs::remove_dir_all(&d).ok();
    }
}
