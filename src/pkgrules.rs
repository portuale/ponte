//! Per-package Portage rules for the «Aggiornabile» badge (backlog P25):
//! `package.accept_keywords`, `package.unmask` and `package.mask` lines,
//! parsed once per request and matched against eix versions.
//!
//! Supported atoms: `cat/pkg`, `*/*`-style wildcards on a whole component,
//! `:slot[/subslot]`, and the version operators `= ~ >= > <= <` (with `=…*`
//! prefix globs). `::repo` and `[use]` parts are ignored.

use std::cmp::Ordering;
use std::collections::HashMap;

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
        let s = text.trim().split('[').next()?;
        let s = s.split("::").next()?;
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
        })
    }

    /// Both category and package are literal (not `*`).
    fn is_exact(&self) -> bool {
        self.cat != "*" && self.pkg != "*"
    }

    fn matches_cp(&self, cat: &str, pkg: &str) -> bool {
        (self.cat == "*" || self.cat == cat) && (self.pkg == "*" || self.pkg == pkg)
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
    unmask: Vec<Atom>,
    mask: Vec<Atom>,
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
    unmask: Vec<&'a Atom>,
    mask: Vec<&'a Atom>,
}

/// Effective keyword acceptance for one version.
struct Eff {
    stable: bool,
    testing: bool,
    any_stable: bool,
    any_testing: bool,
    all: bool,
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
                if is_unmask {
                    slot.unmask.push(atom);
                } else {
                    slot.mask.push(atom);
                }
            }
        }
        rules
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
            && self.wild.unmask.is_empty()
            && self.wild.mask.is_empty()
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
            ap.unmask
                .extend(set.unmask.iter().filter(|a| a.matches_cp(cat, pkg)));
            ap.mask
                .extend(set.mask.iter().filter(|a| a.matches_cp(cat, pkg)));
        }
        ap.keywords.sort_by_key(|r| r.seq);
        ap
    }
}

impl Applicable<'_> {
    /// Not masked once `package.unmask` / `package.mask` are applied on top
    /// of eix's `masked` (which already covers profile and `package.mask`).
    pub fn visible(&self, v: &VersionInfo) -> bool {
        if self
            .unmask
            .iter()
            .any(|a| a.matches_version(&v.version, &v.slot))
        {
            return true;
        }
        !v.masked
            && !self
                .mask
                .iter()
                .any(|a| a.matches_version(&v.version, &v.slot))
    }

    /// Keyword acceptance of `v`: the host's globals adjusted by the
    /// matching `package.accept_keywords` lines.
    pub fn keyword_ok(&self, v: &VersionInfo, accept: &Accept) -> bool {
        if self.keywords.is_empty() {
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
        let testing_kw = format!("~{}", accept.arch);
        let off_stable = format!("-{}", accept.arch);
        let off_testing = format!("-~{}", accept.arch);
        for rule in &self.keywords {
            if !rule.atom.matches_version(&v.version, &v.slot) {
                continue;
            }
            let default = [testing_kw.clone()];
            let words = if rule.keywords.is_empty() {
                &default[..]
            } else {
                &rule.keywords[..]
            };
            for w in words {
                match w.as_str() {
                    "**" => eff.all = true,
                    "*" => eff.any_stable = true,
                    "~*" => eff.any_testing = true,
                    "-*" => {
                        eff = Eff {
                            stable: false,
                            testing: false,
                            any_stable: false,
                            any_testing: false,
                            all: false,
                        }
                    }
                    w if w == testing_kw => {
                        eff.testing = true;
                        eff.stable = true;
                    }
                    w if w == accept.arch => eff.stable = true,
                    w if w == off_stable => eff.stable = false,
                    w if w == off_testing => eff.testing = false,
                    _ => {}
                }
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
}
