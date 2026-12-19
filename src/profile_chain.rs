//! The profile chain without running anything (backlog P33): `repo:path`
//! parents resolved through `repos.conf`, the order of the layers and the
//! profile's own value of the incremental variables rebuilt from the
//! `make.defaults` files. Everything is a plain file read; nothing is ever
//! executed and any doubt makes the caller fall back.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Directories of the profile chain (watcher and reconstruction).
pub(crate) const MAX_PROFILE_DIRS: usize = 24;
/// Largest file read (repos.conf, make.defaults).
const MAX_FILE: u64 = 1 << 20;
/// Most files read from a `repos.conf/` directory.
const MAX_REPOS_CONF_FILES: usize = 64;
/// Most repositories whose `metadata/news` is watched.
pub(crate) const MAX_NEWS_REPOS: usize = 32;

/// `PONTE_REPOS_CONF` (file or directory), default `/etc/portage/repos.conf`.
pub(crate) fn repos_conf_path() -> PathBuf {
    PathBuf::from(
        std::env::var("PONTE_REPOS_CONF").unwrap_or_else(|_| "/etc/portage/repos.conf".to_owned()),
    )
}

/// `PONTE_PROFILE_REPOS` (colon separated), default `/var/db/repos/gentoo`.
pub(crate) fn extra_repos() -> Vec<PathBuf> {
    std::env::var("PONTE_PROFILE_REPOS")
        .unwrap_or_else(|_| "/var/db/repos/gentoo".to_owned())
        .split(':')
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Regular file of at most [`MAX_FILE`] bytes, read as text.
fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Files of a `repos.conf`: the file itself or the visible regular files of
/// the directory, sorted by name.
pub(crate) fn repos_conf_files(path: &Path) -> Vec<PathBuf> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => {
            let mut files: Vec<PathBuf> = std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| {
                    let n = e.file_name();
                    let n = n.to_string_lossy();
                    !n.starts_with('.') && !n.ends_with('~')
                })
                .map(|e| e.path())
                .collect();
            files.sort();
            files.truncate(MAX_REPOS_CONF_FILES);
            files
        }
        Ok(_) => vec![path.to_path_buf()],
        Err(_) => Vec::new(),
    }
}

/// `location` of every `[section]` of a repos.conf text (`[DEFAULT]`
/// skipped), in order of appearance.
pub(crate) fn parse_repos_conf(text: &str) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut section: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = name.trim();
            section = (!name.is_empty() && name != "DEFAULT").then(|| name.to_owned());
            continue;
        }
        let (Some(name), Some((key, value))) = (&section, line.split_once('=')) else {
            continue;
        };
        let value = value.trim();
        if key.trim() == "location" && !value.is_empty() {
            out.retain(|(n, _)| n != name);
            out.push((name.clone(), PathBuf::from(value)));
        }
    }
    out
}

/// Repository name -> `profiles/` directory.
pub(crate) struct Repos {
    locations: Vec<(String, PathBuf)>,
    fallback: Vec<PathBuf>,
}

impl Repos {
    /// From `PONTE_REPOS_CONF` and `PONTE_PROFILE_REPOS`.
    pub(crate) fn load() -> Self {
        Self::from_paths(&repos_conf_path(), extra_repos())
    }

    pub(crate) fn from_paths(conf: &Path, fallback: Vec<PathBuf>) -> Self {
        let mut locations: Vec<(String, PathBuf)> = Vec::new();
        for file in repos_conf_files(conf) {
            if let Some(text) = read_small(&file) {
                for (name, loc) in parse_repos_conf(&text) {
                    locations.retain(|(n, _)| *n != name);
                    locations.push((name, loc));
                }
            }
        }
        Self {
            locations,
            fallback,
        }
    }

    /// `metadata/news` of every known repository (`repos.conf` locations,
    /// then `PONTE_PROFILE_REPOS`), without repeats, at most
    /// [`MAX_NEWS_REPOS`]. Not checked for existence: a missing directory
    /// costs one failed `stat` and starts counting when it appears.
    pub(crate) fn news_dirs(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for root in self
            .locations
            .iter()
            .map(|(_, l)| l)
            .chain(self.fallback.iter())
        {
            let dir = root.join("metadata/news");
            if out.len() < MAX_NEWS_REPOS && !out.contains(&dir) {
                out.push(dir);
            }
        }
        out
    }

