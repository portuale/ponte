//! Dependency graph of the installed packages (backlog P49).
//!
//! Nodes are the installed `cat/pkg-ver` entries; an edge `a -> b` means "a
//! needs b at run time" (`RDEPEND` and `PDEPEND`, as `sestante qdepends -r -p
//! --json` prints them: USE conditionals already evaluated, `|| ( )` groups
//! flattened). Each atom is resolved against the installed set by
//! `category/name` and, when the atom names one, by slot; version operators
//! are not evaluated (the installed set holds the version the dependency was
//! satisfied with) and blockers are not edges.
//!
//! Build and install dependencies (`DEPEND`, `BDEPEND`, `IDEPEND`) are kept apart, in
//! [`Graph::build_edges`]: they count for the sets, as `emerge --depclean`
//! keeps them by default (`--with-bdeps=y`), and are drawn only on request.
//!
//! The clusters are the package sets: `@system` and `@profile` from the
//! `packages` files of the profile chain (`*atom` = system, `atom` = profile),
//! `@world` from the world file and from the user sets named in `world_sets`
//! next to it (static files in `<portage dir>/sets`; sets Portage computes,
//! like `@preserved-rebuild`, are not followed). A package belongs to the first set, in that
//! order, whose dependency closure reaches it, or to `none`: installed, yet
//! pulled in by no set (what `emerge --depclean` would take out).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use askama::Template;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::Html,
    routing::get,
};
use serde_json::{Value, json};

use crate::{AppState, api, profile_chain};

/// Argv (after the `sestante` binary) of the dependency listing.
pub(crate) const QDEPENDS_ARGS: &[&str] =
    &["qdepends", "-d", "-r", "-p", "-b", "-I", "--json", "*"];

/// The set names, in the priority order that decides the cluster.
pub const SETS: [&str; 3] = ["system", "profile", "world"];

/// What an atom names: `category/name` and an optional slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Atom {
    pub cp: String,
    pub slot: Option<String>,
}

/// Drop a trailing `-r<N>` and then a trailing `-<version>` (a dash followed
/// by a digit): `cat/pn-1.2-r1` -> `cat/pn`.
fn strip_version(s: &str) -> &str {
    let mut s = s;
    if let Some((head, rev)) = s.rsplit_once('-')
        && rev.len() > 1
        && rev.starts_with('r')
        && rev[1..].bytes().all(|b| b.is_ascii_digit())
    {
        s = head;
    }
    if let Some((head, ver)) = s.rsplit_once('-')
        && ver.starts_with(|c: char| c.is_ascii_digit())
    {
        return head;
    }
    s
}

/// `>=cat/pn-1.2:3.14/3.14=[use]` -> `cat/pn` and slot `3.14`. Blockers
/// (`!`, `!!`), sets (`@x`) and text that is not an atom give `None`.
pub fn parse_atom(text: &str) -> Option<Atom> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('!') || text.starts_with('@') {
        return None;
    }
    let text = text.split('[').next().unwrap_or(text);
    let (head, rest) = match text.split_once(':') {
        Some((head, rest)) => (head, Some(rest)),
        None => (text, None),
    };
    let body = head.trim_start_matches(['<', '>', '=', '~']);
    let has_operator = body.len() != head.len();
    let body = body.trim_end_matches('*');
    let cp = if has_operator {
        strip_version(body)
    } else {
        body
    };
    let (category, name) = cp.split_once('/')?;
    if category.is_empty() || name.is_empty() || name.contains('/') {
        return None;
    }
    // `cat/pn::repo` has no slot; `cat/pn:3:repo` and `cat/pn:3/4=` do.
    let slot = rest
        .filter(|r| !r.starts_with(':'))
        .map(|r| r.split(':').next().unwrap_or(r))
        .map(|r| r.split(['/', '=']).next().unwrap_or(r))
        .filter(|r| !r.is_empty() && *r != "*")
        .map(ToOwned::to_owned);
    Some(Atom {
        cp: cp.to_owned(),
        slot,
    })
}

/// One installed package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub cpv: String,
    pub cp: String,
    pub ver: String,
    pub slot: String,
}

