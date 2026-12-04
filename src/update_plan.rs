//! Options of an update job/plan shared by the API, the Aggiornamenti
//! page and the queue: checkbox switches plus the free-text "Argomenti
//! extra" field (architecture §2.1, validated by [`crate::validate`]).
//!
//! The same argv tail feeds the `--pretend` recompute and the real job,
//! so the preview and the execution accept exactly the same arguments.

use serde_json::Value;

use crate::validate::{self, InvalidArg};

/// Parsed, validated options of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOpts {
    pub deep: bool,
    pub newuse: bool,
    pub with_bdeps: bool,
    pub usepkg: bool,
    pub keep_going: bool,
    /// Raw text of the free field, kept to refill the form.
    pub extra_text: String,
    /// Tokens of the free field (validated).
    pub extra: Vec<String>,
}

impl Default for UpdateOpts {
    fn default() -> Self {
        Self {
            deep: true,
            newuse: true,
            with_bdeps: false,
            usepkg: false,
            keep_going: false,
            extra_text: String::new(),
            extra: Vec::new(),
        }
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.as_str(), "true" | "on" | "1" | "yes"),
        _ => false,
    }
}

impl UpdateOpts {
    /// Build from a key lookup (query string, form body or JSON object).
    ///
    /// Without the `opts` marker (API clients, the default plan)
    /// `deep`/`newuse` default to true and the rest to false. With the
    /// marker (the HTML form, where an unchecked box is simply absent)
    /// every switch is true only if present and truthy.
    pub fn from_lookup(get: impl Fn(&str) -> Option<Value>) -> Result<Self, InvalidArg> {
        let form = get("opts").is_some();
        let flag = |key: &str, default: bool| match get(key) {
            Some(v) => truthy(&v),
            None if form => false,
            None => default,
        };
        let extra_text = match get("extra") {
            Some(Value::String(s)) => s,
            _ => String::new(),
        };
        let extra = validate::parse_update_extra(&extra_text)?;
        Ok(Self {
            deep: flag("deep", true),
            newuse: flag("newuse", true),
            with_bdeps: flag("with_bdeps", false),
            usepkg: flag("usepkg", false),
            keep_going: flag("keep_going", false),
            extra_text,
            extra,
        })
    }

    /// Argv after `portuale emerge`, before the target: `-[p]u[D][N]`,
    /// switch options, then the validated free tokens. With `pretend`
    /// the default is `-puDN`, byte-identical to the pinned plan argv.
    pub fn argv_tail(&self, pretend: bool) -> Vec<String> {
        let mut flags = String::from("-");
        if pretend {
            flags.push('p');
        }
        flags.push('u');
        if self.deep {
            flags.push('D');
        }
        if self.newuse {
            flags.push('N');
        }
        let mut argv = vec![flags];
        if self.with_bdeps {
            argv.push("--with-bdeps=y".to_owned());
        }
        if self.usepkg {
            argv.push("--usepkg".to_owned());
        }
        if self.keep_going {
            argv.push("--keep-going".to_owned());
        }
        argv.extend(self.extra.iter().cloned());
        argv
    }
}

impl UpdateOpts {
    /// Full job argv `<bin> emerge <tail> <target>` plus the indices (into
    /// that argv) of the validated free-text tokens; `None` when there are
    /// none.
    pub fn job_argv(&self, bin: &str, target: String) -> (Vec<String>, Option<Vec<usize>>) {
        let mut argv = vec![bin.to_owned(), "emerge".to_owned()];
        argv.extend(self.argv_tail(false));
        // `extra` is the tail of `argv_tail`, so it ends right before the target.
        let start = argv.len() - self.extra.len();
        let user_extra = (!self.extra.is_empty()).then(|| (start..argv.len()).collect());
        argv.push(target);
        (argv, user_extra)
    }
}

/// `{error: {code: invalid_arg, message, index, token, reason}}`.
pub fn invalid_arg_json(e: &InvalidArg) -> Value {
    serde_json::json!({ "error": {
        "code": "invalid_arg",
        "message": e.message(),
        "index": e.index,
        "token": e.token,
        "reason": e.reason,
    } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn opts(pairs: &[(&str, &str)]) -> Result<UpdateOpts, InvalidArg> {
        let m: HashMap<String, Value> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), Value::String((*v).to_owned())))
            .collect();
        UpdateOpts::from_lookup(|k| m.get(k).cloned())
    }

    #[test]
    fn defaults_match_pinned_plan_argv() {
        let o = opts(&[]).unwrap();
        assert_eq!(o.argv_tail(true), vec!["-puDN"]);
        assert_eq!(o.argv_tail(false), vec!["-uDN"]);
    }

    #[test]
    fn form_marker_makes_absent_boxes_false() {
        let o = opts(&[("opts", "1"), ("deep", "on"), ("usepkg", "on")]).unwrap();
        assert!(o.deep && !o.newuse && o.usepkg);
        assert_eq!(o.argv_tail(false), vec!["-uD", "--usepkg"]);
    }

    #[test]
    fn extra_tokens_follow_switches() {
        let o = opts(&[
            ("extra", "--exclude dev-lang/rust --jobs 4"),
            ("keep_going", "true"),
        ])
        .unwrap();
        assert_eq!(
            o.argv_tail(true),
            vec![
                "-puDN",
                "--keep-going",
                "--exclude",
                "dev-lang/rust",
                "--jobs",
                "4"
            ]
        );
    }

    #[test]
    fn job_argv_records_extra_indices() {
        let o = opts(&[("deep", "on"), ("extra", "--oneshot --jobs 4")]).unwrap();
        let (argv, extra) = o.job_argv("/bin/portuale", "@world".to_owned());
        assert_eq!(
            argv,
            [
                "/bin/portuale",
                "emerge",
                "-uDN",
                "--oneshot",
                "--jobs",
                "4",
                "@world"
            ]
        );
        assert_eq!(extra, Some(vec![3, 4, 5]));
        let (_, none) = opts(&[]).unwrap().job_argv("p", "@world".to_owned());
        assert_eq!(none, None);
    }

    #[test]
    fn invalid_extra_is_reported() {
        let e = opts(&[("extra", "--sync")]).unwrap_err();
        assert_eq!(e.index, 0);
        assert_eq!(invalid_arg_json(&e)["error"]["code"], "invalid_arg");
    }
}
