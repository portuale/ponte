import { t } from "./i18n.js";

// Dependency graph of the installed packages (backlog P49).
//
// Data: GET /api/v1/depgraph -> { nodes: [{cpv, cp, ver, slot, cluster, sets,
// direct, needed_by, needs}], edges: [[from, to]], clusters, unresolved }.
// An edge [a, b] means "a needs b". The pure helpers at the top are tested
// with `node --test tests/js`; <ponte-depgraph> drives Cytoscape.js
// (static/cytoscape.min.js) from them.

export const CLUSTERS = ["system", "profile", "world", "none"];
export const CLUSTER_LABEL = {
  system: "@system",
  profile: "@profile",
  world: "@world",
  // A getter: the translation is looked up on each use, not at module load.
  get none() {
    return t("senza set");
  },
};
const COLORS = { system: "#0f5c9a", profile: "#7b4fb8", world: "#c46a00", none: "#7a828f" };

/** Adjacency lists (needs / needed-by) over the node indices. */
export function indexGraph(data) {
  const n = data.nodes.length;
  const out = Array.from({ length: n }, () => []);
  const inn = Array.from({ length: n }, () => []);
  for (const [a, b] of data.edges) {
    out[a].push(b);
    inn[b].push(a);
  }
  // Build-only dependencies: `a` needs `b` only to be built.
  const buildOut = Array.from({ length: n }, () => []);
  const buildInn = Array.from({ length: n }, () => []);
  for (const [a, b] of data.build_edges ?? []) {
    buildOut[a].push(b);
    buildInn[b].push(a);
  }
  return { nodes: data.nodes, out, inn, buildOut, buildInn, clusters: data.clusters ?? {} };
}

/** Name of a node without its category: `dev-lang/python` -> `python`. */
export function shortName(node) {
  const i = node.cp.indexOf("/");
  return i < 0 ? node.cp : node.cp.slice(i + 1);
}

/**
 * The packages of `cluster` to draw: the most used first, those used by more
 * than `hubLimit` packages left out (glibc and its kind tie everything
 * together and ruin a layout) unless pinned, at most `limit` of them plus the
 * pinned ones.
 */
export function members(g, cluster, { hubLimit = Infinity, limit = 150, pinned = new Set() } = {}) {
  const all = [];
  g.nodes.forEach((node, i) => {
    if (node.cluster === cluster) all.push(i);
  });
  const keep = [];
  let hubs = 0;
  for (const i of all) {
    if (pinned.has(i)) continue;
    if (g.nodes[i].needed_by > hubLimit) hubs += 1;
    else keep.push(i);
  }
  keep.sort((a, b) => g.nodes[b].needed_by - g.nodes[a].needed_by || a - b);
  const shown = keep.slice(0, limit);
  for (const i of all) if (pinned.has(i)) shown.push(i);
  return { shown, total: all.length, hubs, rest: keep.length - Math.min(keep.length, limit) };
}

/**
 * Why a package is installed: the shortest chain of dependents from `idx` up
 * to a package a set names directly. `[idx, …, root]`, each one needing the
 * one before it; `[idx]` when it is named itself; `null` when nothing leads
 * to it (it is in no set).
 */
export function whyPath(g, idx) {
  if (g.nodes[idx].direct.length > 0) return [idx];
  // Prefer a package named by the set the cluster stands for, so the answer
  // agrees with the cluster the package is drawn in; any set otherwise.
  const own = g.nodes[idx].cluster;
  // A runtime chain explains better than one through a build dependency.
  for (const build of [false, true]) {
    const path =
      climb(g, idx, (n) => n.direct.includes(own), build) ?? climb(g, idx, (n) => n.direct.length > 0, build);
    if (path) return path;
  }
  return null;
}

/** Whether `a` needs `b` only to build. */
export function isBuildStep(g, a, b) {
  return !g.out[a].includes(b) && (g.buildOut?.[a]?.includes(b) ?? false);
}

