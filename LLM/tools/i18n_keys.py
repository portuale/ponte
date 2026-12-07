#!/usr/bin/env python3
"""P51: confronta le chiavi i18n usate nel codice con i18n/en.json.

Uso: i18n_keys.py [--parts] [file...]
  senza argomenti: controlla templates/, src/, static/ e i18n/en.json
    (esce 1 se c'e' una chiave usata e mancante, o una voce di en.json mai usata)
  con file: stampa le chiavi usate in quei file e quali mancano in en.json
    e nei file i18n/parts/*.json (le consegne degli agent prima dell'unione)
Una chiave e' la stringa letterale (testo italiano) passata a t(...) / tf(...)
(Rust e template askama) o a t(...) in static/*.js.
"""
import glob, json, re, sys

LIT = r'"((?:[^"\\]|\\.)*)"'
PAT = re.compile(r'\b(?:t|tf)\(\s*' + LIT)
PAT_JS = re.compile(r'\bt\(\s*(?:' + LIT + r"|'((?:[^'\\]|\\.)*)')")

def unesc(s):
    return re.sub(r'\\(.)', lambda m: {'n': '\n', 't': '\t'}.get(m.group(1), m.group(1)), s)

def keys_of(path):
    text = open(path, encoding='utf-8').read()
    pat = PAT_JS if path.endswith('.js') else PAT
    out = set()
    for m in pat.finditer(text):
        k = next(g for g in m.groups() if g is not None)
        out.add(unesc(k))
    return out

def load(path):
    try:
        return json.load(open(path, encoding='utf-8'))
    except FileNotFoundError:
        return {}

def main():
    args = sys.argv[1:]
    parts = {}
    for p in glob.glob('i18n/parts/*.json'):
        parts.update(load(p))
    en = load('i18n/en.json')
    if args:
        used = set()
        for f in args:
            used |= keys_of(f)
        missing = sorted(k for k in used if k not in en and k not in parts)
        for k in missing:
            print('MISSING', json.dumps(k, ensure_ascii=False))
        print(f'{len(used)} chiavi, {len(missing)} mancanti')
        return 1 if missing else 0
    files = (glob.glob('templates/*.html') + glob.glob('src/**/*.rs', recursive=True)
             + [f for f in glob.glob('static/*.js') if 'min' not in f and 'xterm' not in f and 'htmx' not in f])
    files = [f for f in files if not f.endswith('src/i18n.rs')]
    used = set()
    for f in files:
        used |= keys_of(f)
    missing = sorted(used - set(en))
    stale = sorted(set(en) - used)
    for k in missing:
        print('MISSING', json.dumps(k, ensure_ascii=False))
    for k in stale:
        print('STALE  ', json.dumps(k, ensure_ascii=False))
    print(f'{len(used)} usate, {len(en)} in en.json, {len(missing)} mancanti, {len(stale)} inutilizzate')
    return 1 if missing or stale else 0

sys.exit(main())
