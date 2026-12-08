//! Parser for `sestante eix --json` output plus the search `limit` clamp.
//!
//! Verified against the real CLI: `crates/sestante/src/applets/eix.rs`
//! (`--json` selects `Output::Json` in `common.rs`, one JSON object per
//! line from `package_json`: `category`/`name`/`description`/`homepage`/
//! `licenses`/`versions[]`/`installed[]`). Unknown extra keys are ignored
//! so new eix fields never break parsing.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::pkgrules::{Applicable, PkgRules};
use crate::pretend::PlanIndex;

/// Keyword acceptance of this host: its `ARCH` and whether `ACCEPT_KEYWORDS`
/// contains `~ARCH` (testing). Per-package rules (`package.accept_keywords`,
/// `package.unmask`, `package.mask`) are applied on top, see
/// [`crate::pkgrules`] (backlog P25).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accept {
    pub arch: String,
    pub testing: bool,
}

/// An available upgrade inside one installed slot: `from` is the highest
/// installed version of the slot, `to` the highest visible one above it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotUpgrade {
    pub slot: String,
    pub from: String,
    pub to: String,
}

impl SlotUpgrade {
    /// Explanation for the badge `title`, e.g. `slot 3.11: 3.11.8 → 3.11.9`.
    pub fn describe(&self) -> String {
        crate::i18n::tf("slot {0}: {1} → {2}", &[&self.slot, &self.from, &self.to])
    }
}

/// `title` text for a list of upgrades (empty when there are none).
pub fn describe_upgrades(upgrades: &[SlotUpgrade]) -> String {
    upgrades
        .iter()
        .map(SlotUpgrade::describe)
        .collect::<Vec<_>>()
        .join("; ")
}

/// `title` text of the badge: the upgrades plus, when a fresh update plan
/// is known, whether it agrees (`in_plan`, see [`crate::pretend::PlanIndex`]).
pub fn upgrade_title(upgrades: &[SlotUpgrade], in_plan: Option<bool>) -> String {
    let text = describe_upgrades(upgrades);
    match in_plan {
        _ if text.is_empty() => text,
        Some(true) => crate::i18n::tf("{0} (nel piano di aggiornamento)", &[&text]),
        Some(false) => {
            crate::i18n::tf("{0} (non nel piano corrente: bloccato o escluso)", &[&text])
        }
        None => text,
    }
}

/// Split a Gentoo version into its PMS parts and compare (numeric
/// components, optional letter, `_alpha<_beta<_pre<_rc<(none)<_p` suffixes
/// with numbers, `-rN` revision). Unparseable input falls back to a plain
/// string comparison.
pub fn vercmp(a: &str, b: &str) -> Ordering {
    match (VerParts::parse(a), VerParts::parse(b)) {
        (Some(x), Some(y)) => x.cmp_to(&y),
        _ => a.cmp(b),
    }
}

struct VerParts<'a> {
    nums: Vec<&'a str>,
    letter: Option<char>,
    suffixes: Vec<(u8, u64)>,
    rev: u64,
}

