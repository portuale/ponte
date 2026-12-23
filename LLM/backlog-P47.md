# P47 — config-update sull'agent con un prefisso (bloccata)

Status: done.

Richiesta registrata in `portuale` come #1124 (2026-12-22, commit `55029f32`, ramo `backlog/open-1222`); non implementata.

Verificato il 2026-12-07 (`portuale/crates/sestante/src/{common.rs,applets/cfgprotect.rs}`):
- la radice è `--root`, `$ROOT` o `/`; `EPREFIX` conta solo per l'allowlist
  dell'agent (dove stanno i programmi);
- `walk` usa `symlink_metadata`: un symlink a directory non è seguito, quindi
  con `/etc/portage -> /.gentoo/etc/portage` i `._cfg*` si trovano solo se
  `/etc/portage` è protetta esplicitamente (`CONFIG_PROTECT` o argomento);
- l'allowlist rifiuta una directory come argomento («not a valid atom for this
  job»).

Da chiedere a portuale (una scelta del proprietario):
1. seguire i symlink a directory dentro le directory protette (come fa
   portage con il percorso reale), oppure documentare `CONFIG_PROTECT`;
2. applicare `EPREFIX` come radice dei file di configurazione, o passare
   `ROOT` ai job dell'agent;
3. se l'agent deve ammettere una directory validata come argomento.

Oggi: `-E "CONFIG_PROTECT=/etc /etc/portage"` nell'ambiente dell'agent
(`docs/agent-tls.md`).


## Decisioni del 2026-12-22 (riferite dalla sessione portuale)

- #1124: si seguono i symlink a directory (in lavorazione); la radice resta `--root`/`$ROOT`/`/` (niente `EPREFIX`) e una directory non è ammessa come argomento.
- Con un prefisso, per la radice non cambia nulla rispetto a oggi.

## 2026-12-23

- Portuale #1124 in `main`. Prova in VM (`tests/vm/guest-cfg.sh`): `/etc/portage -> /.gentoo/etc/portage`, agent di sistema senza `CONFIG_PROTECT`; `etc-update` elenca il file in sospeso sotto `/etc/portage` e quello in `/etc`.
