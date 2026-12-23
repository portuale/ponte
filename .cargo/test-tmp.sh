#!/bin/sh
# Runner di cargo (P72): ogni binario di test lavora in una TMPDIR tutta sua,
# tolta alla fine anche se i test falliscono. Gli altri programmi (cargo run)
# passano senza modifiche.
case "$1" in
*/deps/*) ;;
*) exec "$@" ;;
esac

dir=$(mktemp -d "${TMPDIR:-/tmp}/ponte-test.XXXXXX") || exit 1
cleanup() {
	# Un test può lasciare directory senza permessi di lettura.
	chmod -R u+rwX "$dir" 2>/dev/null
	rm -rf -- "$dir"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM

TMPDIR=$dir "$@"
status=$?
trap - EXIT
if ! cleanup; then
	echo "test-tmp.sh: impossibile togliere $dir (file di un altro utente?)" >&2
	[ "$status" -eq 0 ] && status=1
fi
exit "$status"