impl<'a> VerParts<'a> {
    fn parse(v: &'a str) -> Option<Self> {
        let (rest, rev) = match v.rsplit_once("-r") {
            Some((r, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => {
                (r, n.parse().ok()?)
            }
            _ => (v, 0),
        };
        let mut parts = rest.split('_');
        let main = parts.next()?;
        let mut suffixes = Vec::new();
        for suf in parts {
            let (rank, tail) = [("alpha", 0), ("beta", 1), ("pre", 2), ("rc", 3), ("p", 5)]
                .into_iter()
                .find_map(|(n, r)| suf.strip_prefix(n).map(|t| (r, t)))?;
            if !tail.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            suffixes.push((rank, tail.parse().unwrap_or(0)));
        }
        let (digits, letter) = match main.as_bytes().last()? {
            c if c.is_ascii_lowercase() => (&main[..main.len() - 1], Some(*c as char)),
            _ => (main, None),
        };
        let nums: Vec<&str> = digits.split('.').collect();
        if nums
            .iter()
            .any(|n| n.is_empty() || !n.bytes().all(|c| c.is_ascii_digit()))
        {
            return None;
        }
        Some(Self {
            nums,
            letter,
            suffixes,
            rev,
        })
    }

    fn cmp_to(&self, o: &Self) -> Ordering {
        for i in 0..self.nums.len().max(o.nums.len()) {
            let ord = match (self.nums.get(i), o.nums.get(i)) {
                (Some(x), Some(y)) if i > 0 && (x.starts_with('0') || y.starts_with('0')) => {
                    x.trim_end_matches('0').cmp(y.trim_end_matches('0'))
                }
                (Some(x), Some(y)) => {
                    let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                    x.len().cmp(&y.len()).then_with(|| x.cmp(y))
                }
                (Some(_), None) => Ordering::Greater,
                (None, _) => Ordering::Less,
            };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        self.letter
            .cmp(&o.letter)
            .then_with(|| {
                // A missing suffix ranks between `_rc` (3) and `_p` (5).
                for i in 0..self.suffixes.len().max(o.suffixes.len()) {
                    let x = self.suffixes.get(i).copied().unwrap_or((4, 0));
                    let y = o.suffixes.get(i).copied().unwrap_or((4, 0));
                    if x != y {
                        return x.cmp(&y);
                    }
                }
                Ordering::Equal
            })
            .then(self.rev.cmp(&o.rev))
    }
}

/// Slot without its `/subslot` part.
fn base_slot(slot: &str) -> &str {
    slot.split('/').next().unwrap_or(slot)
}

/// Per installed slot, the best visible (not masked, keyword accepted by
/// `accept` and the package's `rules`) version of the same slot newer than the installed one.
/// `installed` is `(version, slot)`; an unknown slot is looked up from the
/// available version with the same string, else every slot is considered.
pub fn slot_upgrades(
    available: &[VersionInfo],
    installed: &[(String, String)],
    accept: &Accept,
    rules: &Applicable<'_>,
) -> Vec<SlotUpgrade> {
    let mut by_slot: Vec<(String, String)> = Vec::new();
    for (ver, slot) in installed {
        let slot = if slot.is_empty() {
            available
                .iter()
                .find(|a| &a.version == ver)
                .map(|a| base_slot(&a.slot).to_owned())
                .unwrap_or_default()
        } else {
            base_slot(slot).to_owned()
        };
        match by_slot.iter_mut().find(|(s, _)| *s == slot) {
            Some((_, v)) => {
                if vercmp(ver, v) == Ordering::Greater {
                    v.clone_from(ver);
                }
            }
            None => by_slot.push((slot, ver.clone())),
        }
    }
    by_slot
        .into_iter()
        .filter_map(|(slot, from)| {
            let in_slot = || {
                available
                    .iter()
                    .filter(|a| slot.is_empty() || base_slot(&a.slot) == slot)
            };
            // A `[use]` rule may mask or accept a newer version: unknowable.
            if in_slot()
                .any(|a| vercmp(&a.version, &from) == Ordering::Greater && rules.uncertain(a))
            {
                return None;
            }
            let to = in_slot()
                .filter(|a| rules.visible(a) && rules.keyword_ok(a, accept))
                .map(|a| a.version.as_str())
                .max_by(|x, y| vercmp(x, y))?;
            (vercmp(to, &from) == Ordering::Greater).then(|| SlotUpgrade {
                slot,
                from,
                to: to.to_owned(),
            })
        })
        .collect()
}

/// One search hit served by `GET /api/v1/packages/search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchItem {
    pub category: String,
    pub package: String,
    #[serde(default)]
    pub versions: Vec<String>,
    #[serde(default)]
    pub installed: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// Upgrades per installed slot (empty until [`SearchItem::annotate`]).
    #[serde(default)]
    pub upgrades: Vec<SlotUpgrade>,
    /// `upgrades` is not empty.
    #[serde(default)]
    pub upgradable: bool,
    /// Only for upgradable packages and only when a fresh complete update
    /// plan is cached: whether the plan upgrades the package (backlog P25).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_plan: Option<bool>,
    #[serde(skip)]
    avail: Vec<VersionInfo>,
    #[serde(skip)]
    inst: Vec<(String, String)>,
}

impl SearchItem {
    /// Compute `upgrades`/`upgradable` for this host and its per-package
    /// rules; `plan` (fresh default plan, if any) fills `in_plan`.
    pub fn annotate(&mut self, accept: &Accept, rules: &PkgRules, plan: Option<&PlanIndex>) {
        let ap = rules.for_cp(&self.category, &self.package);
        self.upgrades = slot_upgrades(&self.avail, &self.inst, accept, &ap);
        self.upgradable = !self.upgrades.is_empty();
        self.in_plan = plan_verdict(self.upgradable, plan, &self.category, &self.package);
    }
}

fn plan_verdict(upgradable: bool, plan: Option<&PlanIndex>, cat: &str, pkg: &str) -> Option<bool> {
    plan.filter(|_| upgradable)
        .and_then(|p| p.verdict(&format!("{cat}/{pkg}")))
}

/// Detail served by `GET /api/v1/packages/{cat}/{pkg}`: the subset of the
/// eix `--exact` hit the UI needs. `installed_version` is the first
/// installed version, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detail {
    pub cp: String,
    #[serde(default)]
    pub available_versions: Vec<String>,
    #[serde(default)]
    pub installed_version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    /// Upgrades per installed slot (empty until [`Detail::annotate`]).
    #[serde(default)]
    pub upgrades: Vec<SlotUpgrade>,
    #[serde(default)]
    pub upgradable: bool,
    /// See [`SearchItem::in_plan`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_plan: Option<bool>,
    #[serde(skip)]
    avail: Vec<VersionInfo>,
    #[serde(skip)]
    inst: Vec<(String, String)>,
}

impl Detail {
    /// See [`SearchItem::annotate`].
    pub fn annotate(&mut self, accept: &Accept, rules: &PkgRules, plan: Option<&PlanIndex>) {
        let (cat, pkg) = self.cp.split_once('/').unwrap_or(("", &self.cp));
        let ap = rules.for_cp(cat, pkg);
        self.upgrades = slot_upgrades(&self.avail, &self.inst, accept, &ap);
        self.upgradable = !self.upgrades.is_empty();
        self.in_plan = plan_verdict(self.upgradable, plan, cat, pkg);
    }
}

#[derive(Debug, Deserialize)]
struct EixVersion {
    #[serde(default)]
    version: String,
    #[serde(default)]
    slot: String,
    #[serde(default)]
    keywords: String,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    masked: bool,
}

#[derive(Debug, Deserialize)]
struct EixInstalled {
    #[serde(default)]
    version: String,
    #[serde(default)]
    slot: String,
}

/// Raw eix `--json` line (`package_json` in `eix.rs`).
#[derive(Debug, Deserialize)]
struct RawHit {
    category: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    licenses: Option<String>,
    #[serde(default)]
    versions: Vec<EixVersion>,
    #[serde(default)]
    installed: Vec<EixInstalled>,
}

fn version_infos(raw: &[EixVersion]) -> Vec<VersionInfo> {
    raw.iter()
        .map(|v| VersionInfo {
            version: v.version.clone(),
            slot: v.slot.clone(),
            keywords: v.keywords.clone(),
            repo: v.repo.clone(),
            masked: v.masked,
        })
        .collect()
}

fn hit_item(raw: RawHit) -> SearchItem {
    SearchItem {
        avail: version_infos(&raw.versions),
        inst: raw
            .installed
            .iter()
            .map(|i| (i.version.clone(), i.slot.clone()))
            .collect(),
        upgrades: Vec::new(),
        upgradable: false,
        in_plan: None,
        category: raw.category,
        package: raw.name,
        versions: raw.versions.into_iter().map(|v| v.version).collect(),
        installed: raw.installed.into_iter().map(|v| v.version).collect(),
        description: raw.description.filter(|s| !s.is_empty()),
        homepage: raw.homepage.filter(|s| !s.is_empty()),
    }
}

/// Parse `sestante eix --json` stdout: one JSON object per line, blank
/// lines skipped. A non-empty unparseable line is an error.
pub fn parse_search(stdout: &str) -> Result<Vec<SearchItem>, String> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<RawHit>(line)
                .map(hit_item)
                .map_err(|e| format!("invalid eix --json line: {e}"))
        })
        .collect()
}