/// The installed packages and their runtime edges.
#[derive(Debug, Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    /// `(from, to)`: `from` needs `to`. Sorted, without duplicates or loops.
    pub edges: Vec<(usize, usize)>,
    /// `(from, to)`: `from` needs `to` only to be built; never also in
    /// `edges`. Sorted.
    pub build_edges: Vec<(usize, usize)>,
    /// Atoms that matched no installed package (optional alternatives,
    /// packages removed since).
    pub unresolved: usize,
}

/// `{"cpv":…,"deps":{"RDEPEND":[…],"PDEPEND":[…]}}` lines into
/// `(cpv, atoms)`; lines that do not parse are skipped.
pub fn parse_qdepends(stdout: &str) -> Vec<(String, Vec<String>)> {
    parse_keys(stdout, &["RDEPEND", "PDEPEND"])
}

/// Like [`parse_qdepends`] for the build and install dependencies.
pub fn parse_qdepends_build(stdout: &str) -> Vec<(String, Vec<String>)> {
    parse_keys(stdout, &["DEPEND", "BDEPEND", "IDEPEND"])
}

/// The atoms of `keys`; a key the line lacks has none.
fn parse_keys(stdout: &str, keys: &[&str]) -> Vec<(String, Vec<String>)> {
    stdout
        .lines()
        .filter_map(|line| {
            let value: Value = serde_json::from_str(line.trim()).ok()?;
            let cpv = value.get("cpv")?.as_str()?.to_owned();
            let mut atoms = Vec::new();
            let deps = value.get("deps")?;
            for key in keys {
                for atom in deps
                    .get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(atom) = atom.as_str() {
                        atoms.push(atom.to_owned());
                    }
                }
            }
            Some((cpv, atoms))
        })
        .collect()
}

/// Build the graph. `slots` maps `cat/pkg-ver` to its slot (`qlist`).
pub fn build(deps: &[(String, Vec<String>)], slots: &HashMap<String, String>) -> Graph {
    let mut nodes: Vec<Node> = deps
        .iter()
        .map(|(cpv, _)| {
            let cp = strip_version(cpv).to_owned();
            let ver = cpv.get(cp.len() + 1..).unwrap_or_default().to_owned();
            let slot = slots
                .get(cpv)
                .map(|s| s.split('/').next().unwrap_or(s).to_owned())
                .unwrap_or_default();
            Node {
                cpv: cpv.clone(),
                cp,
                ver,
                slot,
            }
        })
        .collect();
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by(|a, b| nodes[*a].cpv.cmp(&nodes[*b].cpv));
    let atoms: Vec<&Vec<String>> = order.iter().map(|i| &deps[*i].1).collect();
    nodes = order.iter().map(|i| nodes[*i].clone()).collect();

    let mut by_cp: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        by_cp.entry(node.cp.as_str()).or_default().push(i);
    }
    let mut edges = HashSet::new();
    let mut unresolved = 0;
    for (from, list) in atoms.iter().enumerate() {
        for text in *list {
            let Some(atom) = parse_atom(text) else {
                continue;
            };
            let found: Vec<usize> = by_cp
                .get(atom.cp.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|to| *to != from)
                .filter(|to| atom.slot.as_ref().is_none_or(|s| nodes[*to].slot == *s))
                .collect();
            if found.is_empty() {
                unresolved += 1;
            }
            for to in found {
                edges.insert((from, to));
            }
        }
    }
    let mut edges: Vec<(usize, usize)> = edges.into_iter().collect();
    edges.sort_unstable();
    Graph {
        nodes,
        edges,
        build_edges: Vec::new(),
        unresolved,
    }
}

/// Resolve the build dependencies against the nodes of `graph`; an edge that
/// is already a runtime one is not repeated.
pub fn add_build_edges(graph: &mut Graph, deps: &[(String, Vec<String>)]) {
    let index: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.cpv.as_str(), i))
        .collect();
    let mut by_cp: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, node) in graph.nodes.iter().enumerate() {
        by_cp.entry(node.cp.as_str()).or_default().push(i);
    }
    let runtime: HashSet<(usize, usize)> = graph.edges.iter().copied().collect();
    let mut edges = HashSet::new();
    for (cpv, atoms) in deps {
        let Some(&from) = index.get(cpv.as_str()) else {
            continue;
        };
        for atom in atoms.iter().filter_map(|a| parse_atom(a)) {
            for &to in by_cp.get(atom.cp.as_str()).into_iter().flatten() {
                let slot_fits = atom
                    .slot
                    .as_ref()
                    .is_none_or(|s| graph.nodes[to].slot == *s);
                if to != from && slot_fits && !runtime.contains(&(from, to)) {
                    edges.insert((from, to));
                }
            }
        }
    }
    graph.build_edges = edges.into_iter().collect();
    graph.build_edges.sort_unstable();
}

