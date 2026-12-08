# Wireframe delle pagine di ponte

Sorgenti dei wireframe disegnati il 2026-12-01 sul canvas di design
(claude.ai, artifact privato "Ponte — wireframe pagine"). L'architettura a
cui si riferiscono è in [`../architecture.md`](../architecture.md).

| File | Pagina |
|---|---|
| `Main.dc.html` | Scopri: ricerca eix, dettaglio rapido con anteprima `--pretend` |
| `Package.dc.html` | Dettaglio pacchetto: versioni e keyword, USE flag con comando `sestante euse` risultante |
| `Installed.dc.html` | Installati: tabella con selezione multipla (casella "seleziona tutti" nel titolo) e azioni di gruppo |
| `Updates.dc.html` | Aggiornamenti: news, riepilogo, opzioni + "Argomenti extra" (vedi architettura §2.1), piano completo |
| `Queue.dc.html` | Coda e job: job attivo/in coda/storico, avanzamento da eventi, log a finestra; tweak `stato` = in esecuzione / attende risposta / completato / fallito |
| `Config.dc.html` | Configurazione: world, USE per pacchetto, news, file da aggiornare (diff) |
| `Clients.dc.html` | Client: tabella (nome, host, utente, agent, ultima verifica) con casella per riga e azioni Modifica/Elimina |
| `Client.dc.html` | Nuovo/modifica client: Connessione, Posizionamento, Avanzate, con un esempio di errore sotto un campo |
| `Tools.dc.html` | Strumenti: applet sestante per classe (sola lettura, root, interattivi, in arrivo) |
| `Shell.dc.html` | Terminale: attach a job interattivi (`dispatch-conf`) e shell root; tweak `shellRoot` |
| `Sidebar.dc.html` | Componente condiviso: navigazione e stato agent/eix/sync |
| `QueueDock.dc.html` | Componente condiviso: barra coda in fondo alle pagine |
| `canvas.json` | Disposizione delle tavole sul canvas |

## Come leggerli

I file sono nel formato "Design Component" del canvas: HTML con un
template (`{{ … }}`, `<sc-for>`, `<sc-if>`, `<dc-import>`) e una classe JS
che fornisce i dati. **Non si aprono da soli nel browser**: richiedono il
runtime del canvas (`support.js`). Servono come riferimento per layout,
testi, stati e dati d'esempio quando si scrivono i template askama e le
isole JS.

Versioni, pacchetti e messaggi sono esempi plausibili, non dati reali; le
news usano segnaposti `[Titolo]`.
