#!/usr/bin/env bash
# Build prebuilt runtime objects for supported targets (Linux/WSL host)
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
runtime_src="$repo_root/compiler/runtime/runtime.c"
prebuilt_dir="$repo_root/compiler/runtime/prebuilt"
mkdir -p "$prebuilt_dir"

# x86_64-unknown-linux-gnu
linux_obj="$prebuilt_dir/runtime-x86_64-unknown-linux-gnu.o"
echo "Building $linux_obj"

CC="${AEGIS_CC:-clang-22}"
if ! command -v "$CC" >/dev/null 2>&1; then
    CC="clang"
fi

"$CC" --target=x86_64-unknown-linux-gnu -c -O2 -fPIC \
    -Wall -Wno-unused-parameter -Wno-unused-function \
    -o "$linux_obj" "$runtime_src"

echo "Built prebuilt runtime objects in $prebuilt_dir"
ls -lh "$prebuilt_dir"/runtime-* 2>/dev/null || true

# Generate companion metadata for runtime provenance validation. The ABI
# version is read from runtime.c so the metadata can never drift from it.
abi_version="$(grep -o 'AEGIS_RUNTIME_ABI_VERSION [0-9][0-9]*' "$runtime_src" | head -n 1 | awk '{print $2}')"
cat > "$prebuilt_dir/runtime-x86_64-unknown-linux-gnu.o.json" <<JSON
{
    "target": "x86_64-unknown-linux-gnu",
    "abi_version": $abi_version,
    "runtime_c": "runtime.c",
    "build_mode": "clang -O2 -fPIC (prebuilt)"
}
JSON
