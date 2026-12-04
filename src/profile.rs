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
) -> Option<Vec<EffectiveVar>> {
    let out = result.ok()?;
    if out.exit != 0 && out.exit != 1 {
        return None;
    }
    let parsed = parse_envvar_output(&out.stdout);
    if parsed.is_empty() {
        return None;
    }
    Some(build_rows(EFFECTIVE_VARS, &parsed, make_conf))
}

/// Rows for `names`, in that order, from the parsed `portageq` output.
fn build_rows(
    names: &[&str],
    parsed: &[(String, String)],
    make_conf: &[crate::api::MakeConfVar],
) -> Vec<EffectiveVar> {
    names
        .iter()
        .filter_map(|name| {
            let (_, raw) = parsed.iter().find(|(n, _)| n == name)?;
            let hidden = api::is_secret_var(name);
            // The last assignment wins, like in a sourced file.
            let conf = make_conf.iter().rev().find(|v| v.name == *name);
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
    effective_rows(result, make_conf)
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
        .map(|r| effective_rows(r, make_conf))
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
        );
        assert_eq!(rows.len(), 4);
        assert!(rows[0].hidden && rows[0].value == api::HIDDEN_VALUE);
        assert!(rows[1].from_make_conf && rows[1].matches_make_conf);
        assert!(rows[2].from_make_conf && !rows[2].matches_make_conf);
        assert!(!rows[3].from_make_conf);
    }
}