/// Parse the first hit of `sestante eix --json --exact <cp>` stdout into
/// a [`Detail`]; empty output means the package was not found.
pub fn parse_detail(stdout: &str, cp: &str) -> Result<Detail, String> {
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| format!("package not found: {cp}"))?;
    let raw: RawHit =
        serde_json::from_str(line).map_err(|e| format!("invalid eix --json line: {e}"))?;
    Ok(Detail {
        avail: version_infos(&raw.versions),
        inst: raw
            .installed
            .iter()
            .map(|i| (i.version.clone(), i.slot.clone()))
            .collect(),
        upgrades: Vec::new(),
        upgradable: false,
        in_plan: None,
        cp: cp.to_owned(),
        available_versions: raw.versions.into_iter().map(|v| v.version).collect(),
        installed_version: raw.installed.into_iter().next().map(|v| v.version),
        description: raw.description.filter(|s| !s.is_empty()),
        homepage: raw.homepage.filter(|s| !s.is_empty()),
        license: raw.licenses.filter(|s| !s.is_empty()),
    })
}

/// One available version with the per-version eix fields the package page
/// shows (slot, keywords, repo, masked); missing fields stay empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionInfo {
    pub version: String,
    pub slot: String,
    pub keywords: String,
    pub repo: String,
    pub masked: bool,
}

