# P33 — Configurazione: residui di P30

Status: open

## Cosa manca

- Nessun cambio di profilo: richiede portuale-agent (nessun `eselect` nei
  binari portuale/sestante).
- `parent` nella forma `repo:percorso` non e' risolto dal watcher (la
  directory del repo non e' nota senza `repos.conf`): modificare quei file
  non invalida `make-conf-env`.
- `${USE}`/`$USE` in make.conf e' scartato dai token, non sostituito col
  valore del profilo (che ponte non conosce separatamente: solo il valore
  effettivo da `portageq`).
- Un `-flag` assente dal valore effettivo e' marcato `inert` senza
  distinguere «il profilo non lo aveva» da «il profilo lo ha rimosso».