function climb(g, idx, isRoot, build) {
  const from = new Map([[idx, -1]]);
  const queue = [idx];
  for (let head = 0; head < queue.length; head += 1) {
    const cur = queue[head];
    const ups = build ? g.inn[cur].concat(g.buildInn?.[cur] ?? []) : g.inn[cur];
    for (const up of ups) {
      if (from.has(up)) continue;
      from.set(up, cur);
      if (isRoot(g.nodes[up])) {
        const path = [];
        for (let at = up; at !== -1; at = from.get(at)) path.push(at);
        return path.reverse();
      }
      queue.push(up);
    }
  }
  return null;
}

/** Packages whose name contains `query` (case-insensitive), best first. */
export function searchNodes(g, query, limit = 12) {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const scored = [];
  g.nodes.forEach((node, i) => {
    const cpv = node.cpv.toLowerCase();
    if (!cpv.includes(q)) return;
    const name = shortName(node).toLowerCase();
    let score = 3;
    if (name.startsWith(q)) score = 0;
    else if (node.cp.toLowerCase().startsWith(q)) score = 1;
    else if (name.includes(q)) score = 2;
    scored.push([score, cpv, i]);
  });
  scored.sort((a, b) => a[0] - b[0] || (a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0));
  return scored.slice(0, limit).map((s) => s[2]);
}

/** Every index whose name matches, for highlighting. */
export function matchSet(g, query) {
  const q = query.trim().toLowerCase();
  const found = new Set();
  if (!q) return found;
  g.nodes.forEach((node, i) => {
    if (node.cpv.toLowerCase().includes(q)) found.add(i);
  });
  return found;
}

/** The package, what it needs and what needs it (at most `limit` each). */
export function neighbourhood(g, idx, limit = 60) {
  const byUse = (a, b) => g.nodes[b].needed_by - g.nodes[a].needed_by || a - b;
  const needs = [...g.out[idx]].sort(byUse).slice(0, limit);
  const needers = [...g.inn[idx]].sort(byUse).slice(0, limit);
  return { needs, needers };
}

/**
 * What to draw, as plain data: `{ nodes, edges }` with ids `c:<cluster>` for
 * a cluster, `n<i>` for a package. An expanded cluster is a parent of its
 * packages; edges to packages that are not drawn are folded into an edge to
 * their cluster when that one is collapsed, and dropped otherwise.
 */
