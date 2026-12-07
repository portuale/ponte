// Pure helpers of the log viewer (`static/ponte.js`): run with `node --test tests/js`.
import assert from "node:assert/strict";
import test from "node:test";

globalThis.HTMLElement = class {};
globalThis.customElements = { define() {} };
const { lineSegments, paletteColor, runLook } = await import("../../static/ponte.js");

test("a line with no style is one segment", () => {
  assert.deepEqual(lineSegments("hello", []), [{ text: "hello", style: null }]);
  assert.deepEqual(lineSegments("", []), []);
});

test("runs split the text and the gaps stay unstyled", () => {
  const green = { start: 2, len: 3, fg: { indexed: 2 } };
  assert.deepEqual(lineSegments("ab>>>cd", [green]), [
    { text: "ab", style: null },
    { text: ">>>", style: green },
    { text: "cd", style: null },
  ]);
});

test("offsets count characters, not UTF-16 units", () => {
  // The emoji is one scalar value but two UTF-16 units.
  const run = { start: 1, len: 1, fg: { indexed: 1 } };
  assert.deepEqual(
    lineSegments("a😀b", [run]).map((s) => s.text),
    ["a", "😀", "b"],
  );
});

test("a run past the end is clipped and the segments always cover the text", () => {
  const segs = lineSegments("abc", [{ start: 2, len: 50, fg: { indexed: 4 } }]);
  assert.equal(segs.map((s) => s.text).join(""), "abc");
  assert.equal(segs.at(-1).text, "c");
});

test("palette: cube, grey ramp", () => {
  assert.equal(paletteColor(16), "rgb(0,0,0)");
  assert.equal(paletteColor(231), "rgb(255,255,255)");
  assert.equal(paletteColor(196), "rgb(255,0,0)");
  assert.equal(paletteColor(232), "rgb(8,8,8)");
  assert.equal(paletteColor(255), "rgb(238,238,238)");
});

test("ansi colours become classes, others inline, attributes classes", () => {
  assert.deepEqual(runLook({ fg: { indexed: 2 }, bg: { indexed: 9 }, attrs: { bold: true } }), {
    classes: ["ansi-c2", "ansi-bg9", "ansi-bold"],
    style: {},
  });
  assert.deepEqual(runLook({ fg: { indexed: 200 } }).style, { color: paletteColor(200) });
  assert.deepEqual(runLook({ bg: { rgb: { r: 1, g: 2, b: 3 } } }).style, {
    backgroundColor: "rgb(1,2,3)",
  });
  assert.equal(runLook({}), null);
  assert.equal(runLook(null), null);
});

test("reverse swaps the colours, falling back to the page defaults", () => {
  const look = runLook({ fg: { indexed: 1 }, attrs: { reverse: true } });
  assert.deepEqual(look.classes, ["ansi-bg1"]);
  assert.equal(look.style.color, "rgb(15,17,21)");
});