/// Per-version detail of the first hit of `sestante eix --json --exact`.
pub fn parse_versions(stdout: &str) -> Result<Vec<VersionInfo>, String> {
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| "package not found".to_owned())?;
    let raw: RawHit =
        serde_json::from_str(line).map_err(|e| format!("invalid eix --json line: {e}"))?;
    Ok(raw
        .versions
        .into_iter()
        .map(|v| VersionInfo {
            version: v.version,
            slot: v.slot,
            keywords: v.keywords,
            repo: v.repo,
            masked: v.masked,
        })
        .collect())
}

/// Clamp the `limit` query param: default 50, pinned to `1..=200`.
/// Missing or unparseable values fall back to the default (never 400).
pub fn clamp_limit(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200)
}

/// argv for an exact `category/package` lookup. sestante's eix does not match
/// `--exact cat/pkg` (exit 1, "No matches found"); it needs `--category cat`
/// plus the bare package name. `cp` must already be validated.
pub fn exact_argv(sestante_bin: &str, cp: &str) -> Vec<String> {
    let (cat, pkg) = cp.split_once('/').unwrap_or(("", cp));
    let mut argv = vec![
        sestante_bin.to_owned(),
        "eix".to_owned(),
        "--json".to_owned(),
    ];
    if !cat.is_empty() {
        argv.push("--category".to_owned());
        argv.push(cat.to_owned());
    }
    argv.push("--exact".to_owned());
    argv.push(pkg.to_owned());
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = r#"{"category":"app-shells","name":"bash","description":"Bourne-Again SHell","homepage":"https://gnu.org","licenses":"GPL-3","versions":[{"version":"5.2","slot":"0","keywords":"amd64","eapi":"8","repo":"gentoo","masked":false}],"installed":[{"version":"5.2","slot":"0"}]}"#;

    #[test]
    fn parses_search_hit() {
        let v = parse_search(LINE).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].category, "app-shells");
        assert_eq!(v[0].package, "bash");
        assert_eq!(v[0].versions, vec!["5.2"]);
        assert_eq!(v[0].installed, vec!["5.2"]);
        assert_eq!(v[0].description.as_deref(), Some("Bourne-Again SHell"));
    }

    #[test]
    fn skips_blank_lines_and_rejects_garbage() {
        assert!(parse_search("\n  \n").unwrap().is_empty());
        assert!(parse_search("not json").is_err());
        assert!(parse_search("{\"category\":\"a\"}").is_err());
    }

    #[test]
    fn parses_detail_and_not_found() {
        let d = parse_detail(LINE, "app-shells/bash").unwrap();
        assert_eq!(d.cp, "app-shells/bash");
        assert_eq!(d.available_versions, vec!["5.2"]);
        assert_eq!(d.installed_version.as_deref(), Some("5.2"));
        assert_eq!(d.license.as_deref(), Some("GPL-3"));
        assert!(parse_detail("  \n", "a/b").is_err());
    }

    fn vi(version: &str, slot: &str, keywords: &str, masked: bool) -> VersionInfo {
        VersionInfo {
            version: version.to_owned(),
            slot: slot.to_owned(),
            keywords: keywords.to_owned(),
            repo: "gentoo".to_owned(),
            masked,
        }
    }

    fn inst(v: &str, s: &str) -> (String, String) {
        (v.to_owned(), s.to_owned())
    }

    fn stable() -> Accept {
        Accept {
            arch: "amd64".to_owned(),
            testing: false,
        }
    }

    fn none() -> Applicable<'static> {
        Applicable::default()
    }

    #[test]
    fn vercmp_follows_pms() {
        use std::cmp::Ordering::{Equal, Greater, Less};
        assert_eq!(vercmp("1.0-r1", "1.0"), Greater);
        assert_eq!(vercmp("1.0", "1.0-r1"), Less);
        assert_eq!(vercmp("3.11.10", "3.11.9"), Greater);
        assert_eq!(vercmp("1.0a", "1.0"), Greater);
        assert_eq!(vercmp("1.0_rc1", "1.0"), Less);
        assert_eq!(vercmp("1.0_alpha2", "1.0_beta1"), Less);
        assert_eq!(vercmp("1.0_p1", "1.0"), Greater);
        assert_eq!(vercmp("1.0_p1", "1.0-r5"), Greater);
        assert_eq!(vercmp("1.01", "1.1"), Less);
        assert_eq!(vercmp("1.0", "1.0.1"), Less);
        assert_eq!(vercmp("5.2_p3", "5.2_p3"), Equal);
        assert_eq!(vercmp("9999", "5.2"), Greater);
    }

    #[test]
    fn use_dependency_rules_hide_the_upgrade_of_covered_versions() {
        let avail = [
            vi("1.0", "0", "amd64", false),
            vi("2.0", "0", "amd64", false),
            vi("3.0", "1", "amd64", false),
        ];
        let inst_all = [inst("1.0", "0"), inst("3.0", "1")];
        let plain = crate::pkgrules::PkgRules::default();
        assert_eq!(
            slot_upgrades(&avail, &inst_all, &stable(), &plain.for_cp("app", "x")).len(),
            1
        );
        let l = |s: &str| vec![s.to_owned()];
        // Mask rule with [use] on 2.0: the upgrade of slot 0 is unknowable.
        let rules = crate::pkgrules::PkgRules::from_lines(&[], &[], &l("=app/x-2.0[ssl]"));
        let up = slot_upgrades(&avail, &inst_all, &stable(), &rules.for_cp("app", "x"));
        assert!(up.is_empty(), "{up:?}");
        // A rule that covers only older/installed versions changes nothing.
        let rules = crate::pkgrules::PkgRules::from_lines(&[], &[], &l("<app/x-2.0[ssl]"));
        let up = slot_upgrades(&avail, &inst_all, &stable(), &rules.for_cp("app", "x"));
        assert_eq!(up.len(), 1);
    }

    #[test]
    fn upgrades_are_computed_per_slot() {
        let avail = [
            vi("3.11.8", "3.11", "amd64", false),
            vi("3.11.9", "3.11", "amd64", false),
            vi("3.12.4", "3.12", "amd64", false),
            vi("3.13.0", "3.13", "amd64", false),
        ];
        let up = slot_upgrades(
            &avail,
            &[inst("3.11.8", "3.11"), inst("3.12.4", "3.12")],
            &stable(),
            &none(),
        );
        assert_eq!(
            up,
            vec![SlotUpgrade {
                slot: "3.11".into(),
                from: "3.11.8".into(),
                to: "3.11.9".into()
            }]
        );
        assert_eq!(describe_upgrades(&up), "slot 3.11: 3.11.8 → 3.11.9");
        // A newer version in another (uninstalled) slot is not an upgrade.
        assert!(slot_upgrades(&avail, &[inst("3.12.4", "3.12")], &stable(), &none()).is_empty());
    }

    #[test]
    fn masked_and_testing_versions_are_ignored() {
        let avail = [
            vi("1.0", "0", "amd64", false),
            vi("1.1", "0", "amd64", true),
            vi("1.2", "0", "~amd64", false),
            vi("1.3", "0", "-* ~arm64", false),
        ];
        let i = [inst("1.0", "0")];
        assert!(slot_upgrades(&avail, &i, &stable(), &none()).is_empty());
        let testing = Accept {
            arch: "amd64".into(),
            testing: true,
        };
        let up = slot_upgrades(&avail, &i, &testing, &none());
        assert_eq!(up[0].to, "1.2");
    }

    #[test]
    fn revision_bump_is_an_upgrade_and_unknown_slot_is_resolved() {
        let avail = [
            vi("2.0", "2", "amd64", false),
            vi("2.0-r1", "2", "amd64", false),
        ];
        let up = slot_upgrades(&avail, &[inst("2.0", "")], &stable(), &none());
        assert_eq!((up[0].slot.as_str(), up[0].to.as_str()), ("2", "2.0-r1"));
        assert!(slot_upgrades(&avail, &[inst("2.0-r1", "2/2.1")], &stable(), &none()).is_empty());
    }

    #[test]
    fn search_item_is_annotated() {
        let line = r#"{"category":"a","name":"b","versions":[{"version":"1","slot":"0","keywords":"amd64","masked":false},{"version":"2","slot":"0","keywords":"~amd64","masked":false}],"installed":[{"version":"1","slot":"0"}]}"#;
        let mut it = parse_search(line).unwrap().remove(0);
        it.annotate(&stable(), &PkgRules::default(), None);
        assert!(!it.upgradable && it.upgrades.is_empty());
        it.annotate(
            &Accept {
                arch: "amd64".into(),
                testing: true,
            },
            &PkgRules::default(),
            None,
        );
        assert!(it.upgradable);
    }

    #[test]
    fn clamps_limit() {
        assert_eq!(clamp_limit(None), 50);
        assert_eq!(clamp_limit(Some("nope")), 50);
        assert_eq!(clamp_limit(Some("0")), 1);
        assert_eq!(clamp_limit(Some("10")), 10);
        assert_eq!(clamp_limit(Some("1000000")), 200);
    }

    #[test]
    fn exact_argv_splits_category() {
        assert_eq!(
            exact_argv("sestante", "sys-apps/portage"),
            [
                "sestante",
                "eix",
                "--json",
                "--category",
                "sys-apps",
                "--exact",
                "portage"
            ]
        );
    }

    const HIT: &str = r#"{"category":"a","name":"b","versions":[{"version":"1","slot":"0","keywords":"amd64","masked":false},{"version":"2","slot":"0","keywords":"~amd64","masked":false},{"version":"3","slot":"0","keywords":"amd64","masked":true}],"installed":[{"version":"1","slot":"0"}]}"#;

    fn annotated(kw: &[&str], unmask: &[&str], mask: &[&str], testing: bool) -> SearchItem {
        let l = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let rules = PkgRules::from_lines(&l(kw), &l(unmask), &l(mask));
        let mut it = parse_search(HIT).unwrap().remove(0);
        let accept = Accept {
            arch: "amd64".into(),
            testing,
        };
        it.annotate(&accept, &rules, None);
        it
    }

    #[test]
    fn accept_keywords_make_a_testing_version_a_candidate() {
        // No files: unchanged behaviour (testing and masked ignored).
        assert!(!annotated(&[], &[], &[], false).upgradable);
        let it = annotated(&["a/b ~amd64"], &[], &[], false);
        assert!(it.upgradable);
        assert_eq!(it.upgrades[0].to, "2");
        // A line for another package or version changes nothing.
        assert!(!annotated(&["a/c ~amd64"], &[], &[], false).upgradable);
        assert!(!annotated(&[">=a/b-3 ~amd64"], &[], &[], false).upgradable);
    }

    #[test]
    fn unmask_and_mask_change_visibility() {
        let it = annotated(&["a/b **"], &["=a/b-3"], &[], false);
        assert_eq!(it.upgrades[0].to, "3");
        let it = annotated(&[], &["=a/b-3"], &[], false);
        assert_eq!(it.upgrades[0].to, "3");
        // package.mask hides version 2 on a testing host.
        let it = annotated(&[], &[], &["=a/b-2"], true);
        assert!(!it.upgradable);
    }

    #[test]
    fn plan_verdict_sets_in_plan_and_title() {
        let ok = r#"{"entries":[{"category":"a","package":"b","outcome":"upgrade","version":"2"}],"aborted":null}"#;
        let plan = PlanIndex::from_stdout(ok).unwrap();
        let mut it = parse_search(HIT).unwrap().remove(0);
        let rules = PkgRules::from_lines(&["a/b ~amd64".to_owned()], &[], &[]);
        it.annotate(&stable(), &rules, Some(&plan));
        assert_eq!(it.in_plan, Some(true));
        assert!(upgrade_title(&it.upgrades, it.in_plan).ends_with("(nel piano di aggiornamento)"));
        let empty = PlanIndex::from_stdout(r#"{"entries":[],"aborted":null}"#).unwrap();
        it.annotate(&stable(), &rules, Some(&empty));
        assert_eq!(it.in_plan, Some(false));
        assert!(upgrade_title(&it.upgrades, it.in_plan).contains("non nel piano corrente"));
        // An aborted plan cannot vouch for an absence.
        let aborted = PlanIndex::from_stdout(
            r#"{"entries":[],"aborted":{"reason":"masked-dep","atom":"x","parent":"y"}}"#,
        )
        .unwrap();
        it.annotate(&stable(), &rules, Some(&aborted));
        assert_eq!(it.in_plan, None);
        // Not upgradable: no verdict, no title.
        it.annotate(&stable(), &PkgRules::default(), Some(&empty));
        assert_eq!(it.in_plan, None);
        assert_eq!(upgrade_title(&it.upgrades, Some(false)), "");
    }
}