    /// `profiles/` of `repo`: its `location` in repos.conf, else a
    /// `PONTE_PROFILE_REPOS` entry with that directory name, else
    /// `/var/db/repos/<repo>`.
    pub(crate) fn profiles_dir(&self, repo: &str) -> Option<PathBuf> {
        if repo.is_empty() || repo.contains('/') || repo == "." || repo == ".." {
            return None;
        }
        let root = self
            .locations
            .iter()
            .find(|(n, _)| n == repo)
            .map(|(_, l)| l.clone())
            .or_else(|| {
                self.fallback
                    .iter()
                    .find(|p| p.file_name().is_some_and(|n| n == repo))
                    .cloned()
            })
            .unwrap_or_else(|| Path::new("/var/db/repos").join(repo));
        Some(root.join("profiles"))
    }
}

/// Parent directories (canonical) of a profile directory from its `parent`
/// file, relative or `repo:path`. The flag is false when the file was
/// unreadable or a line could not be resolved (the list holds the rest).
pub(crate) fn parent_dirs(dir: &Path, repos: &Repos) -> (Vec<PathBuf>, bool) {
    let file = dir.join("parent");
    let text = match std::fs::metadata(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), true),
        _ => read_small(&file),
    };
    let Some(text) = text else {
        return (Vec::new(), false);
    };
    let mut ok = true;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let target = match line.split_once(':') {
            Some((repo, rel)) => repos.profiles_dir(repo).map(|p| p.join(rel)),
            None => Some(dir.join(line)),
        };
        match target.and_then(|t| std::fs::canonicalize(t).ok()) {
            Some(p) => out.push(p),
            None => ok = false,
        }
    }
    (out, ok)
}

/// Layers of the chain from the farthest parent to the active profile
/// (`parent` order, a parent's own parents first). `None` on a cycle, an
/// unresolvable parent or more than [`MAX_PROFILE_DIRS`] layers.
pub(crate) fn chain_order(start: &Path, repos: &Repos) -> Option<Vec<PathBuf>> {
    fn visit(
        dir: &Path,
        repos: &Repos,
        stack: &mut Vec<PathBuf>,
        out: &mut Vec<PathBuf>,
    ) -> Option<()> {
        if stack.iter().any(|d| d == dir) || out.len() >= MAX_PROFILE_DIRS {
            return None;
        }
        let (parents, ok) = parent_dirs(dir, repos);
        if !ok {
            return None;
        }
        stack.push(dir.to_path_buf());
        for p in &parents {
            visit(p, repos, stack, out)?;
        }
        stack.pop();
        out.push(dir.to_path_buf());
        (out.len() <= MAX_PROFILE_DIRS).then_some(())
    }
    let start = std::fs::canonicalize(start).ok()?;
    let mut out = Vec::new();
    visit(&start, repos, &mut Vec::new(), &mut out)?;
    Some(out)
}

/// Apply Portage's incremental rules to `tokens`: `-*` clears, `-x` removes
/// `x`, anything else adds it. `removed` collects what was taken out.
pub(crate) fn apply_tokens<'a>(
    tokens: &mut Vec<String>,
    removed: &mut Vec<String>,
    new: impl IntoIterator<Item = &'a str>,
) {
    for t in new {
        if t == "-*" {
            for x in tokens.drain(..) {
                if !removed.contains(&x) {
                    removed.push(x);
                }
            }
        } else if let Some(x) = t.strip_prefix('-') {
            if let Some(i) = tokens.iter().position(|e| e == x) {
                tokens.remove(i);
                if !removed.iter().any(|r| r == x) {
                    removed.push(x.to_owned());
                }
            }
        } else {
            if !tokens.iter().any(|e| e == t) {
                tokens.push(t.to_owned());
            }
            removed.retain(|r| r != t);
        }
    }
}