export function buildScene(g, { expanded, pinned, hubLimit, limit = 150, limits = new Map(), build = false, path = null }) {
  const nodes = [];
  const shown = new Set();
  const counts = {};
  for (const c of CLUSTERS) {
    const total = g.clusters[c] ?? 0;
    counts[c] = total;
    if (total === 0) continue;
    if (!expanded.has(c)) {
      nodes.push({ id: `c:${c}`, kind: "cluster", cluster: c, label: `${CLUSTER_LABEL[c]} (${total})`, count: total });
      continue;
    }
    const m = members(g, c, { hubLimit, limit: limits.get(c) ?? limit, pinned });
    const hidden = m.hubs + m.rest;
    const note = hidden > 0 ? t(" · {0} di {1}", m.shown.length, total) : ` (${total})`;
    nodes.push({ id: `c:${c}`, kind: "group", cluster: c, label: `${CLUSTER_LABEL[c]}${note}`, count: total });
    for (const i of m.shown) {
      shown.add(i);
      const node = g.nodes[i];
      nodes.push({
        id: `n${i}`,
        kind: "pkg",
        idx: i,
        parent: `c:${c}`,
        cluster: c,
        label: shortName(node),
        size: 12 + Math.min(34, Math.sqrt(node.needed_by) * 3),
      });
    }
    // The packages past the limit stand as one node that brings in the next.
    if (m.rest > 0) {
      nodes.push({ id: `more:${c}`, kind: "more", parent: `c:${c}`, cluster: c, label: t("altri {0}", m.rest), count: m.rest });
    }
  }
  const edges = [];
  const folded = new Map();
  const end = (i) => (shown.has(i) ? `n${i}` : `c:${g.nodes[i].cluster}`);
  g.out.forEach((targets, from) => {
    for (const to of targets) {
      const fromShown = shown.has(from);
      const toShown = shown.has(to);
      const a = end(from);
      const b = end(to);
      if (a === b) continue;
      // An edge touching a package of an expanded cluster that is not drawn
      // has no end to attach to.
      if ((!fromShown && !isCollapsed(g, expanded, from)) || (!toShown && !isCollapsed(g, expanded, to))) {
        continue;
      }
      if (fromShown && toShown) {
        edges.push({ id: `e:${from}>${to}`, source: a, target: b, weight: 1, from, to });
      } else {
        const key = `${a}>${b}`;
        folded.set(key, { id: `a:${key}`, source: a, target: b, weight: (folded.get(key)?.weight ?? 0) + 1 });
      }
    }
  });
  // Build edges join drawn packages only: all of them on request, otherwise
  // just those the highlighted path goes through.
  const drawBuild = (from, to) => {
    if (shown.has(from) && shown.has(to)) {
      edges.push({ id: `e:${from}>${to}`, source: `n${from}`, target: `n${to}`, weight: 1, from, to, build: 1 });
    }
  };
  if (build) g.buildOut.forEach((targets, from) => targets.forEach((to) => drawBuild(from, to)));
  else {
    for (let k = 0; path && k + 1 < path.length; k += 1) {
      if (isBuildStep(g, path[k + 1], path[k])) drawBuild(path[k + 1], path[k]);
    }
  }
  return { nodes, edges: [...edges, ...folded.values()], shown };
}

function isCollapsed(g, expanded, idx) {
  return !expanded.has(g.nodes[idx].cluster);
}

/** Where the packages of `old` (indices) are in `next`, by name and version. */
export function remap(old, next, indices) {
  const at = new Map(next.nodes.map((node, i) => [node.cpv, i]));
  return indices.map((i) => at.get(old.nodes[i].cpv)).filter((i) => i !== undefined);
}

export const palette = COLORS;

// ---------------------------------------------------------------------------

function el(tag, attrs = {}, text = "") {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  if (text) node.textContent = text;
  return node;
}

export class PonteDepgraph extends HTMLElement {
  #g = null;
  #cy = null;
  #expanded = new Set();
  #pinned = new Set();
  #selected = null;
  #hits = new Set();
  #hubLimit = 150;
  #focus = null;
  #build = false;
  /** How many packages of a cluster are drawn, once more were asked for. */
  #limits = new Map();
  #revision = null;
  #timer = null;
  #byId = (id) => document.getElementById(id);

