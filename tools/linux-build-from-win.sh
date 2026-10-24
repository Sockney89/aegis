#!/usr/bin/env bash
# Build the Linux release archive from WSL, driven by tools/release.ps1.
#
# Syncs a clean copy of the (Windows) repo into $HOME/aegis-linux, builds the
# release binaries, packages the tarball, and copies it back into the original
# repo's dist/assets through the /mnt mount. Checksums and the smoke test are
# deferred to the orchestrator (which owns the combined checksums file).
#
#   wsl -e bash /mnt/<drive>/<path>/tools/linux-build-from-win.sh [version]
set -eu

scriptDir="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$scriptDir/.." && pwd)"
version="${1:-0.1.0}"
work="$HOME/aegis-linux"

export PATH="$HOME/.cargo/bin:$PATH"
export LLVM_SYS_221_PREFIX=/usr/lib/llvm-22
export AEGIS_CC=/usr/lib/llvm-22/bin/clang

echo "linux-build: src=$repo work=$work"
rm -rf "$work"; mkdir -p "$work"
tar -C "$repo" \
    --exclude=./compiler/target \
    --exclude=./compiler/.cargo \
    --exclude=./.git \
    --exclude=./dist \
    --exclude=./public-docs/book \
    --exclude=./docs/book \
    -cf - . | tar -C "$work" -xf -

cd "$work"
echo "linux-build: cargo build --release"
( cd "$work/compiler" && cargo build --release )
AEGIS_SKIP_CHECKSUMS=1 AEGIS_SKIP_SMOKE=1 bash tools/package-linux.sh "$version"

mkdir -p "$repo/dist/assets"
cp "$work/dist/assets/aegis-x86_64-unknown-linux-gnu.tar.gz" "$repo/dist/assets/"
echo "linux-build: copied aegis-x86_64-unknown-linux-gnu.tar.gz to $repo/dist/assets"