/// The atoms that name each set directly.
#[derive(Debug, Default)]
pub struct SetAtoms {
    pub system: Vec<Atom>,
    pub profile: Vec<Atom>,
    pub world: Vec<Atom>,
}

/// Apply the `packages` files of a profile chain, farthest parent first:
/// `*atom` is system, `atom` is profile, `-*atom` and `-atom` remove them.
pub fn parse_packages<'a>(layers: impl IntoIterator<Item = &'a str>) -> (Vec<Atom>, Vec<Atom>) {
    // text -> is_system, in insertion order.
    let mut entries: Vec<(String, bool)> = Vec::new();
    for text in layers {
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(atom) = line.strip_prefix("-*") {
                entries.retain(|(a, sys)| !(*sys && a == atom));
            } else if let Some(atom) = line.strip_prefix('-') {
                entries.retain(|(a, sys)| !(!*sys && a == atom));
            } else if let Some(atom) = line.strip_prefix('*') {
                if !entries.iter().any(|(a, sys)| *sys && a == atom) {
                    entries.push((atom.to_owned(), true));
                }
            } else if !entries.iter().any(|(a, sys)| !*sys && a == line) {
                entries.push((line.to_owned(), false));
            }
        }
    }
    let atoms = |system: bool| {
        entries
            .iter()
            .filter(|(_, sys)| *sys == system)
            .filter_map(|(a, _)| parse_atom(a))
            .collect::<Vec<_>>()
    };
    (atoms(true), atoms(false))
}

/// `@system`/`@profile` atoms read from the profile chain of `make_profile`;
/// empty when the chain cannot be followed.
fn profile_atoms(make_profile: &Path) -> (Vec<Atom>, Vec<Atom>) {
    let repos = profile_chain::Repos::load();
    let Some(layers) = profile_chain::chain_order(make_profile, &repos) else {
        return (Vec::new(), Vec::new());
    };
    let texts: Vec<String> = layers
        .iter()
        .map(|dir| std::fs::read_to_string(dir.join("packages")).unwrap_or_default())
        .collect();
    parse_packages(texts.iter().map(String::as_str))
}

/// The atoms of the user sets `world_sets` names, following the sets they
/// name in turn; each set is read once and only from `sets_dir`.
fn world_sets_atoms(world_sets: &Path, sets_dir: &Path) -> Vec<Atom> {
    let lines = |path: &Path| -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect()
    };
    let mut queue = lines(world_sets);
    let mut seen = HashSet::new();
    let mut atoms = Vec::new();
    while let Some(line) = queue.pop() {
        match line.strip_prefix('@') {
            // A set name is one path component, so it cannot leave the dir.
            Some(name) => {
                if !name.contains('/') && !name.starts_with('.') && seen.insert(name.to_owned()) {
                    queue.extend(lines(&sets_dir.join(name)));
                }
            }
            None => atoms.extend(parse_atom(&line)),
        }
    }
    atoms
}

/// The result of placing the packages in their sets.
#[derive(Debug)]
pub struct Analysis {
    /// Per node: the first set that reaches it, `none` otherwise.
    pub cluster: Vec<&'static str>,
    /// Per node and set (in [`SETS`] order): reached by the set's closure.
    pub reached: Vec<[bool; 3]>,
    /// Per node and set: named directly by the set.
    pub direct: Vec<[bool; 3]>,
    /// Per node: how many packages need it / how many it needs.
    pub needed_by: Vec<usize>,
    pub needs: Vec<usize>,
}

