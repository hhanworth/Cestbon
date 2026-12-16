#!/usr/bin/env bash
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
mkdir -p "${1:-$here/../dist}"
output=$(cd -- "${1:-$here/../dist}" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
"$here/build-tarball.sh" "$work"
install -m644 "$here/PKGBUILD" "$work/PKGBUILD"
cd "$work"
export PKGDEST="$output" PKGEXT=.pkg.tar.zst
makepkg --force --clean
package=$(makepkg --packagelist)
cd "$output"
sha256sum -- "${package##*/}" > "${package##*/}.sha256"
