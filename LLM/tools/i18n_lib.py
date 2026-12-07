"""P51: funzioni comuni degli strumenti i18n (id Fluent, lettura/scrittura .ftl)."""
import re

def msg_id(it):
    """Id Fluent di un testo italiano: 'm' + FNV-1a 64 bit in esadecimale
    (uguale a i18n::msg_id in src/i18n.rs e a msgId in static/i18n.js)."""
    h = 0xcbf29ce484222325
    for b in it.encode('utf-8'):
        h ^= b
        h = (h * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return 'm%016x' % h

PH = re.compile(r'\{(\d)\}')

def _lit(s):
    out = []
    for ch in s:
        if ch == '"': out.append('\\"')
        elif ch == '\\': out.append('\\\\')
        elif ch == '\n': out.append('\\u000A')
        else: out.append(ch)
    return '{ "' + ''.join(out) + '" }'

def ftl_value(text):
    """Testo con segnaposto {0},{1} -> valore Fluent con $a0, $a1."""
    simple = (not re.search(r'[{}\n]', text.replace('{0}', '').replace('{1}', '').replace('{2}', '').replace('{3}', ''))
              and text == text.strip() and text[:1] not in '[*.' and text != '')
    parts = PH.split(text)  # testo, n, testo, n ...
    if simple:
        return ''.join(f'{{ $a{p} }}' if i % 2 else p for i, p in enumerate(parts))
    return ''.join((f'{{ $a{p} }}' if i % 2 else (_lit(p) if p else '')) for i, p in enumerate(parts))

def ftl_entry(it, text):
    c = it.replace('\n', '\\n')
    return f'# it: {c}\n{msg_id(it)} = {ftl_value(text)}\n'

def ids_in(ftl):
    return set(re.findall(r'^(m[0-9a-f]{16}) =', ftl, re.M))
