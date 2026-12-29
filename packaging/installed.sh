#!/usr/bin/env bash
# Installs the packages in the container of packaging/Containerfile, and runs the tests that need them.
#
# installed.sh PACKAGES [TEST...]
#
# memory     the memory of the programs that always run
# cards      the cards of short notifications
# clipboard  the clipboard of the components
# random     random input for JAMB_MINUTES minutes with the number JAMB_SEED, which are both 1 without a value
#
# Without the name of a test, it runs the first three.
set -euo pipefail
packages=$(cd "$1" && pwd)
shift
[ $# -gt 0 ] || set -- memory cards clipboard
cd "$(dirname "$0")/.."
# dbus-daemon has the session bus, which the notifications need.
more=(dbus-daemon)
if [[ " $* " == *" random "* ]]; then
  # The test types the password of its user, so this must never run on a real computer.
  [ -e /run/.containerenv ] || [ -e /.dockerenv ] || { echo "This is not a container" >&2; exit 1; }
  echo root:jamb | chpasswd 2>/dev/null
  more+=(xterm zenity)
fi
dnf --setopt=install_weak_deps=False install -y "${more[@]}" "$packages"/jamb-*.x86_64.rpm >/tmp/dnf.log 2>&1 ||
  { cat /tmp/dnf.log; exit 1; }

# The source can be read-only.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/var/tmp/jamb-installed}
log=$(mktemp)
# One after the other, because the programs of a second test would share memory with those of the first one.
for test; do
  dbus-run-session -- cargo test --locked -p jamb-compositor --test desktop "$test::" -- --ignored --nocapture |& tee "$log"
  # Without a test of that name, cargo also reports success.
  grep -q '^test result: ok. 1 passed' "$log"
done
