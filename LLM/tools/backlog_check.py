#!/usr/bin/env python3
"""Controllo di docs/backlog.md e dei file LLM/backlog-P<n>.md (voce P16).

Uso: backlog_check.py [--backlog F] [--llm-dir D] [--self-test]
Esce 0 se tutto è in regola, 1 con una riga per violazione `file:riga: messaggio`.

Regole (le stesse scritte in testa a docs/backlog.md):
  - ogni voce sta su una riga: `N. **P<n> — <STATO> …` (sezione Aperte) o
    `- **P<n> — <STATO> …` (sezione Chiuse); niente sottopunti indentati;
  - i numeri P non si ripetono e "ultimo usato: **P<n>**" è il massimo;
  - stati ammessi: OPEN, DONE, WITHDRAWN, WONTFIX, CANTFIX, BLOCCATA;
  - una voce chiusa porta la data `AAAA-MM-GG` e, tranne P0, la motivazione
    `era: …` dentro le parentesi; una BLOCCATA dice da cosa, tra parentesi;
  - ogni LLM/backlog-P<n>.md ha la voce P<n> e una riga `Status:` che
    concorda con lo stato della voce (done ⇔ voce chiusa).
"""

import argparse
import glob
import os
import re
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))

STATES = {"OPEN", "DONE", "WITHDRAWN", "WONTFIX", "CANTFIX", "BLOCCATA"}
CLOSED = {"DONE", "WITHDRAWN", "WONTFIX", "CANTFIX"}
ENTRY = re.compile(r"^(?:\d+\.|-) \*\*P(\d+) — ([A-Z]+)\b(.*)$")
LOOSE = re.compile(r"^\s*(?:\d+\.|-)\s+\*\*P\d+")
SUBITEM = re.compile(r"^\s+(?:[-*]|\d+\.)\s")
LAST = re.compile(r"ultimo usato: \*\*P(\d+)\*\*")
DATE = re.compile(r"\b\d{4}-\d{2}-\d{2}\b")
STATUS = re.compile(r"^Status:\s*\**\s*(done|open|in progress|proposed|bloccata)", re.I)


def check_backlog(path):
    """Return (entries {n: (state, line)}, violations)."""
    out, entries, last = [], {}, None
    with open(path, encoding="utf-8") as f:
        lines = f.read().splitlines()
    in_entry = False
    for i, line in enumerate(lines, 1):
        loc = f"{path}:{i}"
        m = LAST.search(line)
        if m and last is None:
            last = (int(m.group(1)), loc)
        m = ENTRY.match(line)
        if m:
            n, state, rest = int(m.group(1)), m.group(2), m.group(3)
            in_entry = True
            if n in entries:
                out.append(f"{loc}: P{n} definito due volte (prima a riga {entries[n][1]})")
            entries[n] = (state, i)
            if state not in STATES:
                out.append(f"{loc}: P{n} stato {state!r} non ammesso")
            elif state in CLOSED:
                if not DATE.match(rest.strip()):
                    out.append(f"{loc}: P{n} {state} senza data AAAA-MM-GG subito dopo lo stato")
                if n != 0 and "era:" not in rest.split("**", 1)[0]:
                    out.append(f"{loc}: P{n} {state} senza motivazione `era: …` tra le parentesi")
            elif state == "BLOCCATA" and not rest.lstrip().startswith("("):
                out.append(f"{loc}: P{n} BLOCCATA senza dire da cosa, tra parentesi")
            continue
        if LOOSE.match(line):
            out.append(f"{loc}: voce malformata (atteso `N. **P<n> — <STATO> …`)")
            in_entry = True
            continue
        if line.startswith("#") or not line.strip():
            in_entry = in_entry and not line.startswith("#")
            continue
        if in_entry and SUBITEM.match(line):
            out.append(f"{loc}: sottopunto sotto una voce: i dettagli vanno in LLM/backlog-P<n>.md")
    if entries:
        top = max(entries)
        if last is None:
            out.append(f"{path}: manca «ultimo usato: **P<n>**»")
        elif last[0] != top:
            out.append(f"{last[1]}: ultimo usato P{last[0]}, ma la voce più alta è P{top}")
    return entries, out


def check_notes(llm_dir, entries):
    out = []
    for path in sorted(glob.glob(os.path.join(llm_dir, "backlog-P*.md"))):
        m = re.search(r"backlog-P(\d+)\.md$", path)
        if not m:
            continue
        n = int(m.group(1))
        if n not in entries:
            out.append(f"{path}:1: nessuna voce P{n} in backlog")
            continue
        status = None
        with open(path, encoding="utf-8") as f:
            for i, line in enumerate(f, 1):
                s = STATUS.match(line)
                if s:
                    status = (s.group(1).lower(), i)
                    break
        if status is None:
            out.append(f"{path}:1: manca la riga `Status:` (done | open | in progress | bloccata)")
            continue
        closed = entries[n][0] in CLOSED
        if (status[0] == "done") != closed:
            out.append(
                f"{path}:{status[1]}: Status {status[0]!r} ma la voce P{n} è {entries[n][0]}"
            )
    return out


def self_test():
    good = (
        "Regole (ultimo usato: **P3**).\n\n## Aperte\n\n"
        "1. **P1 — OPEN. Uno.**\n"
        "2. **P2 — DONE 2026-12-02 (commit x; era: OPEN). Due.**\n"
        "3. **P3 — BLOCCATA (repo `portuale`). Tre.**\n\n## Chiuse\n\n"
        "- **P0 — DONE 2026-12-02. Esempio.**\n"
    )
    bad = (
        "Regole (ultimo usato: **P2**).\n\n## Aperte\n\n"
        "1. **P1 — OPEN. Uno.**\n    - sottopunto\n"
        "2. **P1 — FATTO. Doppio.**\n"
        "3. **P3 — DONE (senza data). Tre.**\n"
        "4. **P4 — BLOCCATA. Da cosa?**\n"
        "5. **P5 - OPEN. trattino sbagliato**\n"
    )
    with tempfile.TemporaryDirectory() as d:
        p = os.path.join(d, "b.md")
        with open(p, "w") as f:
            f.write(good)
        entries, v = check_backlog(p)
        assert v == [], v
        with open(os.path.join(d, "backlog-P2.md"), "w") as f:
            f.write("# P2\n\nStatus: done\n")
        with open(os.path.join(d, "backlog-P1.md"), "w") as f:
            f.write("# P1\n\nStatus: done\n")
        with open(os.path.join(d, "backlog-P9.md"), "w") as f:
            f.write("# P9\n")
        notes = check_notes(d, entries)
        assert len(notes) == 2 and "P1" in notes[0] and "P9" in notes[1], notes
        with open(p, "w") as f:
            f.write(bad)
        _, v = check_backlog(p)
        want = ["sottopunto", "due volte", "non ammesso", "senza data", "motivazione",
                "BLOCCATA", "malformata", "ultimo usato P2"]
        for w in want:
            assert any(w in x for x in v), (w, v)
    print("self-test ok")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--backlog", default=os.path.join(ROOT, "docs", "backlog.md"))
    ap.add_argument("--llm-dir", default=os.path.join(ROOT, "LLM"))
    ap.add_argument("--self-test", action="store_true")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    entries, out = check_backlog(a.backlog)
    out += check_notes(a.llm_dir, entries)
    for line in out:
        print(line)
    return 1 if out else 0


if __name__ == "__main__":
    sys.exit(main())
