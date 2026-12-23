//! Active Portage profile and effective variable values (read-only,
//! backlog P24).
//!
//! The profile is the target of the `make.profile` symlink (no process).
//! Effective values come from ONE `portuale portageq envvar -v VAR...`
//! call per cache generation, via [`crate::cache::ReadCache`].

use std::path::Path;
use std::time::Duration;

use crate::{AppState, api, cache};

/// Fixed list of variables shown as effective values.
pub(crate) const EFFECTIVE_VARS: &[&str] = &[
    "ARCH",
    "ACCEPT_KEYWORDS",
    "ACCEPT_LICENSE",
    "CHOST",
    "CFLAGS",
    "CXXFLAGS",
    "MAKEOPTS",
    "FEATURES",
    "USE",
    "VIDEO_CARDS",
    "INPUT_DEVICES",
    "L10N",
    "PYTHON_TARGETS",
    "PYTHON_SINGLE_TARGET",
    "RUBY_TARGETS",
    "EMERGE_DEFAULT_OPTS",
    "PORTAGE_BINHOST",
    "GENTOO_MIRRORS",
];

/// Cache namespace of the effective-values read.
const ENV_NS: &str = "make-conf-env";

/// The active profile: short name and the full symlink target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Profile {
    pub(crate) name: String,
    pub(crate) target: String,
}

/// Profile name from a `make.profile` target: the part after `/profiles/`
/// (the whole target when it has no such component).
pub(crate) fn profile_name(target: &str) -> String {
    match target.find("/profiles/") {
        Some(i) if i + "/profiles/".len() < target.len() => target[i + "/profiles/".len()..]
            .trim_end_matches('/')
            .to_owned(),
        _ => target.trim_end_matches('/').to_owned(),
    }
}

/// Read the `make.profile` symlink; `None` when missing or not a link.
pub(crate) fn read_profile(path: &Path) -> Option<Profile> {
    let target = std::fs::read_link(path).ok()?;
    let target = target.to_string_lossy().into_owned();
    Some(Profile {
        name: profile_name(&target),
        target,
    })
}

/// One line of `profiles.desc`, for the read-only list of profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileEntry {
    pub(crate) name: String,
    pub(crate) arch: String,
    /// `stable`, `dev` or `exp` (`non elencato` for an active profile that
    /// no `profiles.desc` lists).
    pub(crate) status: String,
    pub(crate) active: bool,
    /// What `sestante profile set` takes: `name` in the `gentoo` repository,
    /// else `repo:name`. Empty when the repository has no name.
    pub(crate) target: String,
    /// The profile directory.
    pub(crate) dir: std::path::PathBuf,
}

/// Name of the repository whose `profiles/` directory is `profiles`.
fn repo_name(profiles: &Path) -> Option<String> {
    let text = std::fs::read_to_string(profiles.join("repo_name")).ok()?;
    let name = text.lines().next()?.trim();
    (!name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then(|| name.to_owned())
}

/// `name` in the `gentoo` repository, else `repo:name`.
fn label(repo: &str, name: &str) -> String {
    if repo == "gentoo" {
        name.to_owned()
    } else {
        format!("{repo}:{name}")
    }
}

/// `arch  profile  status` lines of a `profiles.desc` (comments and blank
/// lines skipped, lines with fewer than three fields ignored).
pub(crate) fn parse_profiles_desc(text: &str) -> Vec<(String, String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut f = line.split_whitespace();
            let (arch, name, status) = (f.next()?, f.next()?, f.next()?);
            Some((arch.to_owned(), name.to_owned(), status.to_owned()))
        })
        .collect()
}

/// `profiles/` directory of the repository that holds the (resolved)
/// profile path, and the profile name relative to it.
fn split_profile_path(resolved: &Path) -> Option<(std::path::PathBuf, String)> {
    let root = resolved
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "profiles"))?;
    let name = resolved
        .strip_prefix(root)
        .ok()?
        .to_string_lossy()
        .into_owned();
    (!name.is_empty()).then(|| (root.to_path_buf(), name))
}

use crate::profile_chain::{self, Repos, extra_repos};

/// Available profiles (read-only: `profiles.desc` files, no process), the
/// active one flagged. Empty when `make.profile` cannot be resolved.
pub(crate) fn list_profiles(make_profile: &Path) -> Vec<ProfileEntry> {
    let Ok(resolved) = std::fs::canonicalize(make_profile) else {
        return Vec::new();
    };
    let Some((active_root, active_name)) = split_profile_path(&resolved) else {
        return Vec::new();
    };
    let mut roots = vec![active_root.clone()];
    for repo in extra_repos() {
        let dir = std::fs::canonicalize(repo.join("profiles")).unwrap_or(repo.join("profiles"));
        if !roots.contains(&dir) {
            roots.push(dir);
        }
    }
    let mut out: Vec<ProfileEntry> = Vec::new();
    for root in roots {
        let Ok(text) = std::fs::read_to_string(root.join("profiles.desc")) else {
            continue;
        };
        let repo = repo_name(&root);
        for (arch, name, status) in parse_profiles_desc(&text) {
            let target = repo
                .as_deref()
                .map_or_else(String::new, |r| label(r, &name));
            // The same name in two repositories is two profiles.
            if out.iter().any(|e| e.name == name && e.target == target) {
                continue;
            }
            out.push(ProfileEntry {
                active: name == active_name && root == active_root,
                dir: root.join(&name),
                name,
                arch,
                status,
                target,
            });
        }
    }
    if !out.iter().any(|e| e.active) {
        out.insert(
            0,
            ProfileEntry {
                target: String::new(),
                dir: resolved.clone(),
                name: active_name,
                arch: "-".to_owned(),
                status: "non elencato".to_owned(),
                active: true,
            },
        );
    }
    out
}

