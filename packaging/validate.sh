#!/usr/bin/env bash
set -euo pipefail

entry="$(dirname -- "${BASH_SOURCE[0]}")/cestbon.desktop"
test -f "$entry"
grep -q '^Type=Application$' "$entry"
grep -q '^Exec=cestbon %U$' "$entry"
grep -q '^MimeType=.*audio/mpeg;.*audio/flac;.*audio/wav;' "$entry"
grep -q '^Icon=cestbon$' "$entry"
test -s "$(dirname -- "$entry")/cestbon.png"
grep -q '^Terminal=false$' "$entry"
grep -q '^Categories=.*AudioVideo;' "$entry"
if [[ ${EUID:-$(id -u)} -eq 0 ]]; then
    printf '%s\n' 'packaging validation must run as a regular user' >&2
    exit 1
fi
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$entry"
fi
printf '%s\n' '桌面入口校验通过'
