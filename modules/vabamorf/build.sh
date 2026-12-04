#!/usr/bin/env bash
# Build the Vabamorf-backed Estonian language module for OfficeBuddy (macOS / Linux).
#
# Output: <repo>/officebuddy_data/modules/et/
#   libob_lang_et.dylib (macOS) or libob_lang_et.so (Linux), et.dct, module.json,
#   LICENSE-vabamorf.txt
#
# Usage: modules/vabamorf/build.sh [--out DIR] [--universal]
#   --out DIR     install directory (default: <repo>/officebuddy_data/modules/et)
#   --universal   macOS: build arm64 + x86_64 universal binary
# Env: CXX (default clang++ on macOS, g++ elsewhere), JOBS (parallel compiles).
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
OUT="$REPO/officebuddy_data/modules/et"
UNIVERSAL=0
while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="$2"; shift 2 ;;
    --universal) UNIVERSAL=1; shift ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done

VENDOR="$HERE/vendor"
if [ ! -d "$VENDOR/lib/etana" ]; then
  echo "Fetching Vabamorf sources into $VENDOR ..."
  git clone --depth 1 https://github.com/Filosoft/vabamorf "$VENDOR"
fi

OS="$(uname -s)"
if [ "$OS" = "Darwin" ]; then
  CXX="${CXX:-clang++}"
  LIB="libob_lang_et.dylib"
  ARCH_FLAGS=()
  [ "$UNIVERSAL" = 1 ] && ARCH_FLAGS=(-arch arm64 -arch x86_64)
  LINK_FLAGS=(-dynamiclib -install_name "@rpath/$LIB" -Wl,-dead_strip
              -Wl,-exported_symbols_list,"$HERE/src/exports.txt")
  JOBS="${JOBS:-$(sysctl -n hw.ncpu)}"
else
  CXX="${CXX:-g++}"
  LIB="libob_lang_et.so"
  ARCH_FLAGS=()
  LINK_FLAGS=(-shared -Wl,--gc-sections -Wl,--version-script="$HERE/src/exports.map" -pthread)
  JOBS="${JOBS:-$(nproc)}"
fi

# Flags mirror upstream apps/cmdline/project/unix/Makefile.base. UNIX selects the
# POSIX code paths in fsc (clang on macOS does not predefine `unix`).
# -fno-delete-null-pointer-checks is REQUIRED: fsc's string pool checks `this==0`.
CXXFLAGS=(-O2 -DNDEBUG -DUNIX -std=gnu++11 -fPIC -fvisibility=hidden
          -fno-delete-null-pointer-checks -fdata-sections -ffunction-sections
          -w "${ARCH_FLAGS[@]+"${ARCH_FLAGS[@]}"}")

OBJ="$HERE/build/obj"
mkdir -p "$OBJ"
SOURCES=("$HERE/src/ob_lang_et.cpp")
for d in fsc etana etyhh proof; do
  for f in "$VENDOR/lib/$d"/*.cpp; do SOURCES+=("$f"); done
done

RSP="$HERE/build/cxxflags.rsp"
printf '%s\n' "${CXXFLAGS[@]}" > "$RSP"
echo "Compiling ${#SOURCES[@]} files with $CXX (jobs=$JOBS) ..."
# Object names are basenames (they are unique across fsc/etana/etyhh/proof).
# Incremental: only recompiles sources newer than their object file.
export CXX RSP OBJ
printf '%s\0' "${SOURCES[@]}" | xargs -0 -P "$JOBS" -I{} sh -c '
  src="$1"; obj="$OBJ/$(basename "$src" .cpp).o"
  if [ ! -f "$obj" ] || [ "$src" -nt "$obj" ]; then "$CXX" @"$RSP" -c "$src" -o "$obj" || exit 255; fi
' _ {}

mkdir -p "$OUT"
"$CXX" "${ARCH_FLAGS[@]+"${ARCH_FLAGS[@]}"}" "${LINK_FLAGS[@]}" -o "$OUT/$LIB" "$OBJ"/*.o
strip -x "$OUT/$LIB" 2>/dev/null || true
if [ "$OS" = "Darwin" ]; then
  # Ad-hoc sign so the hardened runtime / Gatekeeper accept dlopen on Apple silicon.
  codesign --force --sign - "$OUT/$LIB" >/dev/null 2>&1 || true
fi

cp "$VENDOR/dct/binary/et.dct" "$OUT/et.dct"
cp "$VENDOR/LICENSE" "$OUT/LICENSE-vabamorf.txt"
REV="$(git -C "$VENDOR" rev-parse --short HEAD 2>/dev/null || echo unknown)"
cat > "$OUT/module.json" <<EOF
{
  "code": "et",
  "name": "Estonian (Vabamorf)",
  "description": "Finds Estonian words by their dictionary form (lemma) and compound parts, like “koosolekul” → “koosolek”, and checks Estonian spelling.",
  "quality": "full",
  "abi": 1,
  "library": "$LIB",
  "license": "LGPL (Vabamorf, Filosoft), source: https://github.com/Filosoft/vabamorf @ $REV"
}
EOF
echo "Built $OUT/$LIB ($(du -h "$OUT/$LIB" | cut -f1)), et.dct ($(du -h "$OUT/et.dct" | cut -f1))"
