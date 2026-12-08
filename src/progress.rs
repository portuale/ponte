//! Progress events of slow reads (backlog P3, architecture §5.1).
//!
//! portuale writes one NDJSON line per tick on the descriptor named by
//! `PORTUALE_EVENT_FD` (portuale #977):
//! `{"ev":"progress","phase":"resolve","nodes":1240,"deps":3870,
//! "restarts":2,"max_restarts":20,"elapsed_ms":8200}`. Only the *latest*
//! line is kept, never a history.

use serde_json::Value;

/// Descriptor number the child sees (any value above 2; portuale rejects 0-2).
pub const CHILD_EVENT_FD: i32 = 3;

/// What a running read publishes while it works: the latest `progress`
/// event and the latest non-empty stderr line (backlog P22).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Live {
    pub progress: Option<Progress>,
    pub stderr_line: Option<String>,
}

/// One `progress` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub phase: String,
    pub nodes: u64,
    pub deps: u64,
    pub restarts: u64,
    pub max_restarts: u64,
    pub elapsed_ms: u64,
}

/// Parse an event line; anything that is not a well-formed `progress`
/// event (other event kinds, garbage, missing fields) gives `None`.
pub fn parse_line(line: &str) -> Option<Progress> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v.get("ev")?.as_str()? != "progress" {
        return None;
    }
    let n = |k: &str| v.get(k).and_then(Value::as_u64);
    Some(Progress {
        phase: v.get("phase")?.as_str()?.to_owned(),
        nodes: n("nodes")?,
        deps: n("deps")?,
        restarts: n("restarts")?,
        max_restarts: n("max_restarts")?,
        elapsed_ms: n("elapsed_ms")?,
    })
}

/// `1240` -> `1.240` (Italian thousands separator).
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

impl Progress {
    /// Fraction of the backtrack budget used. Only `restarts` has a known
    /// maximum; `None` when it is 0 (pubgrub has no budget, portuale #982).
    pub fn restart_fraction(&self) -> Option<f64> {
        (self.max_restarts > 0).then(|| (self.restarts as f64 / self.max_restarts as f64).min(1.0))
    }

    /// "1.240 pacchetti analizzati · 3.870 dipendenze · riavvio 2 di 20 · 8 s".
    /// The restart part only appears when there is a budget.
    pub fn summary(&self) -> String {
        let phase = match self.phase.as_str() {
            "index" => crate::i18n::t("Caricamento degli indici"),
            "order" => crate::i18n::t("Ordinamento del merge"),
            _ => crate::i18n::tf("{0} pacchetti analizzati", &[&thousands(self.nodes)]),
        };
        let mut s = crate::i18n::tf("{0} · {1} dipendenze", &[&phase, &thousands(self.deps)]);
        if self.max_restarts > 0 {
            s.push_str(&crate::i18n::tf(
                " · riavvio {0} di {1}",
                &[&self.restarts, &self.max_restarts],
            ));
        }
        s.push_str(&crate::i18n::tf(" · {0} s", &[&(self.elapsed_ms / 1000)]));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = r#"{"ev":"progress","phase":"resolve","nodes":1240,"deps":3870,"restarts":2,"max_restarts":20,"elapsed_ms":8200}"#;

    #[test]
    fn parses_the_portuale_line() {
        let p = parse_line(LINE).unwrap();
        assert_eq!(
            (p.nodes, p.deps, p.restarts, p.max_restarts),
            (1240, 3870, 2, 20)
        );
        assert_eq!(p.restart_fraction(), Some(0.1));
    }

    #[test]
    fn ignores_other_events_and_garbage() {
        assert!(parse_line(r#"{"ev":"phase","cpv":"a/b-1"}"#).is_none());
        assert!(parse_line("not json").is_none());
        assert!(parse_line(r#"{"ev":"progress","phase":"resolve"}"#).is_none());
    }

    #[test]
    fn summary_matches_the_design() {
        assert_eq!(
            parse_line(LINE).unwrap().summary(),
            "1.240 pacchetti analizzati · 3.870 dipendenze · riavvio 2 di 20 · 8 s"
        );
    }

    #[test]
    fn no_budget_means_no_restart_part_and_no_bar() {
        let p = Progress {
            phase: "resolve".into(),
            nodes: 5,
            deps: 7,
            restarts: 0,
            max_restarts: 0,
            elapsed_ms: 400,
        };
        assert_eq!(p.restart_fraction(), None);
        assert_eq!(p.summary(), "5 pacchetti analizzati · 7 dipendenze · 0 s");
    }

    #[test]
    fn thousands_separator() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1.000");
        assert_eq!(thousands(1_234_567), "1.234.567");
    }
}
