#!/bin/sh
# Builds a CMake project normally, then again with every file compiled from warm headers, and runs its tests both times.
# usage: suite.sh <warmcc> <source dir> <scratch dir> <jobs> [cmake options...]
# Set WARMCC_FAST=1 to test fast mode. The scratch dir needs roughly 25 MB per source file.
set -eu
warmcc=$(realpath "$1") src=$(realpath "$2") jobs=$4
mkdir -p "$3"
out=$(realpath "$3")
shift 4

export WARMCC_DIR="$out/cache" WARMCC_LOG="$out/log" WARMCC_MAX_GB=1000 WARMCC_JOBS="$jobs"
cmake -S "$src" -B "$out/build" -G Ninja -DCMAKE_CXX_COMPILER=clang++ -DCMAKE_C_COMPILER=clang \
    -DCMAKE_BUILD_TYPE=Debug -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -DCMAKE_CXX_COMPILER_LAUNCHER="$warmcc" "$@" > "$out/cmake.txt" 2>&1

run() {
    ninja -C "$out/build" -j "$jobs" > "$out/$1-build.txt" 2>&1 || { tail -20 "$out/$1-build.txt"; exit 1; }
    ctest --test-dir "$out/build" -j "$jobs" --timeout 300 > "$out/$1-tests.txt" 2>&1 || true
    echo "$1: $(grep 'tests passed' "$out/$1-tests.txt")"
    grep -E '^[[:space:]]+[0-9]+ - .*\((Failed|Timeout|SEGFAULT|Subprocess aborted)' "$out/$1-tests.txt" | sort > "$out/$1-failed.txt" || true
}

WARMCC_DISABLE=1 run plain

: > "$out/log"
python3 - "$out/build/compile_commands.json" <<'EOF' | WARMCC_INTERNAL_BUILD=1 xargs -0 -P "$jobs" -I{} sh -c '{}'
import json, shlex, sys
for e in json.load(open(sys.argv[1])):
    print(f"cd {shlex.quote(e['directory'])} && {e['command']}", end="\0")
EOF
echo "prepared: $(cut -f1,3 "$out/log" | sort | uniq -c | sort -rn | head -5 | tr -s ' \t' ' ' | tr '\n' ';')"

ninja -C "$out/build" -t clean > /dev/null
: > "$out/log"
run warm
echo "compiled: $(cut -f1 "$out/log" | sort | uniq -c | tr -s ' \t' ' ' | tr '\n' ';')"
if cmp -s "$out/plain-failed.txt" "$out/warm-failed.txt"; then
    echo "same result for every test ($(grep -c . "$out/warm-failed.txt" || true) failures in both)"
else
    echo "DIFFERENT RESULTS"
    diff "$out/plain-failed.txt" "$out/warm-failed.txt"
    exit 1
fi
