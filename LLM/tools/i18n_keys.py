#!/usr/bin/env python3
"""P51: confronta i testi italiani usati nel codice con i cataloghi i18n/*.ftl.

  i18n_keys.py               controlla tutto (templates/, src/, static/): esce 1
                             se un testo manca in una lingua o un messaggio e' inutilizzato
  i18n_keys.py file...       chiavi usate in quei file; mancanti = non in i18n/en.ftl
                             e non in i18n/parts/*.json (consegne degli agent)
Una chiave e' il primo argomento letterale di t(...), tf(...), tn(...) (Rust,
template askama, JS). Per tn conta la forma singolare (primo argomento).
"""
import glob, json, os, re, sys
sys.path.insert(0, os.path.dirname(__file__))
from i18n_lib import msg_id, ids_in

LIT = r'"((?:[^"\\]|\\.)*)"'
PAT = re.compile(r'(?<![A-Za-z0-9_])(?:t|tf|tn)\(\s*' + LIT)
PAT_JS = re.compile(r'(?<![A-Za-z0-9_])t\(\s*(?:' + LIT + r"|'((?:[^'\\]|\\.)*)')")

def unesc(s):
    return re.sub(r'\\(.)', lambda m: {'n': '\n', 't': '\t'}.get(m.group(1), m.group(1)), s)

def keys_of(path):
    text = open(path, encoding='utf-8').read()
    pat = PAT_JS if path.endswith('.js') else PAT
    return {unesc(next(g for g in m.groups() if g is not None)) for m in pat.finditer(text)}

def parts():
    d = {}
    for p in glob.glob('i18n/parts/*.json'):
        d.update(json.load(open(p, encoding='utf-8')))
    return d

def main():
    args = sys.argv[1:]
    langs = {os.path.basename(p)[:-4]: ids_in(open(p, encoding='utf-8').read())
             for p in glob.glob('i18n/*.ftl')}
    if args:
        used = set()
        for f in args:
            used |= keys_of(f)
        pt = parts()
        missing = sorted(k for k in used if msg_id(k) not in langs.get('en', set()) and k not in pt)
        for k in missing:
            print('MISSING', json.dumps(k, ensure_ascii=False))
        print(f'{len(used)} chiavi, {len(missing)} mancanti')
        return 1 if missing else 0
    files = (glob.glob('templates/*.html') + glob.glob('src/**/*.rs', recursive=True)
             + ['static/ponte.js', 'static/depgraph.js'])
    files = [f for f in files if not f.endswith('src/i18n.rs')]
    used = set()
    for f in files:
        used |= keys_of(f)
    used.discard('testo italiano')
    want = {msg_id(k): k for k in used}
    bad = 0
    for lang, ids in sorted(langs.items()):
        for i, k in sorted(want.items(), key=lambda x: x[1]):
            if i not in ids:
                print(f'{lang}: MISSING', json.dumps(k, ensure_ascii=False)); bad += 1
        for i in sorted(ids - set(want)):
            print(f'{lang}: STALE  ', i); bad += 1
        print(f'{lang}: {len(ids)} messaggi, {len(want)} testi usati')
    return 1 if bad else 0

sys.exit(main())
