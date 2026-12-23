#!/bin/bash
# Macchina virtuale usa e getta per le prove di ponte che vogliono root.
# Usa gli aiuti del banco di pmtest (backend qemu diretto, niente libvirt) e
# parte dalla sua immagine `golden.qcow2`, che resta in sola lettura.
#
#   tests/vm/vm.sh up|stage|ssh [comando…]|down
#
# `up` avvia la VM; `stage` copia binari, unit e sorgenti in /root/stage
# (i binari li compila l'utente, vedi README.md); `down` la spegne e cancella
# l'overlay. Tutto lo stato sta in $PONTE_VM_DIR.
set -euo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
W=${PONTE_VM_DIR:-/var/tmp/ponte-roottest}
PMTEST=${PONTE_PMTEST:-$(cd "$HERE/../../../pmtest" && pwd)}
LABEL=ponte-roottest

export VM_BACKEND=qemu VM_WORK=$W/vm
mkdir -p "$VM_WORK"
ln -sfn "$PMTEST/differential-test-bed/vm/work/golden.qcow2" "$VM_WORK/golden.qcow2"
. "$PMTEST/differential-test-bed/vm/vm-common.sh"
. "$PMTEST/differential-test-bed/vm/vm-lib.sh"

guest() { vm_ssh 127.0.0.1 "$@"; }

case ${1:-} in
  up)
    vm_run_boot "$LABEL" > /dev/null
    echo "VM pronta"
    ;;
  stage)
    stage=$W/stage
    rm -rf "$stage"
    mkdir -p "$stage/bin" "$stage/units" "$stage/portuale/3rdparty"
    for b in portuale portuale-agent sestante; do
      cp "$W/portuale/target/release/$b" "$stage/bin/"
    done
    cp "$W/ponte/target/release/ponte-daemon" "$stage/bin/"
    cp "$W/portuale/packaging/systemd/"* "$W/ponte/systemd/"* "$stage/units/"
    cp -a "$W/portuale/bin" "$stage/portuale/"
    cp -a "$W/portuale/3rdparty/portage/." "$stage/portuale/3rdparty/portage"
    cp "$HERE"/guest-*.sh "$stage/"
    guest "rm -rf /root/stage"
    tar -C "$stage" -cf - . | guest "mkdir -p /root/stage && tar -C /root/stage -xf -"
    echo "stage copiato"
    ;;
  ssh)
    shift
    guest "$@"
    ;;
  down)
    vm_down "$LABEL" "$VM_WORK/$LABEL.qcow2"
    rm -f "$VM_WORK/$LABEL-seed.iso" "$VM_WORK/$LABEL-console.log"
    echo "VM spenta"
    ;;
  *)
    echo "uso: $0 up|stage|ssh [comando…]|down" >&2
    exit 2
    ;;
esac