/// The profile's own value of one incremental variable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProfileVar {
    /// Tokens left after stacking every layer.
    pub(crate) tokens: Vec<String>,
    /// Tokens a layer took out again (`-x` or `-*`) and no later one re-added.
    pub(crate) removed: Vec<String>,
    /// `USE` only: flags the layers mask (`use.mask`) and force
    /// (`use.force`); they leave or join the effective value whatever the
    /// stacking says.
    pub(crate) masked: Vec<String>,
    pub(crate) forced: Vec<String>,
}

/// Profile values of the incremental variables; a variable the layers made
/// unreliable (unsupported expansion) is absent from the map.
pub(crate) type ProfileVars = HashMap<String, ProfileVar>;

/// Parse a `make.defaults` text into `(name, raw value, single_quoted)`.
/// `None` for anything that is not a plain assignment, a comment or a
/// blank line (`source`, `if`...), or for an unterminated quote.
fn parse_defaults(text: &str) -> Option<Vec<(String, String, bool)>> {
    let mut out = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let (name, rest) = line.split_once('=')?;
        let valid = !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return None;
        }
        let mut rest = rest.to_owned();
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'');
        let value = if let Some(q) = quote {
            // Up to the closing quote, possibly some lines further.
            loop {
                if let Some(i) = rest[1..].find(q) {
                    let tail = rest[i + 2..].trim();
                    if !tail.is_empty() && !tail.starts_with('#') {
                        return None;
                    }
                    break rest[1..i + 1].to_owned();
                }
                rest.push('\n');
                rest.push_str(lines.next()?);
            }
        } else {
            let v = rest.split('#').next().unwrap_or("").trim();
            if v.contains(char::is_whitespace) {
                return None;
            }
            v.to_owned()
        };
        out.push((name.to_owned(), value, quote == Some('\'')));
    }
    Some(out)
}

/// Expand `$NAME`/`${NAME}` in `raw` from `lookup`; `None` when the text
/// uses anything else (`${A:-b}`, `$(...)`, backtick, backslash, `$1`) or a
/// name `lookup` rejects.
fn expand(raw: &str, mut lookup: impl FnMut(&str) -> Option<String>) -> Option<String> {
    if raw.contains('`') || raw.contains('\\') {
        return None;
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let (name, after) = if let Some(r) = rest.strip_prefix('{') {
            let end = r.find('}')?;
            (&r[..end], &r[end + 1..])
        } else {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        };
        let ok = !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return None;
        }
        out.push_str(&lookup(name)?);
        rest = after;
    }
    out.push_str(rest);
    Some(out)
}

