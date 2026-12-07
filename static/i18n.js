// P51: translations for the scripts. The Italian text is the key; its Fluent
// message id is "m" + FNV-1a 64 of the UTF-8 text (same as i18n::msg_id in
// src/i18n.rs). For other languages the server sends { id: text } for the
// current language (/static/i18n.json); a missing entry falls back to the
// Italian text.
const lang = globalThis.document?.documentElement?.lang || "it";
let dict = {};
if (lang !== "it" && typeof fetch === "function") {
  try {
    dict = await (await fetch(`/static/i18n.json?lang=${encodeURIComponent(lang)}`)).json();
  } catch {
    dict = {};
  }
}

export function msgId(it) {
  let h = 0xcbf29ce484222325n;
  for (const b of new TextEncoder().encode(it)) {
    h ^= BigInt(b);
    h = (h * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return `m${h.toString(16).padStart(16, "0")}`;
}

/** t("testo italiano {0}", a): replaces {0}, {1} … with the extra arguments. */
export function t(it, ...args) {
  const id = msgId(it);
  let s = Object.hasOwn(dict, id) ? dict[id] : it;
  args.forEach((a, i) => {
    s = s.split(`{${i}}`).join(String(a));
  });
  return s;
}