/// What activating another profile changes (read-only, from the files).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Change {
    /// Profiles of the new chain that the current one does not have, and
    /// the other way round.
    pub(crate) layers_added: Vec<String>,
    pub(crate) layers_removed: Vec<String>,
    /// `(variable, tokens gained, tokens lost)`, only where they differ.
    pub(crate) vars: Vec<(String, Vec<String>, Vec<String>)>,
    /// False when a chain could not be read: the lists are not complete.
    pub(crate) complete: bool,
    /// First line of the new profile's `deprecated` file (the suggested
    /// upgrade), `Some("")` when the file says nothing.
    pub(crate) deprecated: Option<String>,
}

/// `repo:name` (or the path) of one layer of a chain.
fn layer_label(dir: &Path) -> String {
    match split_profile_path(dir) {
        Some((root, name)) => repo_name(&root).map_or(name.clone(), |r| format!("{r}:{name}")),
        None => dir.to_string_lossy().into_owned(),
    }
}

/// Compare the chain and the `make.defaults` values of the active profile
/// with those of the profile directory `new`.
pub(crate) fn change_preview(make_profile: &Path, new: &Path) -> Change {
    let repos = Repos::load();
    let chains = (
        profile_chain::chain_order(make_profile, &repos),
        profile_chain::chain_order(new, &repos),
    );
    let deprecated = std::fs::read_to_string(new.join("deprecated"))
        .ok()
        .map(|t| t.lines().next().unwrap_or("").trim().to_owned());
    let (Some(old_chain), Some(new_chain)) = chains else {
        return Change {
            deprecated,
            ..Change::default()
        };
    };
    let missing = |from: &[std::path::PathBuf], other: &[std::path::PathBuf]| {
        from.iter()
            .filter(|d| !other.contains(d))
            .map(|d| layer_label(d))
            .collect::<Vec<_>>()
    };
    let mut change = Change {
        layers_added: missing(&new_chain, &old_chain),
        layers_removed: missing(&old_chain, &new_chain),
        deprecated,
        ..Change::default()
    };
    let read =
        |chain: &[std::path::PathBuf]| profile_chain::read_profile_vars(chain, INCREMENTAL_VARS);
    let (Some(old), Some(new)) = (read(&old_chain), read(&new_chain)) else {
        return change;
    };
    change.complete = INCREMENTAL_VARS
        .iter()
        .all(|n| old.contains_key(*n) && new.contains_key(*n));
    for name in INCREMENTAL_VARS {
        let (Some(a), Some(b)) = (old.get(*name), new.get(*name)) else {
            continue;
        };
        let mut push = |label: String, a: &[String], b: &[String]| {
            let gained: Vec<String> = b.iter().filter(|t| !a.contains(t)).cloned().collect();
            let lost: Vec<String> = a.iter().filter(|t| !b.contains(t)).cloned().collect();
            if !gained.is_empty() || !lost.is_empty() {
                change.vars.push((label, gained, lost));
            }
        };
        push((*name).to_owned(), &a.tokens, &b.tokens);
        push(format!("{name} (use.mask)"), &a.masked, &b.masked);
        push(format!("{name} (use.force)"), &a.forced, &b.forced);
    }
    change
}

/// Architecture of the host: the arch of the active profile when
/// `profiles.desc` lists it, else the one of the running binary.
pub(crate) fn host_arch(list: &[ProfileEntry]) -> String {
    list.iter()
        .find(|e| e.active && e.arch != "-")
        .map(|e| e.arch.clone())
        .unwrap_or_else(|| {
            match std::env::consts::ARCH {
                "x86_64" => "amd64",
                "x86" => "x86",
                "aarch64" => "arm64",
                "powerpc64" => "ppc64",
                other => other,
            }
            .to_owned()
        })
}

/// The profiles of `arch` plus the active one, whatever its arch.
pub(crate) fn filter_by_arch(list: Vec<ProfileEntry>, arch: &str) -> Vec<ProfileEntry> {
    list.into_iter()
        .filter(|e| e.active || e.arch == arch)
        .collect()
}

/// Directories of the profile chain read for the watcher.
const MAX_PROFILE_DIRS: usize = profile_chain::MAX_PROFILE_DIRS;
/// Most paths the profile chain contributes.
const MAX_PROFILE_PATHS: usize = 256;

