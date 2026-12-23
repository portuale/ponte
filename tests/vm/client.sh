#!/bin/bash
# Client remoto usa e getta per P48: l'immagine `mrg-client` del banco di
# pmtest (bash e sshd, niente portuale) con sshd pubblicato su 127.0.0.1;
# dalla VM si raggiunge come 10.0.2.2.
#   tests/vm/client.sh up <chiave pubblica>|down
set -euo pipefail
NAME=ponte-roottest-client
PORT=${PONTE_CLIENT_PORT:-2299}
IMAGE=${PONTE_CLIENT_IMAGE:-localhost/test-mrg-client:latest}
case ${1:-} in
  up)
    key=$(cat "${2:?file della chiave pubblica}")
    podman run -d --rm --name "$NAME" -p "127.0.0.1:$PORT:22" -e KEY="$key" \
      --entrypoint /bin/bash "$IMAGE" -c '
      mkdir -p /var/empty /run/sshd /root/.ssh
      chown root:root /var/empty /run/sshd && chmod 755 /var/empty /run/sshd
      chmod 700 /root/.ssh && echo "$KEY" > /root/.ssh/authorized_keys
      ssh-keygen -A
      echo "PermitRootLogin prohibit-password
StrictModes no
AuthorizedKeysFile /root/.ssh/authorized_keys" > /etc/ssh/sshd_prova
      exec /usr/sbin/sshd -D -e -f /etc/ssh/sshd_prova' > /dev/null
    echo "client su 127.0.0.1:$PORT"
    ;;
  down)
    podman stop "$NAME" > /dev/null
    echo "client spento"
    ;;
  *)
    echo "uso: $0 up <chiave.pub>|down" >&2
    exit 2
    ;;
esac
