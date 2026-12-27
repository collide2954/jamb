#!/usr/bin/env bash
# Installs the packages in the container of packaging/Containerfile, and checks how much memory the programs that always
# run use with ten windows.
#
# memory.sh PACKAGES
set -euo pipefail
packages=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
# dbus-daemon has the session bus, which the notifications need.
dnf --setopt=install_weak_deps=False install -y dbus-daemon "$packages"/jamb-*.x86_64.rpm >/tmp/dnf.log 2>&1 ||
  { cat /tmp/dnf.log; exit 1; }

# The source can be read-only.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/var/tmp/jamb-memory}
log=$(mktemp)
dbus-run-session -- cargo test --locked -p jamb-compositor --test desktop memory:: -- --ignored --nocapture |& tee "$log"
# Without a test of that name, cargo also reports success.
grep -q '^test result: ok. 1 passed' "$log"
