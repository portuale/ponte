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

## Errori frequenti

| Sintomo | Causa |
|---|---|
| `owned by uid …, expected uid 0` all'avvio dell'agent | `srv.key` non è di root |
| `no listening socket` | agent avviato senza socket activation né `--socket` |
| `Connection reset by peer` subito dopo la connessione | handshake rifiutato: CA o certificato client sbagliati, o manca `clientAuth` |
| errore sul nome del certificato | il SAN del server non contiene il nome in `PONTE_AGENT_ADDR` / `PONTE_AGENT_SERVER_NAME` |