  connectedCallback() {
    this.#status(t("caricamento del grafo…"));
    if (typeof globalThis.cytoscape !== "function") {
      this.#status(t("libreria del grafo non disponibile"));
      return;
    }
    this.#fetch()
      .then((data) => this.#start(data))
      .catch((e) => this.#status(t("grafo non disponibile: {0}", e.message)));
  }

  async #fetch(suffix = "") {
    const src = this.getAttribute("src") ?? "/api/v1/depgraph";
    const res = await fetch(src + suffix, { headers: { accept: "application/json" } });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return res.json();
  }

  /** Offer a reload when the server's graph is no longer the drawn one. */
  async checkRevision() {
    const button = this.#byId("dg-reload");
    if (!button || document.hidden) return;
    try {
      const { revision } = await this.#fetch("/revision");
      button.hidden = revision === this.#revision;
    } catch {
      // A server that is away says so elsewhere; ask again later.
    }
  }

  /** Load the graph again, keeping what is open and selected. */
  async #reload() {
    const data = await this.#fetch();
    const old = this.#g;
    const next = indexGraph(data);
    this.#pinned = new Set(remap(old, next, [...this.#pinned]));
    this.#selected = this.#selected === null ? null : (remap(old, next, [this.#selected])[0] ?? null);
    this.#focus = this.#focus === null ? null : (remap(old, next, [this.#focus])[0] ?? null);
    this.#g = next;
    this.#revision = data.revision;
    this.#showCounts(data);
    this.#hits = matchSet(next, this.#byId("dg-q")?.value ?? "");
    this.#render(true);
    if (this.#selected === null) this.#panel(null);
    this.#byId("dg-reload").hidden = true;
  }

  disconnectedCallback() {
    clearInterval(this.#timer);
    this.#cy?.destroy();
  }

  /** The Cytoscape instance (for tests and the console). */
  get cy() {
    return this.#cy;
  }

  #status(text) {
    const s = this.#byId("dg-status");
    if (s) s.textContent = text;
  }

  #start(data) {
    this.#g = indexGraph(data);
    this.#revision = data.revision;
    this.#showCounts(data);
    this.#cy = globalThis.cytoscape({
      container: this,
      elements: [],
      minZoom: 0.05,
      maxZoom: 4,
      wheelSensitivity: 0.25,
      style: this.#style(),
    });
    this.#cy.on("tap", "node", (event) => this.#tapNode(event.target));
    this.#cy.on("tap", (event) => {
      if (event.target === this.#cy) this.#clearSelection();
    });
    this.#bindControls();
    this.#render(true);
    this.#timer = setInterval(() => this.checkRevision(), 30_000);
  }

  #showCounts(data) {
    const parts = CLUSTERS.filter((c) => (data.clusters[c] ?? 0) > 0).map(
      (c) => `${CLUSTER_LABEL[c]} ${data.clusters[c]}`,
    );
    this.#status(t("{0} pacchetti · {1} dipendenze · {2}", data.nodes.length, data.edges.length, parts.join(" · ")));
  }

  #style() {
    const color = (ele) => COLORS[ele.data("cluster")] ?? COLORS.none;
    return [
      {
        selector: "node[kind = 'pkg']",
        style: {
          "background-color": color,
          width: "data(size)",
          height: "data(size)",
          label: "data(label)",
          "font-size": 9,
          color: "#1f2430",
          "min-zoomed-font-size": 8,
          "text-valign": "bottom",
          "text-margin-y": 2,
        },
      },
      {
        selector: "node[kind = 'cluster']",
        style: {
          "background-color": color,
          shape: "round-rectangle",
          width: "mapData(count, 1, 1000, 95, 150)",
          height: "mapData(count, 1, 1000, 40, 90)",
          label: "data(label)",
          color: "#fff",
          "font-size": 13,
          "font-weight": 600,
          "text-valign": "center",
          "text-wrap": "wrap",
        },
      },
      {
        selector: "node[kind = 'more']",
        style: {
          "background-color": "#fff",
          "border-width": 2,
          "border-style": "dashed",
          "border-color": color,
          shape: "round-rectangle",
          width: 60,
          height: 28,
          label: "data(label)",
          "font-size": 10,
          color,
          "text-valign": "center",
        },
      },
      {
        selector: "node[kind = 'group']",
        style: {
          "background-color": color,
          "background-opacity": 0.07,
          "border-color": color,
          "border-width": 2,
          label: "data(label)",
          "font-size": 14,
          "font-weight": 600,
          color,
          "text-valign": "top",
          "text-margin-y": -4,
          shape: "round-rectangle",
          padding: 18,
        },
      },
      {
        selector: "edge",
        style: {
          width: "mapData(weight, 1, 400, 1, 8)",
          "line-color": "#9aa3b2",
          "target-arrow-color": "#9aa3b2",
          "target-arrow-shape": "triangle",
          "arrow-scale": 0.7,
          "curve-style": "bezier",
          opacity: 0.18,
        },
      },
      // Packages that do not match stay readable; edges fade further, or the
      // hairball would come back.
      { selector: "edge[build = 1]", style: { "line-style": "dashed", "line-color": "#2e7d32", "target-arrow-color": "#2e7d32" } },
      { selector: "node.dim", style: { opacity: 0.55 } },
      { selector: "edge.dim", style: { opacity: 0.07 } },
      { selector: "node.hit", style: { "border-width": 4, "border-color": "#e0a800", opacity: 1 } },
      { selector: "node.sel", style: { "border-width": 4, "border-color": "#111827", opacity: 1 } },
      { selector: "node.nb", style: { opacity: 1 } },
      { selector: "edge.nb", style: { opacity: 0.85, "line-color": "#374151", "target-arrow-color": "#374151", width: 2 } },
      {
        selector: "edge.path",
        style: { opacity: 1, "line-color": "#c62828", "target-arrow-color": "#c62828", width: 4 },
      },
      { selector: "node.path", style: { "border-width": 4, "border-color": "#c62828", opacity: 1 } },
    ];
  }

  #bindControls() {
    const q = this.#byId("dg-q");
    let timer = null;
    q?.addEventListener("input", () => {
      clearTimeout(timer);
      timer = setTimeout(() => this.#search(q.value), 120);
    });
    q?.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        const first = searchNodes(this.#g, q.value, 1)[0];
        if (first !== undefined) this.#reveal(first);
      }
    });
    const hubs = this.#byId("dg-hubs");
    hubs?.addEventListener("change", () => {
      this.#hubLimit = hubs.checked ? 150 : Infinity;
      this.#render(true);
    });
    const build = this.#byId("dg-build");
    build?.addEventListener("change", () => {
      this.#build = build.checked;
      this.#render(false);
    });
    this.#byId("dg-reload")?.addEventListener("click", () => {
      this.#reload().catch((e) => this.#status(t("grafo non disponibile: {0}", e.message)));
    });
    this.#byId("dg-reset")?.addEventListener("click", () => {
      this.#expanded.clear();
      this.#pinned.clear();
      this.#limits.clear();
      this.#focus = null;
      this.#selected = null;
      this.#render(true);
      this.#panel(null);
    });
    this.#byId("dg-fit")?.addEventListener("click", () => this.#cy.fit(undefined, 30));
  }

  #search(text) {
    this.#hits = matchSet(this.#g, text);
    const list = this.#byId("dg-results");
    if (list) {
      list.replaceChildren();
      const found = searchNodes(this.#g, text, 12);
      for (const i of found) {
        const node = this.#g.nodes[i];
        const li = el("li");
        const b = el("button", { type: "button", class: "linkbtn" }, `${node.cp}-${node.ver}`);
        b.addEventListener("click", () => this.#reveal(i));
        li.append(b, el("span", { class: "muted small" }, ` ${CLUSTER_LABEL[node.cluster]}`));
        list.append(li);
      }
      const more = this.#hits.size - found.length;
      if (text.trim() && this.#hits.size === 0) list.append(el("li", { class: "muted" }, t("nessun pacchetto trovato")));
      else if (more > 0) list.append(el("li", { class: "muted small" }, t("altri {0} non elencati", more)));
    }
    this.#paint();
  }

  /** Make `idx` visible (its cluster expanded, the node drawn) and select it. */
  #reveal(idx) {
    this.#focus = null;
    this.#expanded.add(this.#g.nodes[idx].cluster);
    this.#pinned.add(idx);
    this.#selected = idx;
    this.#render(false);
  }

  #tapNode(node) {
    const kind = node.data("kind");
    if (kind === "cluster") {
      this.#expanded.add(node.data("cluster"));
      this.#render(true);
    } else if (kind === "more") {
      this.#showMore(node.data("cluster"));
    } else if (kind === "group") {
      this.#panelCluster(node.data("cluster"));
    } else if (kind === "pkg") {
      this.#select(node.data("idx"));
    }
  }

  #showMore(cluster) {
    this.#limits.set(cluster, (this.#limits.get(cluster) ?? 150) + 150);
    this.#render(true);
  }

  /** Select a drawn package; redraw first when its path is not all drawn. */
  #select(idx) {
    this.#selected = idx;
    const path = whyPath(this.#g, idx) ?? [];
    const drawn = path.every((i) => this.#cy.getElementById(`n${i}`).nonempty());
    if (drawn || this.#focus !== null) this.#decorate();
    else this.#render(false);
  }

  #clearSelection() {
    this.#selected = null;
    this.#decorate();
  }

  #render(fit) {
    const g = this.#g;
    const cy = this.#cy;
    let scene;
    if (this.#focus !== null) {
      scene = this.#focusScene(this.#focus);
    } else {
      // The path to a set must be drawn whole.
      if (this.#selected !== null) {
        const path = whyPath(g, this.#selected);
        if (path) for (const i of path) this.#pinned.add(i);
        for (const i of path ?? []) this.#expanded.add(g.nodes[i].cluster);
      }
      scene = buildScene(g, {
        expanded: this.#expanded,
        pinned: this.#pinned,
        hubLimit: this.#hubLimit,
        build: this.#build,
        limits: this.#limits,
        path: this.#selected === null ? null : whyPath(g, this.#selected),
      });
    }
    cy.batch(() => {
      cy.elements().remove();
      cy.add([
        ...scene.nodes.map((n) => ({ group: "nodes", data: n })),
        ...scene.edges.map((e) => ({ group: "edges", data: e })),
      ]);
    });
    this.#arrange();
    if (fit || this.#selected === null) cy.fit(undefined, 30);
    this.#decorate();
    if (this.#selected !== null) {
      const node = cy.getElementById(`n${this.#selected}`);
      if (node.nonempty()) cy.animate({ center: { eles: node }, zoom: Math.max(cy.zoom(), 0.9) }, { duration: 200 });
    }
  }

  /**
   * Lay the drawn graph out. A group's packages are laid out on their own
   * (`cose` for those joined to another one in the group, a grid for the
   * rest) and the groups stand side by side; collapsed clusters wait in a
   * column to their left. In the neighbourhood view there is one `cose`.
   */
  #arrange() {
    const cy = this.#cy;
    const cose = {
      name: "cose",
      animate: false,
      randomize: true,
      fit: false,
      padding: 20,
      nodeRepulsion: () => 9000,
      idealEdgeLength: () => 70,
      numIter: 600,
    };
    const groups = cy.nodes("[kind = 'group']");
    if (groups.empty()) {
      cy.layout({ ...cose, fit: true }).run();
      if (cy.nodes("[kind = 'cluster']").length > 1) {
        cy.layout({ name: "circle", animate: false, fit: true, padding: 60 }).run();
      }
      return;
    }
    let x = 0;
    groups.forEach((group) => {
      const kids = group.children();
      const linked = kids.filter((n) => n.edgesWith(kids).nonempty());
      const loose = kids.difference(linked);
      let width = 0;
      let height = 0;
      if (linked.nonempty()) {
        // `cose` wants a whole graph: lay the linked packages out in a
        // headless instance and copy the positions back.
        const flat = globalThis.cytoscape({
          headless: true,
          elements: [
            ...linked.map((n) => ({ group: "nodes", data: { id: n.id(), size: n.data("size") } })),
            ...linked.edgesWith(linked).map((e) => ({ group: "edges", data: { id: e.id(), source: e.source().id(), target: e.target().id() } })),
          ],
        });
        flat.layout(cose).run();
        const bb = flat.nodes().boundingBox();
        linked.forEach((n) => {
          const at = flat.getElementById(n.id()).position();
          n.position({ x: x + at.x - bb.x1, y: at.y - bb.y1 });
        });
        flat.destroy();
        width = bb.w;
        height = bb.h;
      }
      if (loose.nonempty()) {
        const perRow = Math.max(4, Math.min(14, Math.ceil(Math.sqrt(loose.length * 2))));
        const gap = 46;
        loose.forEach((node, k) => {
          node.position({
            x: x + (k % perRow) * gap,
            y: height + (height > 0 ? 70 : 0) + Math.floor(k / perRow) * gap,
          });
        });
        width = Math.max(width, Math.min(loose.length, perRow) * gap);
      }
      x += width + 180;
    });
    const box = groups.boundingBox();
    const parked = cy.nodes("[kind = 'cluster']");
    const step = Math.max(110, box.h / Math.max(1, parked.length));
    const top = box.y1 + (box.h - step * (parked.length - 1)) / 2;
    parked.forEach((node, k) => node.position({ x: box.x1 - 160, y: top + k * step }));
  }

  #focusScene(idx) {
    const g = this.#g;
    const { needs, needers } = neighbourhood(g, idx, 60);
    const set = new Set([idx, ...needs, ...needers]);
    const nodes = [...set].map((i) => ({
      id: `n${i}`,
      kind: "pkg",
      idx: i,
      cluster: g.nodes[i].cluster,
      label: shortName(g.nodes[i]),
      size: i === idx ? 40 : 14 + Math.min(24, Math.sqrt(g.nodes[i].needed_by) * 2),
    }));
    const edges = [];
    for (const from of set) {
      for (const to of g.out[from]) {
        if (set.has(to)) edges.push({ id: `e:${from}>${to}`, source: `n${from}`, target: `n${to}`, weight: 1, from, to });
      }
      for (const to of this.#build ? g.buildOut[from] : []) {
        if (set.has(to)) edges.push({ id: `e:${from}>${to}`, source: `n${from}`, target: `n${to}`, weight: 1, from, to, build: 1 });
      }
    }
    return { nodes, edges, shown: set };
  }

  /** Highlights: search hits, selection, its neighbours, the path to a set. */
  #decorate() {
    this.#paint();
    const cy = this.#cy;
    cy.elements().removeClass("sel nb path");
    const idx = this.#selected;
    if (idx === null) {
      this.#panel(null);
      return;
    }
    const node = cy.getElementById(`n${idx}`);
    if (node.nonempty()) {
      node.addClass("sel");
      node.neighborhood().addClass("nb");
      node.connectedEdges().addClass("nb");
    }
    const path = whyPath(this.#g, idx);
    if (path) {
      for (let k = 0; k < path.length; k += 1) {
        cy.getElementById(`n${path[k]}`).addClass("path");
        if (k + 1 < path.length) cy.getElementById(`e:${path[k + 1]}>${path[k]}`).addClass("path");
      }
    }
    this.#panel(idx, path);
  }

  #paint() {
    const cy = this.#cy;
    cy.elements().removeClass("hit dim");
    if (this.#hits.size === 0) return;
    cy.nodes("[kind = 'pkg']").forEach((n) => {
      if (this.#hits.has(n.data("idx"))) n.addClass("hit");
      else n.addClass("dim");
    });
    cy.edges().addClass("dim");
  }

  #panelCluster(cluster) {
    const box = this.#byId("dg-panel-body");
    if (!box) return;
    const g = this.#g;
    box.replaceChildren(el("h2", {}, CLUSTER_LABEL[cluster]));
    box.append(el("p", { class: "muted" }, t("{0} pacchetti", g.clusters[cluster] ?? 0)));
    const b = el("button", { type: "button", class: "btn" }, t("Comprimi"));
    b.addEventListener("click", () => {
      this.#expanded.delete(cluster);
      for (const i of [...this.#pinned]) if (g.nodes[i].cluster === cluster) this.#pinned.delete(i);
      this.#render(true);
    });
    box.append(b);
    const { rest } = members(g, cluster, {
      hubLimit: this.#hubLimit,
      limit: this.#limits.get(cluster) ?? 150,
      pinned: this.#pinned,
    });
    if (rest > 0) {
      const more = el("button", { type: "button", class: "btn" }, t("Mostra altri {0}", Math.min(150, rest)));
      more.addEventListener("click", () => {
        this.#showMore(cluster);
        this.#panelCluster(cluster);
      });
      box.append(" ", more);
    }
  }

  #panel(idx, path) {
    const box = this.#byId("dg-panel-body");
    if (!box) return;
    if (idx === null) {
      box.replaceChildren(
        el("p", { class: "muted" }, t("Scegli un pacchetto per vedere cosa richiede, chi lo richiede e perché è installato.")),
      );
      return;
    }
    const g = this.#g;
    const node = g.nodes[idx];
    box.replaceChildren(el("h2", { class: "mono" }, node.cp));
    box.append(
      el("p", { class: "muted" }, `${node.ver}${node.slot ? t(" · slot {0}", node.slot) : ""} · ${CLUSTER_LABEL[node.cluster]}`),
    );
    const link = el("a", { href: `/packages/${node.cp}` }, t("Pagina del pacchetto"));
    box.append(el("p", {}, ""));
    box.lastChild.append(link);
    const why = el("p", {});
    if (path === null) {
      why.textContent = t("Nessun set lo richiede: è un candidato di depclean.");
    } else if (path.length === 1) {
      why.textContent = t("Lo nomina direttamente: {0}.", node.direct.map((s) => CLUSTER_LABEL[s]).join(", "));
    } else {
      const root = g.nodes[path[path.length - 1]];
      why.textContent = t(
        "Installato perché {0} ({1}) lo richiede, in {2} passi: ",
        root.cp,
        root.direct.map((s) => CLUSTER_LABEL[s]).join(", "),
        path.length - 1,
      );
      path
        .slice()
        .reverse()
        .forEach((p, k) => {
          if (k > 0) why.append(" → ");
          why.append(this.#nodeButton(p));
        });
      if (path.slice(1).some((up, k) => isBuildStep(g, up, path[k]))) {
        why.append(el("span", { class: "muted" }, ` ${t("(almeno un passo serve solo per la build o l'installazione)")}`));
      }
    }
    box.append(el("h3", {}, t("Perché è installato")), why);
    const { needs, needers } = neighbourhood(g, idx, 40);
    box.append(
      this.#list(t("Richiede ({0})", g.out[idx].length), needs),
      this.#list(t("Richiesto da ({0})", g.inn[idx].length), needers),
    );
    if (g.buildInn[idx].length > 0) {
      box.append(this.#list(t("Serve per la build di ({0})", g.buildInn[idx].length), g.buildInn[idx].slice(0, 40)));
    }
    const focus = el("button", { type: "button", class: "btn" }, this.#focus === null ? t("Solo il vicinato") : t("Torna al grafo"));
    focus.addEventListener("click", () => {
      this.#focus = this.#focus === null ? idx : null;
      this.#render(true);
    });
    box.append(focus);
  }

  #nodeButton(i) {
    const b = el("button", { type: "button", class: "linkbtn" }, this.#g.nodes[i].cp);
    b.addEventListener("click", () => this.#reveal(i));
    return b;
  }

  #list(title, indices) {
    const wrap = el("div", {});
    wrap.append(el("h3", {}, title));
    const ul = el("ul", { class: "dg-list" });
    for (const i of indices) {
      const li = el("li");
      li.append(this.#nodeButton(i));
      ul.append(li);
    }
    if (indices.length === 0) ul.append(el("li", { class: "muted" }, t("nessuno")));
    wrap.append(ul);
    return wrap;
  }
}

if (typeof customElements !== "undefined" && !customElements.get("ponte-depgraph")) {
  customElements.define("ponte-depgraph", PonteDepgraph);
}
