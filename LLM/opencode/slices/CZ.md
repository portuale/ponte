# CZ — Chiusura delle voci del piano e nuove voci

Tipo: F
Piano: `LLM/plans/2026-12-09-client-remoti-2-opencode.md` (§1 regole, §3 ciclo, §3.3 anti-loop). Contesto: `LLM/opencode/context.md`.

Tocca: `docs/backlog.md`, `LLM/backlog-P53.md`, `LLM/backlog-P54.md`, `LLM/backlog-P56.md`, `LLM/backlog-P57.md`, `LLM/backlog-P59.md`, `LLM/backlog-P21.md` (nuovo), `LLM/backlog-P62.md` (nuovo), `LLM/backlog-P63.md` (nuovo), `LLM/backlog-P64.md` (nuovo), `docs/architecture.md`.
Prima leggi `docs/backlog.md` (regole in testa, formato delle voci chiuse, per esempio P52 e P58) e `LLM/tools/backlog_check.py`. Ogni voce è **una sola riga**; i dettagli vanno nei file `LLM/backlog-P<n>.md`, mai sottopunti nella riga.
1. P53, P54, P57, P59 → `**DONE <data di oggi> (commit <hash di HEAD>; era: BLOCCATA …)**`, motivazione in una riga. P54: la riga dice che «Installa su…» sta nelle pagine Pacchetto (Scopri porta a quelle) e che la prova con agent vero resta in P48. P57: solo lato server. P59: senza confronto col piano né azioni.
2. P56 → DONE con la riga: destinazione e pagina finta fatte; la fonte vera passa a P62.
3. Nuove voci (numeri sequenziali, mai riusati; l'ultimo usato oggi è P61, aggiorna il contatore in testa a **P64**):
   - **P62 — BLOCCATA (portuale #1021).** Anteprima vera di un aggiornamento su un client: cambiare solo la fonte dei dati (`mrg --pretend --remote-hostname=…`, stessa cache) e togliere il marcatore «finta»; `--pretend` non è ammesso oggi dall'agent per la classe `mrg`, quindi serve anche quella riga nell'allowlist.
   - **P63 — OPEN.** Ledger del lato client in `/clients/{nome}` (letto via ssh, quindi con cache) e le due righe a confronto in un job fallito per `--remote-require-ledger-match`.
   - **P64 — OPEN.** Installati per client: confronto con il piano e azioni «Aggiorna»/«Rimuovi» a partire dalla lista.
   Ciascuna con il suo `LLM/backlog-P<n>.md` (`Status:` e 3-6 righe).
4. P21: la riga resta BLOCCATA ma si riduce a ciò che manca: `--getbinpkg`/`-g`/`-G` sono già nella classe `Update` dell'allowlist (portuale `validate.rs`, 2026-12-09); resta `revdep-rebuild` ammesso solo con `-p`. Crea `LLM/backlog-P21.md` con questo stato.
5. P15: nel testo aggiorna «Stato dell'agent»: ora esistono `input`/`answer`/`resize` (#994), `attach` e job root-shell (#995), `subscribe_events` (#996), kill forzato (#993, che ponte non usa: decisione «mai SIGKILL»), allowlist su file (#997). Non cambiare lo stato (BLOCCATA → resta così finché non si decide una fetta per ciascuno).
6. `docs/architecture.md`: nella sezione «Client remoti» una riga per: verifica e badge, «Installa su…», ledger (lato server), installati per client e la cache `client-installed`.
7. `python3 -I LLM/tools/backlog_check.py` deve uscire 0.
