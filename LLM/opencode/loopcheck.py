#!/usr/bin/env python3
"""Riconosce un `opencode run` entrato in loop, leggendo la sua uscita.

uso:  python3 -I LLM/opencode/loopcheck.py <uscita.txt>
esce 0 se non c'è un loop, 1 se c'è (la prima riga di stdout dice quale regola).

Le righe «di strumento» dell'uscita iniziano con `→` (lettura), `✱` (ricerca),
`$` (comando), `←` (modifica/scrittura); i colori ANSI si tolgono prima.
Regole (soglie tarate sulle uscite vere di LLM/opencode, 2026-12-08/09):
  R1  la stessa riga di lettura/ricerca/comando compare >= 12 volte nel giro;
  R2  la stessa riga di modifica compare >= 40 volte;
  R3  nelle ultime 30 righe di strumento le righe distinte sono <= 3;
  R4  la stessa riga di testo (>= 25 caratteri, non di strumento) compare >= 6
      volte di fila.
"""
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
TOOL = ("→", "✱", "$", "←", "%", "⚙")
READ_MAX, EDIT_MAX, WINDOW, WINDOW_DISTINCT, TEXT_RUN = 12, 40, 30, 3, 6


def check(text):
    lines = [ANSI.sub("", ln).rstrip() for ln in text.splitlines()]
    tools = [ln for ln in lines if ln.startswith(TOOL)]
    counts = {}
    for ln in tools:
        counts[ln] = counts.get(ln, 0) + 1
    for ln, n in counts.items():
        limit = EDIT_MAX if ln.startswith("←") else READ_MAX
        if n >= limit:
            return f"R1/R2: «{ln[:100]}» ripetuta {n} volte"
    if len(tools) >= WINDOW and len(set(tools[-WINDOW:])) <= WINDOW_DISTINCT:
        return f"R3: solo {len(set(tools[-WINDOW:]))} righe di strumento distinte nelle ultime {WINDOW}"
    run, prev = 0, None
    for ln in lines:
        s = ln.strip()
        if len(s) >= 25 and not s.startswith(TOOL) and not s.startswith(">"):
            run = run + 1 if s == prev else 1
            prev = s
            if run >= TEXT_RUN:
                return f"R4: la riga «{s[:80]}» si ripete {run} volte di fila"
        elif s:
            run, prev = 0, None
    return None


def main():
    with open(sys.argv[1], encoding="utf-8", errors="replace") as f:
        why = check(f.read())
    if why:
        print(why)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
