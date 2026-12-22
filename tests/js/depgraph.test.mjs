// Pure helpers of the dependency graph (`static/depgraph.js`): `node --test tests/js`.
import assert from "node:assert/strict";
import test from "node:test";

globalThis.HTMLElement = class {};
globalThis.customElements = { define() {}, get() {} };
const { buildScene, indexGraph, isBuildStep, matchSet, members, neighbourhood, remap, searchNodes, whyPath } =
  await import("../../static/depgraph.js");

// w/a -> w/b -> l/c <- s/s ; l/hub needed by everyone ; z/z alone.
const node = (cp, cluster, needed_by, direct = []) => ({
  cpv: `${cp}-1`, cp, ver: "1", slot: "0", cluster, sets: [cluster], direct, needed_by, needs: 0,
});
const data = {
  nodes: [
    node("w/a", "world", 0, ["world"]),
    node("w/b", "world", 1),
    node("l/c", "system", 2),
    node("s/s", "system", 0, ["system"]),
    node("l/hub", "system", 300),
    node("z/z", "none", 0),
  ],
  edges: [[0, 1], [1, 2], [3, 2], [0, 4], [1, 4], [3, 4]],
  clusters: { system: 3, world: 2, none: 1 },
};
const g = indexGraph(data);

test("adjacency lists follow the edges", () => {
  assert.deepEqual(g.out[0], [1, 4]);
  assert.deepEqual(g.inn[2], [1, 3]);
});

test("members leave out hubs unless pinned and cap the list", () => {
  assert.deepEqual(members(g, "system", { hubLimit: 150 }).shown, [2, 3]);
  assert.equal(members(g, "system", { hubLimit: 150 }).hubs, 1);
  assert.deepEqual(members(g, "system", { hubLimit: 150, pinned: new Set([4]) }).shown, [2, 3, 4]);
  assert.deepEqual(members(g, "system", { limit: 1 }).shown, [4]);
  assert.equal(members(g, "system", { limit: 1 }).rest, 2);
});

test("why a package is installed: the shortest chain up to a set", () => {
  // l/c is needed by w/b (needed by w/a, world) and s/s (system): both 2 steps
  // or 1 step; the shortest wins.
  assert.deepEqual(whyPath(g, 2), [2, 3]);
  assert.deepEqual(whyPath(g, 0), [0]);
  assert.equal(whyPath(g, 5), null);
  assert.deepEqual(whyPath(g, 1), [1, 0]);
});

test("search ranks name prefixes first and counts every match", () => {
  assert.deepEqual(searchNodes(g, "W/").length, 2);
  assert.deepEqual(searchNodes(g, "hub"), [4]);
  assert.deepEqual(searchNodes(g, ""), []);
  assert.deepEqual([...matchSet(g, "l/")].sort(), [2, 4]);
});

test("neighbourhood lists needs and needers by use", () => {
  assert.deepEqual(neighbourhood(g, 1), { needs: [4, 2], needers: [0] });
});

test("collapsed clusters are one node, edges between them are folded", () => {
  const scene = buildScene(g, { expanded: new Set(), pinned: new Set(), hubLimit: 150 });
  assert.deepEqual(scene.nodes.map((n) => n.id), ["c:system", "c:world", "c:none"]);
  const edge = scene.edges.find((e) => e.source === "c:world" && e.target === "c:system");
  assert.equal(edge.weight, 3);
  assert.equal(scene.edges.length, 1);
});

test("an expanded cluster holds its packages; edges to hidden ones are dropped", () => {
  const scene = buildScene(g, { expanded: new Set(["world"]), pinned: new Set(), hubLimit: 150 });
  const ids = scene.nodes.map((n) => n.id);
  assert.ok(ids.includes("n0") && ids.includes("n1") && ids.includes("c:system"));
  assert.equal(scene.nodes.find((n) => n.id === "n0").parent, "c:world");
  // w/a -> w/b is drawn; w/b -> l/c and the hub fold into the system node.
  assert.ok(scene.edges.some((e) => e.id === "e:0>1"));
  assert.equal(scene.edges.find((e) => e.source === "n1" && e.target === "c:system").weight, 2);
});

test("expanding two clusters draws the edges between their packages", () => {
  const scene = buildScene(g, { expanded: new Set(["world", "system"]), pinned: new Set(), hubLimit: 150 });
  assert.ok(scene.edges.some((e) => e.id === "e:1>2"));
  // The hub is not drawn, so edges to it vanish instead of dangling.
  assert.ok(!scene.edges.some((e) => e.target === "n4" || e.target === "c:system"));
  const pinned = buildScene(g, { expanded: new Set(["world", "system"]), pinned: new Set([4]), hubLimit: 150 });
  assert.ok(pinned.edges.some((e) => e.id === "e:0>4"));
});

test("the chain leads to a root of the cluster's own set when there is one", () => {
  // x is drawn in @system; w (world) needs it directly, s (system) through m.
  const own = indexGraph({
    nodes: [
      node("l/x", "system", 2),
      node("w/w", "world", 0, ["world"]),
      node("l/m", "system", 1),
      node("s/s", "system", 0, ["system"]),
    ],
    edges: [[1, 0], [2, 0], [3, 2]],
    clusters: { system: 3, world: 1 },
  });
  assert.deepEqual(whyPath(own, 0), [0, 2, 3]);
  // No root in its own set: the nearest of any set.
  const other = indexGraph({
    nodes: [node("l/x", "system", 1), node("w/w", "world", 0, ["world"])],
    edges: [[1, 0]],
    clusters: { system: 1, world: 1 },
  });
  assert.deepEqual(whyPath(other, 0), [0, 1]);
});

test("a build dependency explains why a package is installed", () => {
  const node = (cp, direct) => ({ cp, cpv: `${cp}-1`, cluster: "world", direct, needed_by: 0 });
  const g = indexGraph({
    nodes: [node("w/a", ["world"]), node("t/cc", [])],
    edges: [],
    build_edges: [[0, 1]],
    clusters: { world: 2 },
  });
  assert.deepEqual(whyPath(g, 1), [1, 0]);
  assert.equal(isBuildStep(g, 0, 1), true);
  const open = { expanded: new Set(["world"]), pinned: new Set(), hubLimit: Infinity };
  assert.equal(buildScene(g, open).edges.length, 0);
  assert.equal(buildScene(g, { ...open, build: true }).edges.length, 1);
  assert.equal(buildScene(g, { ...open, path: [1, 0] }).edges.length, 1);
});

test("packages past the limit stand as one node until asked for", () => {
  const open = { expanded: new Set(["system"]), pinned: new Set(), hubLimit: Infinity, limit: 1 };
  const more = buildScene(g, open).nodes.find((n) => n.kind === "more");
  assert.equal(more.id, "more:system");
  assert.equal(more.parent, "c:system");
  assert.equal(more.count, 2);
  const all = buildScene(g, { ...open, limits: new Map([["system", 3]]) });
  assert.equal(all.nodes.some((n) => n.kind === "more"), false);
});

test("a reloaded graph keeps the same packages by name, dropping the gone", () => {
  const next = indexGraph({ nodes: [node("l/c", "system", 1), node("w/a", "world", 0)], edges: [], clusters: {} });
  assert.deepEqual(remap(g, next, [0, 1, 2]), [1, 0]);
});