/// Paths of the active profile and of its `parent` chain whose change
/// alters the effective values: each profile directory, its plain files
/// (`make.defaults`, `parent`, `package.use`...) and the `package.*`
/// directories one level down, `repo:path` parents included (resolved
/// through `repos.conf`, which is watched too, then
/// `PONTE_PROFILE_REPOS` and `/var/db/repos/<repo>`) and the user profile
/// `profile/` next to `make.profile`. Sub-profiles are not scanned. Caps:
/// 24 directories, 256 paths. Cheap enough to recompute at every watcher
/// poll (one `read_dir` plus one `parent` read per directory).
pub(crate) fn profile_chain_roots(make_profile: &Path) -> Vec<(std::path::PathBuf, usize)> {
    chain_roots_with(
        make_profile,
        &Repos::load(),
        &profile_chain::repos_conf_path(),
    )
}

fn chain_roots_with(
    make_profile: &Path,
    repos: &Repos,
    repos_conf: &Path,
) -> Vec<(std::path::PathBuf, usize)> {
    let mut out = vec![(repos_conf.to_path_buf(), 1)];
    if let Some(dir) = make_profile.parent() {
        out.push((dir.join("profile"), 1));
    }
    let Ok(start) = std::fs::canonicalize(make_profile) else {
        return Vec::new();
    };
    let mut seen: Vec<std::path::PathBuf> = Vec::new();
    let mut queue = vec![start];
    while let Some(dir) = queue.pop() {
        if seen.len() >= MAX_PROFILE_DIRS || out.len() >= MAX_PROFILE_PATHS {
            break;
        }
        if seen.contains(&dir) {
            continue;
        }
        seen.push(dir.clone());
        out.push((dir.clone(), 0));
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.is_file() {
                    out.push((path, 0));
                } else if meta.is_dir()
                    && entry.file_name().to_string_lossy().starts_with("package.")
                {
                    out.push((path, 1));
                }
            }
        }
        queue.extend(profile_chain::parent_dirs(&dir, repos).0);
    }
    out
}

/// The profile's own value of the incremental variables, rebuilt from the
/// `make.defaults` along the chain plus the user profile `profile/`; `None`
/// when the chain cannot be read reliably.
pub(crate) fn profile_vars(make_profile: &Path) -> Option<profile_chain::ProfileVars> {
    profile_vars_with(make_profile, &Repos::load())
}

fn profile_vars_with(make_profile: &Path, repos: &Repos) -> Option<profile_chain::ProfileVars> {
    let mut layers = profile_chain::chain_order(make_profile, repos)?;
    if let Some(user) = make_profile.parent().map(|d| d.join("profile"))
        && user.is_dir()
    {
        layers.push(user);
    }
    profile_chain::read_profile_vars(&layers, INCREMENTAL_VARS)
}

/// Parse `portageq envvar -v` output: `NAME=value` where the value is
/// single-quoted when it is empty or has special characters (embedded
/// quotes appear as `'\''`, values may span lines). Unparsable text is
/// skipped.
pub(crate) fn parse_envvar_output(out: &str) -> Vec<(String, String)> {
    let mut vars = Vec::new();
    let mut rest = out;
    while !rest.is_empty() {
        let (line, after) = match rest.find('\n') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, ""),
        };
        let Some((name, value)) = line.split_once('=') else {
            rest = after;
            continue;
        };
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            rest = after;
            continue;
        }
        if value.starts_with('\'') {
            // Walk the remaining text (this line and following ones) to the
            // closing quote that is not part of an escaped `'\''`.
            let body = &rest[name.len() + 2..];
            let mut val = String::new();
            let mut chars = body.char_indices().peekable();
            let mut end = body.len();
            while let Some((i, c)) = chars.next() {
                if c == '\'' {
                    if body[i..].starts_with("'\\''") {
                        val.push('\'');
                        for _ in 0..3 {
                            chars.next();
                        }
                    } else {
                        end = i + 1;
                        break;
                    }
                } else {
                    val.push(c);
                }
            }
            vars.push((name.to_owned(), val));
            let consumed = &body[end..];
            rest = consumed.strip_prefix('\n').unwrap_or(consumed);
        } else {
            vars.push((name.to_owned(), value.trim().to_owned()));
            rest = after;
        }
    }
    vars
}

/// One effective variable ready for display or serialization. A secret
/// name carries the hidden placeholder in `value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EffectiveVar {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) hidden: bool,
    /// Assigned in the make.conf files.
    pub(crate) from_make_conf: bool,
    /// Assigned in make.conf with exactly this value (not hidden ones).
    pub(crate) matches_make_conf: bool,
    /// File of the last make.conf assignment (the main file, a file of a
    /// `make.conf/` directory or a sourced file), when known.
    pub(crate) source_file: Option<String>,
    /// Token-level origin, only for the incremental variables.
    pub(crate) tokens: Option<Vec<Token>>,
}

