#!/usr/bin/env python3
"""P51: aggiunge a i18n/en.ftl le voci di i18n/parts/*.json (italiano -> inglese)
non ancora presenti, poi svuota parts/. en.ftl resta la fonte (si modifica a mano)."""
import glob, json, os, sys
sys.path.insert(0, os.path.dirname(__file__))
from i18n_lib import ftl_entry, msg_id, ids_in
path = 'i18n/en.ftl'
text = open(path, encoding='utf-8').read()
have = ids_in(text)
new = {}
for p in sorted(glob.glob('i18n/parts/*.json')):
    for k, v in json.load(open(p, encoding='utf-8')).items():
        if msg_id(k) not in have:
            new[k] = v
    os.remove(p)
if new:
    text = text.rstrip('\n') + '\n\n' + '\n'.join(ftl_entry(k, v) for k, v in sorted(new.items()))
    open(path, 'w', encoding='utf-8').write(text)
print(len(new), 'voci aggiunte')