fn roots(graph: &Graph, atoms: &[Atom]) -> Vec<usize> {
    let mut found = Vec::new();
    for (i, node) in graph.nodes.iter().enumerate() {
        if atoms
            .iter()
            .any(|a| a.cp == node.cp && a.slot.as_ref().is_none_or(|s| *s == node.slot))
        {
            found.push(i);
        }
    }
    found
}

/// Place every package in its set(s).
pub fn analyse(graph: &Graph, sets: &SetAtoms) -> Analysis {
    let n = graph.nodes.len();
    let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut needed_by = vec![0; n];
    for (from, to) in &graph.edges {
        out_edges[*from].push(*to);
        needed_by[*to] += 1;
    }
    // The sets keep what is needed to build, too.
    let mut closure = out_edges.clone();
    for (from, to) in &graph.build_edges {
        closure[*from].push(*to);
    }
    let mut reached = vec![[false; 3]; n];
    let mut direct = vec![[false; 3]; n];
    for (k, atoms) in [&sets.system, &sets.profile, &sets.world]
        .iter()
        .enumerate()
    {
        let start = roots(graph, atoms);
        let mut queue: VecDeque<usize> = VecDeque::new();
        for i in start {
            direct[i][k] = true;
            if !reached[i][k] {
                reached[i][k] = true;
                queue.push_back(i);
            }
        }
        while let Some(i) = queue.pop_front() {
            for &to in &closure[i] {
                if !reached[to][k] {
                    reached[to][k] = true;
                    queue.push_back(to);
                }
            }
        }
    }
    let cluster = reached
        .iter()
        .map(|r| {
            SETS.iter()
                .zip(r)
                .find_map(|(name, hit)| hit.then_some(*name))
                .unwrap_or("none")
        })
        .collect();
    Analysis {
        cluster,
        reached,
        direct,
        needed_by,
        needs: out_edges.iter().map(Vec::len).collect(),
    }
}

fn names(flags: &[bool; 3]) -> Vec<&'static str> {
    SETS.iter()
        .zip(flags)
        .filter_map(|(name, hit)| hit.then_some(*name))
        .collect()
}

/// The JSON of `GET /api/v1/depgraph`.
pub fn to_json(graph: &Graph, analysis: &Analysis) -> Value {
    let nodes: Vec<Value> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            json!({
                "cpv": node.cpv, "cp": node.cp, "ver": node.ver, "slot": node.slot,
                "cluster": analysis.cluster[i],
                "sets": names(&analysis.reached[i]),
                "direct": names(&analysis.direct[i]),
                "needed_by": analysis.needed_by[i],
                "needs": analysis.needs[i],
            })
        })
        .collect();
    let mut clusters: BTreeMap<&str, usize> = BTreeMap::new();
    for c in &analysis.cluster {
        *clusters.entry(c).or_default() += 1;
    }
    let edges: Vec<[usize; 2]> = graph.edges.iter().map(|(a, b)| [*a, *b]).collect();
    json!({
        "nodes": nodes,
        "edges": edges,
        "build_edges": graph.build_edges.iter().map(|(a, b)| [*a, *b]).collect::<Vec<_>>(),
        "clusters": clusters,
        "unresolved": graph.unresolved,
    })
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/depgraph", get(depgraph))
        .route("/api/v1/depgraph/revision", get(revision))
        .route("/graph", get(page))
        .route("/graph/table", get(table))
}

#[derive(Template)]
#[template(path = "graph.html")]
struct GraphPage {
    title: String,
    active: &'static str,
}

/// `GET /graph`: the page; the graph itself loads from the API.
async fn page() -> Html<String> {
    Html(crate::templates::render_html(GraphPage {
        title: crate::i18n::t("Grafo delle dipendenze"),
        active: "installed",
    }))
}

fn failure(code: &str, message: String) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": { "code": code, "message": message } })),
    )
}

/// `GET /api/v1/depgraph`: `{nodes, edges, build_edges, clusters,
/// unresolved, revision}`.
async fn depgraph(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    match load(&state).await {
        Ok((graph, analysis)) => (StatusCode::OK, Json(with_revision(&graph, &analysis))),
        Err((code, message)) => failure(code, message),
    }
}

