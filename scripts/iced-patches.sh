#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
folder="${root}/third-party/iced"
crates="${folder}/crates.txt"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

usage() {
  cat >&2 << 'END'
Usage: iced-patches.sh COMMAND
  build        Write the changed crates from the official releases and the patches.
  check        Compare the crates in the repository with the releases and the patches.
  open FOLDER  Write the releases into a new Git repository in FOLDER, with one commit for each patch.
  save FOLDER  Write the patches from the commits in FOLDER, then build.
END
  exit 1
}

fail() {
  echo "$1" >&2
  exit 1
}

names() {
  awk '!/^#/ { print $1 }' "${crates}"
}

# Downloads the official releases into a folder.
releases() {
  local name version digest file
  while read -r name version digest; do
    [[ "${name}" == "#" ]] && continue
    file="${work}/${name}.crate"
    curl -fsSL -o "${file}" "https://static.crates.io/crates/${name}/${name}-${version}.crate"
    if [[ "$(sha256sum "${file}" | cut -d ' ' -f 1)" != "${digest}" ]]; then
      fail "The digest of ${name} ${version} is not the digest in crates.txt."
    fi
    tar -xzf "${file}" -C "$1"
    mv "$1/${name}-${version}" "$1/${name}"
    rm -f "${file}" "$1/${name}"/{.cargo-ok,.cargo_vcs_info.json,Cargo.lock,Cargo.toml.orig}
    # Some crates have their README in the documentation of the code.
    grep -qr 'README.md' "$1/${name}/src" || rm -f "$1/${name}/README.md"
    # Only the tests, the examples and the documents use these.
    rm -rf "$1/${name}"/{docs,fonts,sample,screenshots}
  done < "${crates}"
}

# Writes the releases with the patches into the work folder.
patched() {
  local patch
  mkdir "${work}/patched"
  releases "${work}/patched"
  for patch in "${folder}"/patches/*.patch; do
    [[ -e "${patch}" ]] || continue
    (cd "${work}/patched" && GIT_CEILING_DIRECTORIES="${work}" git apply --whitespace=nowarn "${patch}")
  done
}

build() {
  local name
  patched
  for name in $(names); do
    rm -rf "${folder:?}/${name}"
    cp -R "${work}/patched/${name}" "${folder}/${name}"
  done
}

check() {
  local name
  patched
  for name in $(names); do
    if ! diff -r "${work}/patched/${name}" "${folder}/${name}"; then
      fail "${name} differs from its release with the patches. Change a patch, then run iced-patches.sh build."
    fi
    if grep -A 2 -x "name = \"${name}\"" "${root}/Cargo.lock" | grep -q '^source'; then
      fail "Cargo.lock has the official ${name}, without the patches. Move the patches to the new version."
    fi
  done
  echo "The changed crates agree with the patches."
}

open() {
  local patch
  mkdir "$1"
  releases "$1"
  git -C "$1" init --quiet --initial-branch jamb
  git -C "$1" config user.name "The Jamb Authors"
  git -C "$1" config user.email "jamb@localhost"
  git -C "$1" add --all
  git -C "$1" commit --quiet --message "Add the official releases"
  git -C "$1" tag releases
  for patch in "${folder}"/patches/*.patch; do
    [[ -e "${patch}" ]] || continue
    git -C "$1" am --quiet "${patch}"
  done
}

save() {
  rm -f "${folder}"/patches/*.patch
  git -C "$1" format-patch --quiet --zero-commit --no-signature --no-stat --no-numbered \
    --output-directory "${folder}/patches" releases
  build
}

case "${1:-} $#" in
  "build 1" | "check 1") "$1" ;;
  "open 2" | "save 2") "$1" "$(realpath -m "$2")" ;;
  *) usage ;;
esac
