# P34 — Badge «Aggiornabile»: residui di P31

Status: DONE 2026-12-04 (branch main). Nessun residuo aperto (nessun P37 necessario): i punti non implementati sono scelte documentate sotto.

## Fatto

- `[use]` negli atomi di `package.accept_keywords`, `package.unmask`,
  `package.mask` e `package.env`: valutazione esatta NON possibile.
  `sestante equery uses <cp>` (namespace `uses`) da' i flag effettivi del
  pacchetto, non della versione: IUSE e `package.use` con atomi di versione
  differiscono fra versioni, quindi applicare quei flag a una versione
  qualsiasi potrebbe dare un badge sbagliato. In piu' servirebbe una chiamata
  per pacchetto coperto, cache-first e non bloccante, con badge che cambia
  a seconda che la cache sia calda: comportamento instabile. Non implementato.
- Al posto della valutazione, comportamento prudente (nessun processo nuovo,
  nessun costo con regole assenti): le righe `[use]` vengono raccolte come
  atomi «incerti» (`pkgrules::Applicable::uncertain`, stesso indice per
  `cat/pkg`/wild delle altre regole); `eix::slot_upgrades` scarta
  l'upgrade di uno slot se esiste una versione dello slot piu' nuova
  dell'installata coperta (ignorando `[use]`) da un atomo incerto, perche'
  potrebbe essere mascherata (badge falso) o accettata (versione migliore
  diversa). Prima la riga era ignorata e un `package.mask` con `[use]`
  poteva lasciare un badge falso. Su questo host: 0 righe con `[use]` nei tre
  file, quindi nessun cambiamento visibile; il costo e' un `any` su un vettore
  vuoto per slot. Test: `use_dependency_lines_are_ignored_explicitly`
  (pkgrules) e `use_dependency_rules_hide_the_upgrade_of_covered_versions`
  (eix).
- `package.env`: restano valutate solo le `ACCEPT_KEYWORDS` (incrementali:
  impilate sulle globali). `USE`, `FEATURES` e le altre variabili non influenzano la
  visibilita' di una versione (keyword/mask), quindi ignorarle e' corretto;
  `USE` servirebbe solo per `[use]`, escluso sopra. Nessun'altra modifica.
- Piano fresco con opzioni diverse da quelle di default: NON implementato.
  La chiave della cache e' l'argv di `emerge` con le opzioni (`deep`,
  `newuse`, `with_bdeps`, `usepkg`, `keep_going`, testo extra, esclusioni):
  possono esistere molte combinazioni in cache e Scopri non ha contesto
  (sessione, query) che dica quale l'utente intenda. «Il piu' recente
  generato» sarebbe arbitrario e con esclusioni o `--newuse` il significato
  di «nel piano» cambierebbe (un pacchetto escluso apparirebbe «non nel
  piano» a causa dell'esclusione). Senza semantica chiara il badge continua
  a usare solo il piano di default gia' in cache e fresco.