/// One whitespace-separated token of an incremental variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) token: String,
    /// The token is in a value assigned in make.conf (`-flag` included);
    /// otherwise it comes from the profile or the environment.
    pub(crate) from_make_conf: bool,
    /// A `-flag` of make.conf that the effective value does not contain
    /// (the profile never had it, or removed it already): shown anyway.
    pub(crate) inert: bool,
    /// Why a `-flag` of make.conf behaves as it does, known only when the
    /// profile value was rebuilt and agrees with `portageq` (P33).
    pub(crate) note: Option<&'static str>,
}

/// `-flag` of make.conf that removes a flag the profile enables.
pub(crate) const NOTE_PROFILE_ENABLED: &str = "il profilo abilita il flag: make.conf lo rimuove";
/// `-flag` of make.conf for a flag the profile masks (`use.mask`).
pub(crate) const NOTE_PROFILE_MASKED: &str = "il profilo lo maschera (use.mask)";
/// `-flag` of make.conf for a flag a profile layer already removed.
pub(crate) const NOTE_PROFILE_REMOVED: &str = "il profilo lo aveva gia' rimosso";
/// `-flag` of make.conf for a flag the profile never had.
pub(crate) const NOTE_PROFILE_ABSENT: &str = "il profilo non lo aveva";

/// Variables that stack over the profile instead of replacing it.
const INCREMENTAL_VARS: &[&str] = &[
    "USE",
    "ACCEPT_KEYWORDS",
    "FEATURES",
    "L10N",
    "PYTHON_TARGETS",
    "VIDEO_CARDS",
    "INPUT_DEVICES",
    "RUBY_TARGETS",
];

/// Whether the rebuilt profile value, stacked with the last make.conf
/// assignment (`${NAME}` standing for the profile value, nothing else
/// expanded), agrees with the effective value from `portageq`, the source
/// of truth. `USE` and `FEATURES` may have extra tokens in the effective
/// value (flags derived by Portage, `make.globals`); any other variable
/// must match as a set. Several assignments with a self reference in the
/// last one, or any other `$`, are not reliable.
fn profile_agrees(
    name: &str,
    effective: &[&str],
    make_conf: &[&crate::api::MakeConfVar],
    profile: &profile_chain::ProfileVar,
) -> bool {
    let mut stacked = profile.tokens.clone();
    let mut removed = Vec::new();
    if let Some(last) = make_conf.last() {
        let braced = format!("${{{name}}}");
        let plain = format!("${name}");
        let mut tokens: Vec<&str> = Vec::new();
        for t in last.value.split_whitespace() {
            if t == braced || t == plain {
                if make_conf.len() > 1 {
                    return false;
                }
                tokens.extend(profile.tokens.iter().map(String::as_str));
            } else if t.contains('$') || t.contains('`') {
                return false;
            } else {
                tokens.push(t);
            }
        }
        profile_chain::apply_tokens(&mut stacked, &mut removed, tokens);
    }
    // A masked flag is out even when forced.
    for f in &profile.forced {
        if !stacked.contains(f) {
            stacked.push(f.clone());
        }
    }
    stacked.retain(|t| !profile.masked.contains(t));
    if !stacked.iter().all(|t| effective.contains(&t.as_str())) {
        return false;
    }
    matches!(name, "USE" | "FEATURES") || effective.iter().all(|t| stacked.iter().any(|s| s == t))
}

/// Split the effective value of an incremental variable and mark the tokens
/// that also appear in a make.conf assignment of the same variable. A
/// reference to the variable itself (`${USE}`, `$USE`) is not a token: the
/// effective value already stacks the profile's. A `-flag` of make.conf
/// missing from the effective value is appended, marked `inert`; when the
/// profile value is known and agrees with the effective one, a `-flag`
/// that removes a flag the profile enables is not inert and the others
/// carry a note telling whether the profile never had the flag or had
/// already removed it.
fn tokenize(
    name: &str,
    effective: &str,
    make_conf: &[&crate::api::MakeConfVar],
    profile: Option<&profile_chain::ProfileVar>,
) -> Vec<Token> {
    let braced = format!("${{{name}}}");
    let plain = format!("${name}");
    let conf: Vec<&str> = make_conf
        .iter()
        .flat_map(|v| v.value.split_whitespace())
        .filter(|t| *t != braced && *t != plain)
        .collect();
    let eff: Vec<&str> = effective.split_whitespace().collect();
    let profile = profile.filter(|p| profile_agrees(name, &eff, make_conf, p));
    let mut out: Vec<Token> = eff
        .iter()
        .map(|t| Token {
            token: (*t).to_owned(),
            from_make_conf: conf.contains(t),
            inert: false,
            note: None,
        })
        .collect();
    for t in conf {
        if t.starts_with('-') && !out.iter().any(|o| o.token == t) {
            let flag = &t[1..];
            let (inert, note) = match profile {
                Some(p) if t != "-*" => {
                    if p.masked.iter().any(|x| x == flag) {
                        (true, Some(NOTE_PROFILE_MASKED))
                    } else if p.tokens.iter().any(|x| x == flag) {
                        (false, Some(NOTE_PROFILE_ENABLED))
                    } else if p.removed.iter().any(|x| x == flag) {
                        (true, Some(NOTE_PROFILE_REMOVED))
                    } else {
                        (true, Some(NOTE_PROFILE_ABSENT))
                    }
                }
                _ => (true, None),
            };
            out.push(Token {
                token: t.to_owned(),
                from_make_conf: true,
                inert,
                note,
            });
        }
    }
    out
}

