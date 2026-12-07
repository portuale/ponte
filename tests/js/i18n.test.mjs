import test from "node:test";
import assert from "node:assert/strict";
import { msgId, t } from "../../static/i18n.js";

test("msgId equals the Rust and Python ids", () => {
  assert.equal(msgId("Scopri"), "m2e85fe1a0f1999a9");
  assert.equal(msgId(""), "mcbf29ce484222325");
});

test("t falls back to the source text and fills placeholders", () => {
  assert.equal(t("{1} e {0}", "a", 2), "2 e a");
});
