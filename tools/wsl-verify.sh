#!/usr/bin/env bash
# Windows -> WSL convenience: copy this repo into the WSL filesystem (excluding
# host-specific build output) and run the Linux gate on the clean copy. Run it
# from Windows with:
#
#   wsl -e bash /mnt/d/opencode/aegis/tools/wsl-verify.sh
#
# or use tools/wsl-verify.ps1, which locates the repo for you.
#
# The copy omits compiler/target (Windows artifacts) and compiler/.cargo (the
# Windows-only +crt-static config); see DEPENDENCIES.md "Linux / WSL".
#
# Env: WSL_SRC  repo root (default: this script's parent directory)
#      WSL_WORK destination (default: $HOME/aegis-linux)
set -u
scriptDir="$(cd "$(dirname "$0")" && pwd)"
src="${WSL_SRC:-$(cd "$scriptDir/.." && pwd)}"
work="${WSL_WORK:-$HOME/aegis-linux}"

echo "wsl-verify: src=$src"
echo "wsl-verify: work=$work"

rm -rf "$work"
mkdir -p "$work"
tar -C "$src" \
    --exclude=./compiler/target \
    --exclude=./compiler/.cargo \
    --exclude=./.git \
    --exclude=./dist \
    --exclude=./public-docs/book \
    -cf - . | tar -C "$work" -xf -

exec bash "$work/tools/linux-verify.sh"
