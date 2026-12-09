# Certificati per il collegamento TLS con portuale-agent

Ponte e `portuale-agent` possono parlare su un socket Unix (nessun certificato) oppure su TCP con **mTLS** (TLS 1.3, ALPN `portuale-agent/0`): l'agent presenta un certificato server e pretende un certificato client. Questo documento spiega come crearli per una prova o per una piccola installazione. Per un uso di produzione conviene una CA gestita (step-ca, easy-rsa, la CA dell'organizzazione): le regole su nomi e usi dei certificati sono le stesse.

## Che cosa serve

| File | Chi lo usa | Note |
|---|---|---|
| `ca.pem` | agent (`--client-ca`) e ponte (`PONTE_AGENT_CA`) | certificato pubblico della CA |
| `ca.key` | solo chi emette i certificati | tenerla fuori dall'host dell'agent |
| `srv.pem`, `srv.key` | agent (`--tls-cert`, `--tls-key`) | `srv.key` **di proprietà di root, modo 0600**: altrimenti l'agent rifiuta di partire (`owned by uid 1000, expected uid 0`) |
| `cli.pem`, `cli.key` | ponte (`PONTE_AGENT_CERT`, `PONTE_AGENT_KEY`) | leggibili solo dall'utente di ponte |

Regole che l'agent e il client verificano:

- il certificato del server deve avere un `subjectAltName` con il nome (o l'IP) con cui ponte si collega, e `extendedKeyUsage=serverAuth`;
- il certificato del client deve avere `extendedKeyUsage=clientAuth` ed essere firmato dalla CA data a `--client-ca`;
- ponte verifica nel certificato del server il nome di `PONTE_AGENT_ADDR`, oppure quello di `PONTE_AGENT_SERVER_NAME` se impostato.

## Generazione (openssl)

```sh
T=/etc/portuale-agent/tls      # o una directory di prova, es. /tmp/ponte-tls
mkdir -p "$T" && cd "$T"

# CA
openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem \
  -subj "/CN=portuale-ca" -days 365 \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=keyCertSign"

# server: SAN con il nome e/o l'IP usati da ponte
openssl req -newkey rsa:2048 -nodes -keyout srv.key -out srv.csr -subj "/CN=agent.example"
printf "subjectAltName=DNS:agent.example,IP:127.0.0.1\nextendedKeyUsage=serverAuth\n" > srv.ext
openssl x509 -req -in srv.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
  -out srv.pem -days 365 -extfile srv.ext

# client (ponte)
openssl req -newkey rsa:2048 -nodes -keyout cli.key -out cli.csr -subj "/CN=ponte"
printf "extendedKeyUsage=clientAuth\n" > cli.ext
openssl x509 -req -in cli.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
  -out cli.pem -days 365 -extfile cli.ext

chmod 600 *.key
chown root:root srv.key        # richiesto dall'agent
chown ponte    cli.key         # l'utente con cui gira ponte
```

## Avvio dell'agent con il listener TCP

Il listener TCP nasce solo con **socket activation**: l'agent riceve due descrittori con nome, `unix` e `tcp`, e legge le opzioni TLS solo se c'è `tcp`. Sotto systemd si usa una unit `.socket` con `FileDescriptorName=tcp` (e una per `unix`). A mano, per una prova:

```sh
T=/tmp/ponte-tls; P=/tmp/ponte-try
systemd-socket-activate -E EPREFIX=/Portuale -E "CONFIG_PROTECT=/etc /etc/portage" \
  -l $P/agent.sock -l 127.0.0.1:47631 --fdname=unix:tcp \
  /Portuale/usr/bin/portuale-agent --jobs-dir $P/jobs --job-scope none \
  --peer-group 100 --allow-root-shell \
  --tls-cert $T/srv.pem --tls-key $T/srv.key --client-ca $T/ca.pem
```

L'esempio include `CONFIG_PROTECT` per `dispatch-conf` ed `etc-update` (metti le directory del tuo sistema): l'applet scansiona `$CONFIG_PROTECT` (predefinito `/etc`), **non entra nei symlink a directory** (se `/etc/portage` è un symlink, va nominata a parte) e prende la radice da `--root`/`$ROOT`/`/`, non da `EPREFIX`. L'allowlist dell'agent rifiuta una directory come argomento del job, quindi la variabile è l'unico modo.

`systemd-socket-activate` passa al programma solo le variabili elencate con `-E`: un `export EPREFIX=…` nella shell **non arriva** all'agent, che userebbe il prefisso `/` (e rifiuterebbe `/Portuale/bin/bash -l` con «program not allowed»). Sotto systemd si usa `Environment=EPREFIX=…` nella unit del servizio.

Il percorso di un socket Unix non può superare circa 100 caratteri: tienilo corto.

## Ponte

```sh
export PONTE_AGENT_ADDR=127.0.0.1:47631
export PONTE_AGENT_CA=/tmp/ponte-tls/ca.pem
export PONTE_AGENT_CERT=/tmp/ponte-tls/cli.pem
export PONTE_AGENT_KEY=/tmp/ponte-tls/cli.key
export PONTE_AGENT_SERVER_NAME=agent.example   # solo se diverso dall'host di ADDR
```

`PONTE_AGENT_SOCKET` e `PONTE_AGENT_ADDR` sono alternative: impostarle entrambe è un errore di configurazione.

## Più agent

Una installazione può parlare con più agent, uno per gruppo di host: l'agent esegue un job alla volta, quindi il parallelo si ottiene con più agent e non con più job sullo stesso.

La serie `PONTE_AGENT_*` descritta sopra resta l'agent di nome `default`. Altri agent si elencano in `PONTE_AGENTS` (separati da virgola) e ognuno legge la propria serie `PONTE_AGENT_<NOME>_*`, con il nome in maiuscolo e `-` diventato `_`:

| Variabile | Significato |
|---|---|
| `PONTE_AGENTS` | nomi degli agent oltre a `default`, es. `gruppo-est,gruppo-ovest` |
| `PONTE_AGENT_<NOME>_SOCKET` | socket Unix dell'agent |
| `PONTE_AGENT_<NOME>_ADDR` | `host:porta` del listener TLS dell'agent |
| `PONTE_AGENT_<NOME>_CA` | CA che firma il certificato server dell'agent |
| `PONTE_AGENT_<NOME>_CERT` | certificato client che ponte presenta a quell'agent |
| `PONTE_AGENT_<NOME>_KEY` | chiave privata del certificato client |
| `PONTE_AGENT_<NOME>_SERVER_NAME` | nome da verificare nel certificato server (default: host di `ADDR`) |

I nomi ammessi sono `[a-z0-9_-]+`; `default` è riservato alla serie `PONTE_AGENT_*`. Ogni nome elencato deve avere `SOCKET` oppure `ADDR` (con `ADDR` servono anche `CA`, `CERT` e `KEY`). Gli errori di **lista** — nome riservato, non valido o duplicato, oppure nome senza endpoint — sono un errore di configurazione: ponte lo scrive su stderr e resta con il solo agent `default` (niente panic). Un errore di **trasporto** di un singolo agent — `SOCKET` e `ADDR` insieme, oppure `ADDR` senza `CA`/`CERT`/`KEY` — invece non coinvolge gli altri: quel link resta `Down` e la sidebar ne mostra il motivo (`portuale-agent non raggiungibile: …`), e i job a lui diretti falliscono invece di girare in locale. Le variabili con valore vuoto valgono come non impostate.

Ogni agent ha il proprio certificato: un certificato client per agent permette di revocare o distinguere un agent senza toccare gli altri, mentre la CA può essere la stessa per tutti o una per gruppo. I file si generano come sopra, con un `CN` diverso (es. `ponte-gruppo-est`).

Esempio: agent `default` su socket più `gruppo-est` in TLS.

```sh
export PONTE_AGENT_SOCKET=/run/portuale/agent.sock

export PONTE_AGENTS=gruppo-est
export PONTE_AGENT_GRUPPO_EST_ADDR=gruppo-est.example.lan:7443
export PONTE_AGENT_GRUPPO_EST_CA=/etc/ponte/gruppo-est/ca.pem
export PONTE_AGENT_GRUPPO_EST_CERT=/etc/ponte/gruppo-est/cli.pem
export PONTE_AGENT_GRUPPO_EST_KEY=/etc/ponte/gruppo-est/cli.key
```

Nel registro dei client (P52) il campo `agent` sceglie su quale agent gira il lavoro di quel client; senza campo vale `default`. I job diretti ad agent diversi girano in parallelo, quelli dello stesso agent in sequenza.

## Errori frequenti

| Sintomo | Causa |
|---|---|
| `owned by uid …, expected uid 0` all'avvio dell'agent | `srv.key` non è di root |
| `no listening socket` | agent avviato senza socket activation né `--socket` |
| `Connection reset by peer` subito dopo la connessione | handshake rifiutato: CA o certificato client sbagliati, o manca `clientAuth` |
| errore sul nome del certificato | il SAN del server non contiene il nome in `PONTE_AGENT_ADDR` / `PONTE_AGENT_SERVER_NAME` |
