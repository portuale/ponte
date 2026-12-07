#!/usr/bin/env python3
"""P51, una tantum: i18n/en.json (italiano -> inglese) -> i18n/en.ftl."""
import json, sys
sys.path.insert(0, 'LLM/tools')
from i18n_lib import ftl_entry
en = json.load(open('i18n/en.json', encoding='utf-8'))
head = ("# English. Il testo italiano e' la chiave (commento `# it:`), l'id e' un hash di quel testo.\n"
        "# Segnaposto: $a0, $a1 ...; plurali con un blocco select su $a0 (vedi LLM/i18n-brief.md).\n\n")
open('i18n/en.ftl', 'w', encoding='utf-8').write(head + '\n'.join(ftl_entry(k, v) for k, v in sorted(en.items())))
print(len(en))