fn env_argv(state: &AppState) -> Vec<String> {
    let mut argv = vec![
        state.config.portuale_bin.clone(),
        "portageq".to_owned(),
        "envvar".to_owned(),
        "-v".to_owned(),
    ];
    argv.extend(EFFECTIVE_VARS.iter().map(|v| (*v).to_owned()));
    argv
}

/// Turn a finished read into rows, or `None` when the values are not
/// available. `portageq` exits 1 when any asked variable is empty while
/// still printing all of them, so only exit codes other than 0/1 or an
/// output without any assignment count as failure.
pub(crate) fn effective_rows(
    result: cache::ReadResult,
    make_conf: &[crate::api::MakeConfVar],
    profile: Option<&profile_chain::ProfileVars>,
) -> Option<Vec<EffectiveVar>> {
    let out = result.ok()?;
    if out.exit != 0 && out.exit != 1 {
        return None;
    }
    let parsed = parse_envvar_output(&out.stdout);
    if parsed.is_empty() {
        return None;
    }
    Some(build_rows(EFFECTIVE_VARS, &parsed, make_conf, profile))
}

/// Rows for `names`, in that order, from the parsed `portageq` output.
fn build_rows(
    names: &[&str],
    parsed: &[(String, String)],
    make_conf: &[crate::api::MakeConfVar],
    profile: Option<&profile_chain::ProfileVars>,
) -> Vec<EffectiveVar> {
    names
        .iter()
        .filter_map(|name| {
            let (_, raw) = parsed.iter().find(|(n, _)| n == name)?;
            let hidden = api::is_secret_var(name);
            // The last assignment wins, like in a sourced file.
            let conf = make_conf.iter().rev().find(|v| v.name == *name);
            let tokens = (INCREMENTAL_VARS.contains(name) && !hidden).then(|| {
                let all: Vec<&crate::api::MakeConfVar> = make_conf
                    .iter()
                    .filter(|v| v.name == *name && !v.hidden)
                    .collect();
                tokenize(name, raw, &all, profile.and_then(|p| p.get(*name)))
            });
            Some(EffectiveVar {
                name: (*name).to_owned(),
                value: if hidden {
                    api::HIDDEN_VALUE.to_owned()
                } else {
                    raw.clone()
                },
                hidden,
                from_make_conf: conf.is_some(),
                matches_make_conf: conf.is_some_and(|v| !v.hidden && v.value.trim() == raw.trim()),
                source_file: conf.map(|v| v.file.clone()),
                tokens,
            })
        })
        .collect()
}

/// Fresh effective values for the JSON API (`None` = not available).
pub(crate) async fn effective_fresh(
    state: &AppState,
    make_conf: &[crate::api::MakeConfVar],
) -> Option<Vec<EffectiveVar>> {
    let result = state
        .cache
        .lookup_fresh(ENV_NS, &env_argv(state), api::READ_TIMEOUT_MS)
        .await;
    effective_rows(
        result,
        make_conf,
        profile_vars(&state.config.make_profile).as_ref(),
    )
}

