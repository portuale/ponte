#!/usr/bin/env python3
"""P51: unisce i18n/parts/*.json in i18n/en.json (ordinato) e svuota parts/."""
import glob, json, os
en = json.load(open('i18n/en.json', encoding='utf-8'))
for p in sorted(glob.glob('i18n/parts/*.json')):
    en.update(json.load(open(p, encoding='utf-8')))
    os.remove(p)
json.dump(dict(sorted(en.items())), open('i18n/en.json', 'w', encoding='utf-8'),
          ensure_ascii=False, indent=1)
open('i18n/en.json', 'a').write('\n')
print(len(en), 'voci')
