# P44 — schede «Pacchetti» ed «elog» del job

Status: DONE 2026-12-07 (branch main; era: OPEN).

Fatto:
- `jobs::JobDetail` per job (nel `Record`, non in `Job`): righe per
  pacchetto dal `plan` (solo `new`/`upgrade`/`downgrade`/`reinstall`,
  cpv = `categoria/pacchetto-versione`) e poi `pkg_start`/`phase`/
  `pkg_done`; messaggi `elog` (livello minuscolo). Una riga mancante nel
  piano (evento perso) viene aggiunta da `pkg_start`. Limiti:
  `MAX_PACKAGES` 5000, `MAX_ELOG` 500 (i successivi sono contati e la
  scheda lo dice), 4000 caratteri per messaggio.
- `JobManager::detail(id)` clona solo quando una scheda lo chiede.
- Pagina Coda: schede come link (`tab=packages|elog`), contenuto
  server-side con aggiornamento htmx ogni 2 s se il job è in corso; i
  frammenti `/fragments/queue-packages` e `/fragments/queue-elog` danno 404
  per job ignoti.

Note:
- Gli eventi emessi prima che parta la sottoscrizione si possono perdere
  (P39): `plan` di solito arriva perché il calcolo dura secondi; se manca,
  le righe nascono da `pkg_start`.
- Il piano di `emerge -p @world` sull'agent vero dà 455 righe (su 1478
  voci: le già installate non si fondono e non compaiono).
- Un merge vero (con `pkg_start`, `phase`, `pkg_done`, `elog` reali) richiede
  root: i nomi dei campi sono quelli di `portage-util::event`, verificati sui
  test di formato di portuale, non su una esecuzione.