/// Page variant: waits at most `wait`; `Err` means still computing.
pub(crate) async fn effective_ready(
    state: &AppState,
    make_conf: &[crate::api::MakeConfVar],
    wait: Duration,
) -> Result<Option<Vec<EffectiveVar>>, cache::View> {
    state
        .cache
        .lookup_ready(ENV_NS, &env_argv(state), api::READ_TIMEOUT_MS, wait)
        .await
        .map(|r| {
            effective_rows(
                r,
                make_conf,
                profile_vars(&state.config.make_profile).as_ref(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_is_the_part_after_profiles() {
        assert_eq!(
            profile_name("../../var/db/repos/gentoo/profiles/default/linux/amd64/23.0/desktop"),
            "default/linux/amd64/23.0/desktop"
        );
        assert_eq!(
            profile_name("/.gentoo/repos/buildovl/profiles/vivo/desktop/"),
            "vivo/desktop"
        );
        assert_eq!(profile_name("/somewhere/else"), "/somewhere/else");
    }

    #[test]
    fn envvar_output_is_parsed() {
        let out = "ARCH=amd64\nACCEPT_KEYWORDS='~amd64'\nMAKEOPTS=''\n\
                   CFLAGS='-O2 -pipe'\nX='it'\\''s'\nMULTI='a\nb'\nL10N='en it'\n";
        let v = parse_envvar_output(out);
        let get = |n: &str| v.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        assert_eq!(get("ARCH"), Some("amd64"));
        assert_eq!(get("ACCEPT_KEYWORDS"), Some("~amd64"));
        assert_eq!(get("MAKEOPTS"), Some(""));
        assert_eq!(get("CFLAGS"), Some("-O2 -pipe"));
        assert_eq!(get("X"), Some("it's"));
        assert_eq!(get("MULTI"), Some("a\nb"));
        assert_eq!(get("L10N"), Some("en it"));
        assert_eq!(v.len(), 7);
        assert!(parse_envvar_output("garbage\n=x\n").is_empty());
    }

    #[test]
    fn secrets_are_masked_and_origin_is_tracked() {
        let conf = |name: &str, value: &str| crate::api::MakeConfVar {
            name: name.to_owned(),
            value: value.to_owned(),
            file: "make.conf".to_owned(),
            hidden: false,
        };
        let parsed =
            parse_envvar_output("API_TOKEN='s3cret'\nCFLAGS='-O2'\nUSE='a b'\nARCH=amd64\n");
        let rows = build_rows(
            &["API_TOKEN", "CFLAGS", "USE", "ARCH", "MISSING"],
            &parsed,
            &[conf("CFLAGS", "-O2"), conf("USE", "a")],
            None,
        );
        assert_eq!(rows.len(), 4);
        assert!(rows[0].hidden && rows[0].value == api::HIDDEN_VALUE);
        assert!(rows[1].from_make_conf && rows[1].matches_make_conf);
        assert!(rows[2].from_make_conf && !rows[2].matches_make_conf);
        assert!(!rows[3].from_make_conf);
    }

    #[test]
    fn incremental_tokens_show_their_origin() {
        let conf = |name: &str, value: &str, file: &str| crate::api::MakeConfVar {
            name: name.to_owned(),
            value: value.to_owned(),
            file: file.to_owned(),
            hidden: false,
        };
        let parsed = parse_envvar_output("USE='alsa -gtk wayland'\nCFLAGS='-O2 -pipe'\n");
        let rows = build_rows(
            &["USE", "CFLAGS"],
            &parsed,
            &[
                conf("USE", "-gtk x", "make.conf"),
                conf("USE", "alsa", "/etc/portage/use.conf"),
                conf("CFLAGS", "-O2", "make.conf"),
            ],
            None,
        );
        let tokens = rows[0].tokens.as_ref().unwrap();
        let flags: Vec<(&str, bool)> = tokens
            .iter()
            .map(|t| (t.token.as_str(), t.from_make_conf))
            .collect();
        assert_eq!(
            flags,
            vec![("alsa", true), ("-gtk", true), ("wayland", false)]
        );
        assert!(tokens.iter().all(|t| !t.inert));
        assert_eq!(
            rows[0].source_file.as_deref(),
            Some("/etc/portage/use.conf")
        );
        // Not an incremental variable: no tokens.
        assert!(rows[1].tokens.is_none());
        assert_eq!(rows[1].source_file.as_deref(), Some("make.conf"));
    }

    #[test]
    fn a_change_lists_layers_and_values() {
        let dir = std::env::temp_dir().join(format!("ponte-change-{}", ulid::Ulid::generate()));
        let prof = dir.join("repo/profiles");
        for (name, defaults) in [("base", "USE=\"a b\""), ("new", "USE=\"-b c\"")] {
            std::fs::create_dir_all(prof.join(name)).unwrap();
            std::fs::write(prof.join(name).join("make.defaults"), defaults).unwrap();
        }
        std::fs::write(prof.join("new/parent"), "../base\n").unwrap();
        std::fs::write(prof.join("new/deprecated"), "newer\nwhy\n").unwrap();
        std::fs::write(prof.join("repo_name"), "ovl\n").unwrap();
        let link = dir.join("make.profile");
        std::os::unix::fs::symlink(prof.join("base"), &link).unwrap();
        let change = change_preview(&link, &prof.join("new"));
        assert!(change.complete, "{change:?}");
        assert_eq!(change.layers_added, ["ovl:new"]);
        assert!(change.layers_removed.is_empty());
        assert_eq!(
            change.vars,
            [("USE".to_owned(), vec!["c".to_owned()], vec!["b".to_owned()])]
        );
        assert_eq!(change.deprecated.as_deref(), Some("newer"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn profiles_desc_is_listed_with_the_active_one_flagged() {
        let parsed = parse_profiles_desc(
            "# c\n\namd64\t\tdefault/linux/amd64/23.0\t\tstable\nx86 a/b dev # tail\nbad line\n",
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1], ("x86".into(), "a/b".into(), "dev".into()));

        let dir = std::env::temp_dir().join(format!("ponte-prof-{}", ulid::Ulid::generate()));
        let prof = dir.join("repo/profiles");
        std::fs::create_dir_all(prof.join("default/linux/amd64/23.0")).unwrap();
        std::fs::write(
            prof.join("profiles.desc"),
            "amd64 default/linux/amd64/23.0 stable\namd64 default/linux/amd64/23.0/desktop exp\n",
        )
        .unwrap();
        let link = dir.join("make.profile");
        std::os::unix::fs::symlink(prof.join("default/linux/amd64/23.0"), &link).unwrap();
        // SAFETY: no other test reads this variable.
        unsafe { std::env::set_var("PONTE_PROFILE_REPOS", dir.join("none")) };
        let list = list_profiles(&link);
        assert_eq!(list.len(), 2);
        assert!(list[0].active && list[0].status == "stable");
        assert!(!list[1].active);
        // Active profile that profiles.desc does not list.
        std::fs::create_dir_all(prof.join("mine")).unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(prof.join("mine"), &link).unwrap();
        let list = list_profiles(&link);
        assert_eq!(list[0].name, "mine");
        assert!(list[0].active && list[0].status == "non elencato");
        assert_eq!(list.len(), 3);
        assert!(list_profiles(&dir.join("absent")).is_empty());
        // Without `repo_name` nothing can be activated; with it, the
        // default repository is left out of the target.
        assert!(list.iter().all(|e| e.target.is_empty()));
        for (repo, want) in [("gentoo", "mine2"), ("ovl", "ovl:mine2")] {
            std::fs::write(prof.join("repo_name"), repo).unwrap();
            std::fs::write(prof.join("profiles.desc"), "amd64 mine2 dev\n").unwrap();
            let list = list_profiles(&link);
            assert!(list.iter().any(|e| e.target == want), "{list:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn make_conf_minus_flags_are_kept_and_self_references_dropped() {
        let conf = |value: &str| crate::api::MakeConfVar {
            name: "USE".to_owned(),
            value: value.to_owned(),
            file: "make.conf".to_owned(),
            hidden: false,
        };
        let all = [conf("${USE} -gtk -qt5 wayland $USE")];
        let refs: Vec<&crate::api::MakeConfVar> = all.iter().collect();
        let t = tokenize("USE", "alsa wayland", &refs, None);
        let got: Vec<(&str, bool, bool)> = t
            .iter()
            .map(|t| (t.token.as_str(), t.from_make_conf, t.inert))
            .collect();
        assert_eq!(
            got,
            vec![
                ("alsa", false, false),
                ("wayland", true, false),
                ("-gtk", true, true),
                ("-qt5", true, true),
            ]
        );
    }

    fn conf_var(name: &str, value: &str) -> crate::api::MakeConfVar {
        crate::api::MakeConfVar {
            name: name.to_owned(),
            value: value.to_owned(),
            file: "make.conf".to_owned(),
            hidden: false,
        }
    }

    #[test]
    fn minus_flags_say_what_the_profile_did() {
        let prof = profile_chain::ProfileVar {
            tokens: vec!["gtk".into(), "alsa".into()],
            removed: vec!["qt4".into()],
            ..Default::default()
        };
        let all = [conf_var("USE", "${USE} -gtk -qt4 -nothing")];
        let refs: Vec<&crate::api::MakeConfVar> = all.iter().collect();
        // portageq: alsa stays, gtk gone.
        let t = tokenize("USE", "alsa amd64", &refs, Some(&prof));
        let got: Vec<(&str, bool, Option<&str>)> = t
            .iter()
            .map(|t| (t.token.as_str(), t.inert, t.note))
            .collect();
        assert_eq!(
            got,
            vec![
                ("alsa", false, None),
                ("amd64", false, None),
                ("-gtk", false, Some(NOTE_PROFILE_ENABLED)),
                ("-qt4", true, Some(NOTE_PROFILE_REMOVED)),
                ("-nothing", true, Some(NOTE_PROFILE_ABSENT)),
            ]
        );
        // The rebuilt value disagrees with portageq (alsa missing): old behaviour.
        let nostar = [conf_var("USE", "${USE} -gtk -nothing")];
        let refs2: Vec<&crate::api::MakeConfVar> = nostar.iter().collect();
        let t = tokenize("USE", "amd64", &refs2, Some(&prof));
        assert!(
            t.iter()
                .filter(|t| t.token.starts_with('-'))
                .all(|t| t.inert && t.note.is_none())
        );
        // Several assignments with a self reference in the last: not reliable.
        let two = [conf_var("USE", "x"), conf_var("USE", "${USE} -gtk")];
        let refs: Vec<&crate::api::MakeConfVar> = two.iter().collect();
        let t = tokenize("USE", "alsa x", &refs, Some(&prof));
        assert!(
            t.iter()
                .filter(|t| t.token.starts_with('-'))
                .all(|t| t.note.is_none())
        );
        // Other expansions: not reliable either.
        let odd = [conf_var("USE", "${FOO} -gtk")];
        let refs: Vec<&crate::api::MakeConfVar> = odd.iter().collect();
        let t = tokenize("USE", "alsa", &refs, Some(&prof));
        assert!(t.iter().all(|t| t.note.is_none()));
        // Masked flags leave the value and are told apart; a mask beats a force.
        let pm = profile_chain::ProfileVar {
            tokens: vec!["gtk".into(), "kde".into()],
            masked: vec!["kde".into(), "forced".into()],
            forced: vec!["forced".into()],
            ..Default::default()
        };
        let m = [conf_var("USE", "-kde -gtk")];
        let refs: Vec<&crate::api::MakeConfVar> = m.iter().collect();
        let t = tokenize("USE", "x", &refs, Some(&pm));
        assert_eq!(t[1].note, Some(NOTE_PROFILE_MASKED));
        assert_eq!(t[2].note, Some(NOTE_PROFILE_ENABLED));
        // Non-USE variables must match exactly (no extra effective token).
        let p2 = profile_chain::ProfileVar {
            tokens: vec!["intel".into()],
            ..Default::default()
        };
        let c = [conf_var("VIDEO_CARDS", "-nouveau")];
        let refs: Vec<&crate::api::MakeConfVar> = c.iter().collect();
        let t = tokenize("VIDEO_CARDS", "intel", &refs, Some(&p2));
        assert_eq!(t[1].note, Some(NOTE_PROFILE_ABSENT));
        let t = tokenize("VIDEO_CARDS", "intel extra", &refs, Some(&p2));
        assert!(t.iter().all(|t| t.note.is_none()));
    }

    #[test]
    fn profile_vars_follow_repo_parents_and_the_user_profile() {
        let dir = std::env::temp_dir().join(format!("ponte-pv-{}", ulid::Ulid::generate()));
        let g = dir.join("gentoo/profiles/base");
        let top = dir.join("ovl/profiles/top");
        let etc = dir.join("etc");
        for d in [&g, &top, &etc.join("profile")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(g.join("make.defaults"), "USE=\"a b\"\n").unwrap();
        std::fs::write(top.join("parent"), "gentoo:base\n").unwrap();
        std::fs::write(top.join("make.defaults"), "USE=\"${USE} -a c\"\n").unwrap();
        std::fs::write(etc.join("profile/make.defaults"), "USE=\"d\"\n").unwrap();
        std::fs::write(
            dir.join("repos.conf"),
            format!("[gentoo]\nlocation = {}\n", dir.join("gentoo").display()),
        )
        .unwrap();
        let link = etc.join("make.profile");
        std::os::unix::fs::symlink(&top, &link).unwrap();
        let repos = Repos::from_paths(&dir.join("repos.conf"), Vec::new());
        let v = profile_vars_with(&link, &repos).unwrap();
        assert_eq!(v["USE"].tokens, ["b", "c", "d"]);
        assert_eq!(v["USE"].removed, ["a"]);
        // Roots: the repo parent and its files, repos.conf, the user profile.
        let roots = chain_roots_with(&link, &repos, &dir.join("repos.conf"));
        let has = |p: std::path::PathBuf| roots.iter().any(|(r, _)| *r == p);
        let gc = std::fs::canonicalize(&g).unwrap();
        assert!(has(gc.clone()) && has(gc.join("make.defaults")));
        assert!(has(dir.join("repos.conf")) && has(etc.join("profile")));
        // Unknown repo: no reconstruction, but the watcher keeps the rest.
        std::fs::write(top.join("parent"), "nowhere:base\n").unwrap();
        assert!(profile_vars_with(&link, &repos).is_none());
        assert!(!chain_roots_with(&link, &repos, &dir.join("repos.conf")).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn profiles_are_filtered_by_arch_keeping_the_active_one() {
        let e = |name: &str, arch: &str, active: bool| ProfileEntry {
            name: name.into(),
            arch: arch.into(),
            status: "stable".into(),
            active,
            target: name.into(),
            dir: std::path::PathBuf::new(),
        };
        let list = vec![
            e("a", "amd64", true),
            e("b", "arm64", false),
            e("c", "amd64", false),
        ];
        assert_eq!(host_arch(&list), "amd64");
        let f = filter_by_arch(list, "amd64");
        assert_eq!(
            f.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["a", "c"]
        );
        // Unlisted active profile on another arch stays visible.
        let f = filter_by_arch(vec![e("x", "-", true), e("y", "arm64", false)], "amd64");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].name, "x");
        // Unlisted active profile: arch of the binary.
        assert_eq!(host_arch(&[e("x", "-", true)]), host_arch(&[]));
    }

    #[test]
    fn profile_chain_follows_parents_with_a_cap() {
        let dir = std::env::temp_dir().join(format!("ponte-chain-{}", ulid::Ulid::generate()));
        let base = dir.join("profiles/base");
        let mid = dir.join("profiles/arch/mid");
        let top = dir.join("profiles/top");
        for d in [&base, &mid, &top, &top.join("package.use.d")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(top.join("parent"), "../arch/mid\n# c\nother:x\n").unwrap();
        std::fs::write(mid.join("parent"), "../../base\n../../top\n").unwrap();
        std::fs::write(base.join("make.defaults"), "USE=a\n").unwrap();
        std::fs::write(top.join("package.use.d/f"), "x\n").unwrap();
        let link = dir.join("make.profile");
        std::os::unix::fs::symlink(&top, &link).unwrap();
        let roots = profile_chain_roots(&link);
        let has = |p: std::path::PathBuf| roots.iter().any(|(r, _)| *r == p);
        assert!(has(top.clone()) && has(mid.clone()) && has(base.clone()));
        assert!(has(base.join("make.defaults")) && has(mid.join("parent")));
        assert!(roots.contains(&(top.join("package.use.d"), 1)));
        // The cycle top -> mid -> top does not repeat a directory.
        assert_eq!(roots.iter().filter(|(r, _)| *r == top).count(), 1);
        assert!(profile_chain_roots(&dir.join("absent")).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