/// `GET /api/v1/depgraph/revision`: `{revision}` alone, for an open page to
/// notice that the installed packages or the sets changed.
async fn revision(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    match load(&state).await {
        Ok((graph, analysis)) => {
            let revision = with_revision(&graph, &analysis)["revision"].take();
            (StatusCode::OK, Json(json!({ "revision": revision })))
        }
        Err((code, message)) => failure(code, message),
    }
}

/// [`to_json`] plus a hash of its content.
fn with_revision(graph: &Graph, analysis: &Analysis) -> Value {
    let mut value = to_json(graph, analysis);
    let mut hasher = DefaultHasher::new();
    value.to_string().hash(&mut hasher);
    value["revision"] = Value::String(format!("{:016x}", hasher.finish()));
    value
}

/// Rows of the table per page.
const TABLE_PAGE: usize = 200;

/// Query of `GET /graph/table`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct TableQuery {
    /// Substring of `cat/pkg-ver`.
    q: String,
    /// `system`, `profile`, `world`, `none`, or empty for all.
    set: String,
    /// A `cpv`: list only what it needs (`rel=needs`) or what needs it.
    of: String,
    rel: String,
    page: usize,
}

/// The nodes the query selects, in graph (name) order.
fn select(graph: &Graph, analysis: &Analysis, query: &TableQuery) -> Vec<usize> {
    let related: Option<HashSet<usize>> =
        graph
            .nodes
            .iter()
            .position(|n| n.cpv == query.of)
            .map(|of| {
                let edges = if query.rel == "build" {
                    &graph.build_edges
                } else {
                    &graph.edges
                };
                edges
                    .iter()
                    .filter_map(|&(from, to)| {
                        if query.rel == "needs" {
                            (from == of).then_some(to)
                        } else {
                            (to == of).then_some(from)
                        }
                    })
                    .collect()
            });
    let q = query.q.trim().to_lowercase();
    (0..graph.nodes.len())
        // An unknown `of` selects nothing rather than everything.
        .filter(|i| query.of.is_empty() || related.as_ref().is_some_and(|r| r.contains(i)))
        .filter(|i| query.set.is_empty() || analysis.cluster[*i] == query.set)
        .filter(|i| q.is_empty() || graph.nodes[*i].cpv.to_lowercase().contains(&q))
        .collect()
}

struct TableRow {
    cpv: String,
    cpv_url: String,
    cp: String,
    ver: String,
    slot: String,
    set: String,
    also: String,
    needs: usize,
    needed_by: usize,
    /// How many need it only to be built.
    build_needed_by: usize,
}

