# P56 — Aggiornare un client: pagina con anteprima finta

Status: DONE.

Decisione del proprietario 2026-12-08: niente anteprima del solo server, una pagina statica finta fino a portuale #1021.

- Il marcatore «finta» è nel template e nei test, così non si dimentica di toglierlo.
- I dati d'esempio sono plausibili e non sembrano un piano vero (nessun nome di pacchetto reale oltre agli esempi del wireframe).
- Alla chiusura di #1021: nuova voce per sostituire la fonte, non riaprire questa.

## Nota @world (S20, domanda aperta non bloccante)
- L'avvio da `/updates?dest=<client>` usa il campo «pacchetti» (vuoto di default, `@world` solo come suggerimento) e crea il lotto via `install_argv`: la forma `@world` come atomo di `mrg --getbinpkgonly` **va verificata con portuale** (oggi `install_argv` accetta solo atomi `categoria/pacchetto`; un `@set` come `@world` torna 422 in italiano, il campo vuoto torna «indica i pacchetti o `@world`»). Non si è deciso qui l'argv di aggiornamento remoto (`--update --deep --newuse @world`?): quando portuale chiarisce, si adegua il costruttore senza riaprire questa voce.

## S21 (2026-12-09)
- fatto (commit 05ddd3550460d1f8edde852b2a699ab6fd2da76d3693b33908cb6f9065649eae, S20): destinazione e pagina finta; resta la fonte vera quando portuale #1021 chiude (nuova voce).
- chiusa (commit 0c41570c7fd7c016c1e147fd94b9b90729b7320e9441e95365de9d0dd4f2dcd2): destinazione e pagina finta fatte; la fonte vera passa a P62.
