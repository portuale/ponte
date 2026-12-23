# Prove di ponte che vogliono root (P47, P48, P67)

Girano in una VM usa e getta costruita sull'immagine del banco di pmtest
(`../pmtest/differential-test-bed/vm/work/golden.qcow2`, letta e mai
modificata). Nessuna di queste prove parte con `cargo test`.

1. Compilare in una copia separata, per non toccare gli alberi di lavoro:
   cloni di `portuale` e `ponte` in `/var/tmp/ponte-roottest/`, con le
   directory di `3rdparty/` collegate da quello di lavoro, poi
   `cargo build --release -p portuale -p portuale-agent -p sestante` e
   `cargo build --release` in `ponte`.
2. `tests/vm/vm.sh up && tests/vm/vm.sh stage`
3. `tests/vm/vm.sh ssh /root/stage/guest-install.sh /var/tmp/ponte-roottest/portuale`
4. `tests/vm/vm.sh ssh /root/stage/guest-p67.sh`
5. `tests/vm/vm.sh ssh /root/stage/guest-cfg.sh` (`etc-update`, anche con
   `/etc/portage` come symlink)
6. Client remoto: la chiave pubblica di root della VM
   (`/root/.ssh/ponte-prova.pub`, da creare con `ssh-keygen`) in un file,
   `tests/vm/client.sh up <file>`, poi
   `tests/vm/vm.sh ssh /root/stage/guest-client.sh 2299` (dopo il passo 4)
7. `tests/vm/vm.sh ssh /root/stage/guest-p64.sh` (ledger del client, `@world`,
   depclean e rimozione; dopo il passo 6)
8. `tests/vm/client.sh down && tests/vm/vm.sh down`

La directory di lavoro si cambia con `PONTE_VM_DIR`; alla fine va
cancellata: con `/var/tmp` oltre il 50% i test di portuale non partono.
