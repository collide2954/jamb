#!/usr/bin/env bash
# Build the packages from the last commit, inside the container of packaging/Containerfile.
# The same commit in the same container gives the same bytes.
#
# build.sh OUT [--release]
#
# Without --release, the packages have the time and the number of the commit in their version, so a newer build replaces an
# older one.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
out=$(mkdir -p "$1" && cd "$1" && pwd)
case ${2:-} in
  '' | --release) ;;
  *) echo "Unknown option: $2" >&2; exit 2 ;;
esac
# Paths end up in the programs, so this folder always has the same name.
top=/var/tmp/jamb-build
rm -rf "$top"
mkdir -p "$top"/{SOURCES,SPECS}
git config --global --add safe.directory "$root"

version=$(sed -n 's/^Version: *//p' "$root/packaging/jamb.spec")
SOURCE_DATE_EPOCH=$(git -C "$root" log -1 --format=%ct)
export SOURCE_DATE_EPOCH
commit=$(git -C "$root" rev-parse HEAD)
snapshot=$(date --utc --date="@$SOURCE_DATE_EPOCH" +%Y%m%d%H%M%S).git${commit:0:7}
name=jamb-$version
git -C "$root" archive --prefix="$name/" HEAD | gzip -n >"$top/SOURCES/$name.tar.gz"

# Only this step uses the network.
mkdir "$top/vendor"
tar -xzf "$top/SOURCES/$name.tar.gz" -C "$top/vendor"
(cd "$top/vendor/$name" && cargo vendor --locked --versioned-dirs vendor >/dev/null)
tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner -C "$top/vendor/$name" -c vendor |
  zstd -q -T0 >"$top/SOURCES/$name-vendor.tar.zst"
rm -r "$top/vendor"

git -C "$root" show HEAD:packaging/jamb.spec >"$top/SPECS/jamb.spec"
options=(
  --define "_topdir $top"
  --define "_buildhost localhost"
  --define "source_date_epoch_from_changelog 0"
  --define "use_source_date_epoch_as_buildtime 1"
  --define "clamp_mtime_to_source_date_epoch 1"
)
[ "${2:-}" = --release ] || options+=(--define "snapshot $snapshot")
# A new network namespace proves that the build needs no network.
unshare --net --map-root-user rpmbuild -ba "${options[@]}" "$top/SPECS/jamb.spec" 2>&1 | tee "$top/build.log"

license=$(sed -n 's/^License: *//p' "$top/SPECS/jamb.spec")
"$root/packaging/licenses.py" "$license" "$top/build.log"
cp "$top"/RPMS/x86_64/jamb-*.rpm "$top"/SRPMS/*.rpm "$out"
rpm -qa | sort >"$out/build-environment.txt"
