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
}