#[derive(Template)]
#[template(path = "graph_table.html")]
struct TablePage {
    title: String,
    active: &'static str,
    q: String,
    set: String,
    of: String,
    needs_rel: bool,
    build_rel: bool,
    sets: Vec<(&'static str, String)>,
    rows: Vec<TableRow>,
    summary: String,
    previous: String,
    next: String,
    error: String,
}

fn set_label(set: &str) -> String {
    match set {
        "none" => crate::i18n::t("senza set"),
        other => format!("@{other}"),
    }
}

/// `GET /graph/table`: the graph as a table, for keyboards, screen readers
/// and browsers without JavaScript (backlog P50).
async fn table(State(state): State<AppState>, Query(query): Query<TableQuery>) -> Html<String> {
    let mut page = TablePage {
        title: crate::i18n::t("Dipendenze in tabella"),
        active: "installed",
        q: query.q.clone(),
        set: query.set.clone(),
        of: query.of.clone(),
        needs_rel: query.rel == "needs",
        build_rel: query.rel == "build",
        sets: SETS
            .iter()
            .copied()
            .chain(["none"])
            .map(|s| (s, set_label(s)))
            .collect(),
        rows: Vec::new(),
        summary: String::new(),
        previous: String::new(),
        next: String::new(),
        error: String::new(),
    };
    match load(&state).await {
        Ok((graph, analysis)) => {
            let found = select(&graph, &analysis, &query);
            let pages = found.len().div_ceil(TABLE_PAGE).max(1);
            let current = query.page.clamp(1, pages);
            page.summary = crate::i18n::tf(
                "{0} pacchetti · pagina {1} di {2}",
                &[&found.len(), &current, &pages],
            );
            let url = |to: usize| {
                use crate::templates::url_encode as enc;
                format!(
                    "/graph/table?q={}&set={}&of={}&rel={}&page={to}",
                    enc(&query.q),
                    enc(&query.set),
                    enc(&query.of),
                    enc(&query.rel),
                )
            };
            if current > 1 {
                page.previous = url(current - 1);
            }
            if current < pages {
                page.next = url(current + 1);
            }
            page.rows = found
                .into_iter()
                .skip((current - 1) * TABLE_PAGE)
                .take(TABLE_PAGE)
                .map(|i| {
                    let node = &graph.nodes[i];
                    let also: Vec<String> = names(&analysis.reached[i])
                        .into_iter()
                        .filter(|s| *s != analysis.cluster[i])
                        .map(set_label)
                        .collect();
                    TableRow {
                        cpv: node.cpv.clone(),
                        cpv_url: crate::templates::url_encode(&node.cpv),
                        cp: node.cp.clone(),
                        ver: node.ver.clone(),
                        slot: node.slot.clone(),
                        set: set_label(analysis.cluster[i]),
                        also: also.join(", "),
                        needs: analysis.needs[i],
                        needed_by: analysis.needed_by[i],
                        build_needed_by: graph.build_edges.iter().filter(|e| e.1 == i).count(),
                    }
                })
                .collect();
        }
        Err((_, message)) => page.error = message,
    }
    Html(crate::templates::render_html(page))
}

/// Read the installed packages and place them in their sets.
async fn load(state: &AppState) -> Result<(Graph, Analysis), (&'static str, String)> {
    let sestante = |args: &[&str]| -> Vec<String> {
        std::iter::once(state.config.sestante_bin.clone())
            .chain(args.iter().map(|a| (*a).to_owned()))
            .collect()
    };
    let (qdepends, qlist) = (
        sestante(QDEPENDS_ARGS),
        sestante(crate::installed::QLIST_ARGS),
    );
    let (deps, slots) = tokio::join!(
        state
            .cache
            .lookup_fresh("depgraph", &qdepends, api::READ_TIMEOUT_MS),
        state
            .cache
            .lookup_fresh("installed-slots", &qlist, api::READ_TIMEOUT_MS),
    );
    let deps = match deps {
        Ok(out) if out.exit == 0 => out,
        Ok(out) => {
            return Err((
                "qdepends_failed",
                format!(
                    "sestante qdepends exited {}: {}",
                    out.exit,
                    out.stderr.trim()
                ),
            ));
        }
        Err(e) => return Err(("cli_error", e.to_string())),
    };
    // Slots are a refinement: without them every dependency on a package
    // matches all of its installed slots.
    let slots = slots
        .ok()
        .filter(|out| out.exit == 0)
        .map(|out| {
            crate::installed::parse_qlist(&out.stdout)
                .into_iter()
                .map(|(cpv, sr)| (cpv, sr.slot))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let mut graph = build(&parse_qdepends(&deps.stdout), &slots);
    add_build_edges(&mut graph, &parse_qdepends_build(&deps.stdout));
    let (system, profile) = profile_atoms(&state.config.make_profile);
    let mut world: Vec<Atom> = crate::catalog::world_set(state)
        .iter()
        .filter_map(|a| parse_atom(a))
        .collect();
    let portage_dir = std::env::var_os("PONTE_PORTAGE_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from("/etc/portage"), PathBuf::from);
    world.extend(world_sets_atoms(
        &state.config.world_file.with_file_name("world_sets"),
        &portage_dir.join("sets"),
    ));
    let sets = SetAtoms {
        system,
        profile,
        world,
    };
    let analysis = analyse(&graph, &sets);
    Ok((graph, analysis))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(text: &str) -> Option<(String, Option<String>)> {
        parse_atom(text).map(|a| (a.cp, a.slot))
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    #[test]
    fn atoms_give_category_name_and_slot() {
        assert_eq!(
            atom("sys-libs/glibc"),
            Some(("sys-libs/glibc".into(), None))
        );
        assert_eq!(
            atom(">=sys-libs/glibc-2.44-r4"),
            Some(("sys-libs/glibc".into(), None))
        );
        assert_eq!(
            atom("dev-lang/python:3.14[bzip2(+),threads(+)]"),
            Some(("dev-lang/python".into(), s("3.14")))
        );
        assert_eq!(
            atom("=dev-libs/foo-1.2*:0/1.2="),
            Some(("dev-libs/foo".into(), s("0")))
        );
        assert_eq!(
            atom("virtual/zlib:0/1="),
            Some(("virtual/zlib".into(), s("0")))
        );
        assert_eq!(
            atom(">=sys-devel/gcc-4.2:*[openmp]"),
            Some(("sys-devel/gcc".into(), None))
        );
        assert_eq!(
            atom("dev-libs/foo::gentoo"),
            Some(("dev-libs/foo".into(), None))
        );
        assert_eq!(
            atom("x11-libs/gtk+:3"),
            Some(("x11-libs/gtk+".into(), s("3")))
        );
        // A name with a dash and a digit but no operator stays whole.
        assert_eq!(
            atom("dev-libs/lib-2d"),
            Some(("dev-libs/lib-2d".into(), None))
        );
    }

    #[test]
    fn blockers_sets_and_noise_are_not_atoms() {
        for text in [
            "!sys-apps/foo",
            "!!sys-apps/foo",
            "@world",
            "",
            "plain",
            "a/",
        ] {
            assert_eq!(atom(text), None, "{text}");
        }
    }

    fn deps(list: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        list.iter()
            .map(|(cpv, atoms)| {
                (
                    (*cpv).to_owned(),
                    atoms.iter().map(|a| (*a).to_owned()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn edges_follow_installed_packages_and_slots() {
        let installed = deps(&[
            (
                "app-misc/a-1",
                &[">=lib/b-1", "dev-lang/py:3.13", "!lib/old", "lib/gone"],
            ),
            ("lib/b-2", &["lib/c"]),
            ("lib/c-1-r2", &[]),
            ("dev-lang/py-3.12", &[]),
            ("dev-lang/py-3.13", &[]),
        ]);
        let slots: HashMap<String, String> = [
            ("dev-lang/py-3.12", "3.12"),
            ("dev-lang/py-3.13", "3.13/3.13"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        let g = build(&installed, &slots);
        let cpvs: Vec<&str> = g.nodes.iter().map(|n| n.cpv.as_str()).collect();
        assert_eq!(
            cpvs,
            [
                "app-misc/a-1",
                "dev-lang/py-3.12",
                "dev-lang/py-3.13",
                "lib/b-2",
                "lib/c-1-r2"
            ]
        );
        assert_eq!(g.nodes[4].cp, "lib/c");
        assert_eq!(g.nodes[4].ver, "1-r2");
        // a -> b, a -> py 3.13 only (slot), b -> c; the blocker and the
        // missing package are no edges, the missing one is counted.
        assert_eq!(g.edges, [(0, 2), (0, 3), (3, 4)]);
        assert_eq!(g.unresolved, 1);
    }

    #[test]
    fn build_dependencies_keep_a_package_in_its_set() {
        let out = concat!(
            r#"{"cpv":"w/a-1","deps":{"RDEPEND":["l/r"],"BDEPEND":["t/cc","l/r"]}}"#,
            "\n",
            r#"{"cpv":"l/r-1","deps":{"RDEPEND":[]}}"#,
            "\n",
            r#"{"cpv":"t/cc-1","deps":{"RDEPEND":["t/lib"]}}"#,
            "\n",
            r#"{"cpv":"t/lib-1","deps":{"RDEPEND":[]}}"#,
            "\n",
        );
        let mut g = build(&parse_qdepends(out), &HashMap::new());
        add_build_edges(&mut g, &parse_qdepends_build(out));
        let by_cp = |g: &Graph, cp: &str| g.nodes.iter().position(|n| n.cp == cp).unwrap();
        // `l/r` is already a runtime edge: only the compiler is build-only.
        assert_eq!(g.build_edges, [(by_cp(&g, "w/a"), by_cp(&g, "t/cc"))]);
        let sets = SetAtoms {
            world: atoms(&["w/a"]),
            ..SetAtoms::default()
        };
        let a = analyse(&g, &sets);
        assert_eq!(a.cluster[by_cp(&g, "t/cc")], "world");
        assert_eq!(a.cluster[by_cp(&g, "t/lib")], "world");
        // The counts stay those of the runtime edges.
        assert_eq!(a.needed_by[by_cp(&g, "t/cc")], 0);
    }

    #[test]
    fn world_sets_follow_nested_static_sets_once() {
        let dir = std::env::temp_dir().join(format!("ponte-sets-{}", std::process::id()));
        let sets = dir.join("sets");
        std::fs::create_dir_all(&sets).expect("dir");
        std::fs::write(dir.join("world_sets"), "@mine\n@preserved-rebuild\n@../x\n").unwrap();
        std::fs::write(sets.join("mine"), "# c\napp/a\n@more\n").unwrap();
        std::fs::write(sets.join("more"), "app/b:2\n@mine\n").unwrap();
        let mut cps: Vec<String> = world_sets_atoms(&dir.join("world_sets"), &sets)
            .into_iter()
            .map(|a| a.cp)
            .collect();
        cps.sort();
        assert_eq!(cps, ["app/a", "app/b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn packages_files_layer_system_and_profile() {
        let (system, profile) = parse_packages([
            "# base\n*sys-apps/baselayout\n*sys-apps/sed\nvirtual/os-headers\n",
            "-*sys-apps/sed\n*sys-apps/coreutils\n-virtual/os-headers\nsys-apps/portage # tail\n",
        ]);
        let cps = |v: &[Atom]| v.iter().map(|a| a.cp.clone()).collect::<Vec<_>>();
        assert_eq!(cps(&system), ["sys-apps/baselayout", "sys-apps/coreutils"]);
        assert_eq!(cps(&profile), ["sys-apps/portage"]);
    }

    fn atoms(list: &[&str]) -> Vec<Atom> {
        list.iter().filter_map(|a| parse_atom(a)).collect()
    }

    #[test]
    fn sets_claim_packages_in_priority_order_and_leave_orphans() {
        // world a -> b -> c ; system s -> c ; nobody -> z
        let installed = deps(&[
            ("w/a-1", &["w/b"]),
            ("w/b-1", &["l/c"]),
            ("l/c-1", &[]),
            ("s/s-1", &["l/c"]),
            ("z/z-1", &[]),
        ]);
        let g = build(&installed, &HashMap::new());
        let sets = SetAtoms {
            system: atoms(&["s/s"]),
            profile: Vec::new(),
            world: atoms(&["w/a"]),
        };
        let a = analyse(&g, &sets);
        let by_cp = |cp: &str| g.nodes.iter().position(|n| n.cp == cp).unwrap();
        assert_eq!(a.cluster[by_cp("w/a")], "world");
        assert_eq!(a.cluster[by_cp("w/b")], "world");
        // reached by both: the earlier set wins, both are listed.
        let c = by_cp("l/c");
        assert_eq!(a.cluster[c], "system");
        assert_eq!(names(&a.reached[c]), ["system", "world"]);
        assert!(names(&a.direct[c]).is_empty());
        assert_eq!(names(&a.direct[by_cp("w/a")]), ["world"]);
        assert_eq!(a.cluster[by_cp("z/z")], "none");
        assert_eq!(a.needed_by[c], 2);
        assert_eq!(a.needs[by_cp("w/a")], 1);
        let json = to_json(&g, &a);
        assert_eq!(json["clusters"]["none"], 1);
        assert_eq!(json["nodes"].as_array().unwrap().len(), 5);
        assert_eq!(json["edges"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn qdepends_lines_become_atoms_and_noise_is_skipped() {
        let out = concat!(
            "{\"cpv\":\"a/b-1\",\"deps\":{\"RDEPEND\":[\"c/d\"],\"PDEPEND\":[\"e/f\"]}}\n",
            "not json\n",
            "{\"cpv\":\"g/h-2\",\"deps\":{\"RDEPEND\":[],\"PDEPEND\":[]}}\n",
        );
        let parsed = parse_qdepends(out);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed[0],
            ("a/b-1".to_owned(), vec!["c/d".to_owned(), "e/f".to_owned()])
        );
    }
}