/// Stack the `make.defaults` of `layers` (farthest parent first) into the
/// profile's own value of each of `incremental`. `None` when a file cannot
/// be read or is not a plain list of assignments (cycles are already
/// refused by [`chain_order`]); a variable using an unsupported expansion
/// is simply left out of the result.
pub(crate) fn read_profile_vars(layers: &[PathBuf], incremental: &[&str]) -> Option<ProfileVars> {
    let mut plain: HashMap<String, String> = HashMap::new();
    let mut state: HashMap<String, ProfileVar> = HashMap::new();
    let mut bad: HashSet<String> = HashSet::new();
    for layer in layers {
        let file = layer.join("make.defaults");
        let text = match std::fs::metadata(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => read_small(&file)?,
        };
        for (name, raw, single) in parse_defaults(&text)? {
            let expanded = if single {
                Some(raw)
            } else {
                expand(&raw, |n| {
                    if bad.contains(n) {
                        None
                    } else if let Some(v) = plain.get(n) {
                        Some(v.clone())
                    } else if n == name {
                        // Unset self reference: empty, like the shell.
                        Some(String::new())
                    } else {
                        None
                    }
                })
            };
            let Some(value) = expanded else {
                plain.remove(&name);
                bad.insert(name);
                continue;
            };
            bad.remove(&name);
            if incremental.contains(&name.as_str()) {
                let s = state.entry(name.clone()).or_default();
                apply_tokens(&mut s.tokens, &mut s.removed, value.split_whitespace());
                plain.insert(name, s.tokens.join(" "));
            } else {
                plain.insert(name, value);
            }
        }
    }
    if incremental.contains(&"USE") {
        let s = state.entry("USE".to_owned()).or_default();
        let mut scratch = Vec::new();
        for layer in layers {
            for (file, list) in [("use.mask", &mut s.masked), ("use.force", &mut s.forced)] {
                let path = layer.join(file);
                let text = match std::fs::metadata(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    _ => read_small(&path)?,
                };
                for line in text.lines() {
                    let line = line.split('#').next().unwrap_or("");
                    apply_tokens(list, &mut scratch, line.split_whitespace());
                }
            }
        }
    }
    Some(
        incremental
            .iter()
            .filter(|n| !bad.contains(**n))
            .map(|n| ((*n).to_owned(), state.remove(*n).unwrap_or_default()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ponte-{tag}-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn repos_conf_locations_are_parsed() {
        let v = parse_repos_conf(
            "[DEFAULT]\nmain-repo = gentoo\nlocation = /no\n;[x]\n[gentoo]\nlocation = /g\n\
             sync-uri = u\n[b]\n# c\nlocation=/b\n[gentoo]\nlocation = /g2\n[none]\nx=y\n",
        );
        assert_eq!(
            v,
            vec![
                ("b".to_owned(), PathBuf::from("/b")),
                ("gentoo".to_owned(), PathBuf::from("/g2"))
            ]
        );
    }

    #[test]
    fn news_dirs_come_from_repos_conf_and_extra_repos_capped() {
        let d = tmp("newsdirs");
        std::fs::write(
            d.join("repos.conf"),
            "[a]\nlocation = /r/a\n[b]\nlocation = /r/b\n",
        )
        .unwrap();
        let r = Repos::from_paths(
            &d.join("repos.conf"),
            vec![PathBuf::from("/r/b"), PathBuf::from("/r/c")],
        );
        assert_eq!(
            r.news_dirs(),
            vec![
                PathBuf::from("/r/a/metadata/news"),
                PathBuf::from("/r/b/metadata/news"),
                PathBuf::from("/r/c/metadata/news"),
            ]
        );
        let many = (0..100).map(|i| PathBuf::from(format!("/m/{i}"))).collect();
        let r = Repos::from_paths(&d.join("none"), many);
        assert_eq!(r.news_dirs().len(), MAX_NEWS_REPOS);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn repo_dirs_come_from_repos_conf_then_fallbacks() {
        let d = tmp("repos");
        std::fs::create_dir_all(d.join("repos.conf")).unwrap();
        std::fs::write(d.join("repos.conf/a.conf"), "[ovl]\nlocation = /x/ovl\n").unwrap();
        std::fs::write(d.join("repos.conf/.hidden"), "[ovl]\nlocation = /bad\n").unwrap();
        let r = Repos::from_paths(&d.join("repos.conf"), vec![PathBuf::from("/m/extra")]);
        assert_eq!(
            r.profiles_dir("ovl"),
            Some(PathBuf::from("/x/ovl/profiles"))
        );
        assert_eq!(
            r.profiles_dir("extra"),
            Some(PathBuf::from("/m/extra/profiles"))
        );
        assert_eq!(
            r.profiles_dir("gentoo"),
            Some(PathBuf::from("/var/db/repos/gentoo/profiles"))
        );
        assert_eq!(r.profiles_dir("../x"), None);
        assert_eq!(r.profiles_dir(""), None);
        // A single file works too.
        let r = Repos::from_paths(&d.join("repos.conf/a.conf"), Vec::new());
        assert!(
            r.profiles_dir("ovl")
                .is_some_and(|p| p.starts_with("/x/ovl"))
        );
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn repo_parents_are_followed_and_ordered() {
        let d = tmp("order");
        let g = d.join("gentoo/profiles");
        let o = d.join("ovl/profiles");
        for p in [g.join("base"), g.join("arch"), o.join("mine")] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(g.join("arch/parent"), "../base\n").unwrap();
        std::fs::write(o.join("mine/parent"), "gentoo:arch\n").unwrap();
        std::fs::write(
            d.join("repos.conf"),
            format!("[gentoo]\nlocation = {}\n", d.join("gentoo").display()),
        )
        .unwrap();
        let repos = Repos::from_paths(&d.join("repos.conf"), Vec::new());
        let order = chain_order(&o.join("mine"), &repos).unwrap();
        let canon = |p: PathBuf| std::fs::canonicalize(p).unwrap();
        assert_eq!(
            order,
            vec![
                canon(g.join("base")),
                canon(g.join("arch")),
                canon(o.join("mine"))
            ]
        );
        // Unknown repo, cycle: no order.
        std::fs::write(o.join("mine/parent"), "nowhere:x\n").unwrap();
        assert!(chain_order(&o.join("mine"), &repos).is_none());
        std::fs::write(o.join("mine/parent"), "gentoo:arch\n").unwrap();
        std::fs::write(
            g.join("base/parent"),
            format!("{}\n", o.join("mine").display()),
        )
        .unwrap();
        assert!(chain_order(&o.join("mine"), &repos).is_none());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn tokens_stack_like_portage() {
        let (mut t, mut r) = (Vec::new(), Vec::new());
        apply_tokens(&mut t, &mut r, ["a", "b", "-a", "c"]);
        assert_eq!(
            (t.as_slice(), r.as_slice()),
            (&["b".into(), "c".into()][..], &["a".into()][..])
        );
        apply_tokens(&mut t, &mut r, ["-*", "d", "a"]);
        assert_eq!(t, ["d", "a"]);
        assert_eq!(r, ["b", "c"]);
    }

    #[test]
    fn make_defaults_are_stacked_over_the_chain() {
        let d = tmp("defaults");
        let (a, b) = (d.join("a"), d.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(
            a.join("make.defaults"),
            "ARCH=\"amd64\"\nACCEPT_KEYWORDS=\"${ARCH}\"\n# c\nUSE=\"x y\n  z\"\n\
             VIDEO_CARDS=\"-* intel\"\nCFLAGS='${no} $x'\n",
        )
        .unwrap();
        std::fs::write(
            b.join("make.defaults"),
            "USE=\"${USE} -y w\"\nVIDEO_CARDS=\"${VIDEO_CARDS} i965\"\nL10N=\"${OTHER} en\"\n\
             FEATURES=\"$(cmd)\"\nexport ACCEPT_KEYWORDS=\"${ACCEPT_KEYWORDS} ~amd64\"\n",
        )
        .unwrap();
        let inc = [
            "USE",
            "ACCEPT_KEYWORDS",
            "VIDEO_CARDS",
            "L10N",
            "FEATURES",
            "RUBY_TARGETS",
        ];
        let v = read_profile_vars(&[a.clone(), b.clone()], &inc).unwrap();
        assert_eq!(v["USE"].tokens, ["x", "z", "w"]);
        assert_eq!(v["USE"].removed, ["y"]);
        assert_eq!(v["ACCEPT_KEYWORDS"].tokens, ["amd64", "~amd64"]);
        assert_eq!(v["VIDEO_CARDS"].tokens, ["intel", "i965"]);
        // Unknown variable, command substitution: unreliable, left out.
        assert!(!v.contains_key("L10N") && !v.contains_key("FEATURES"));
        std::fs::write(a.join("use.mask"), "# c\nx\nq\n").unwrap();
        std::fs::write(b.join("use.mask"), "-q\nm # t\n").unwrap();
        std::fs::write(b.join("use.force"), "f\n").unwrap();
        let v = read_profile_vars(&[a.clone(), b.clone()], &inc).unwrap();
        assert_eq!(
            (v["USE"].masked.as_slice(), v["USE"].forced.as_slice()),
            (&["x".into(), "m".into()][..], &["f".into()][..])
        );
        // Never assigned: empty profile value.
        assert!(v["RUBY_TARGETS"].tokens.is_empty());
        // A missing make.defaults is fine; `source` or garbage is not.
        let c = d.join("c");
        std::fs::create_dir_all(&c).unwrap();
        assert!(read_profile_vars(std::slice::from_ref(&c), &inc).is_some());
        std::fs::write(c.join("make.defaults"), "source other\n").unwrap();
        assert!(read_profile_vars(&[a.clone(), c.clone()], &inc).is_none());
        std::fs::write(c.join("make.defaults"), "USE=\"unterminated\n").unwrap();
        assert!(read_profile_vars(std::slice::from_ref(&c), &inc).is_none());
        std::fs::remove_dir_all(&d).ok();
    }
}
