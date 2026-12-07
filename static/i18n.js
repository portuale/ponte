// P51: translations for the scripts. The Italian text is the key; for `en` the
// catalogue is the same i18n/en.json the server uses (served at
// /static/i18n.json). A missing entry falls back to the Italian text.
const lang = globalThis.document?.documentElement?.lang || "it";
let dict = {};
if (lang !== "it" && typeof fetch === "function") {
  try {
    dict = await (await fetch("/static/i18n.json")).json();
  } catch {
    dict = {};
  }
}

/** t("testo italiano", a, b): replaces {0}, {1} … with the extra arguments. */
export function t(it, ...args) {
  let s = Object.hasOwn(dict, it) ? dict[it] : it;
  args.forEach((a, i) => {
    s = s.split(`{${i}}`).join(String(a));
  });
  return s;
}
