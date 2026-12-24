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

# A finished plain run is reused, so an interrupted comparison can be resumed.
if [ -f "$out/plain-failed.txt" ]; then
    echo "plain: $(grep 'tests passed' "$out/plain-tests.txt") (reused)"
else
    (export WARMCC_DISABLE=1; run plain)
fi

: > "$out/log"
python3 - "$out/build/compile_commands.json" "$warmcc" "$jobs" <<'EOF'
import json, os, shlex, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
commands, warmcc, jobs = sys.argv[1:]
def prepare(entry):
    argv = shlex.split(entry["command"])
    argv = argv if argv[0] == warmcc else [warmcc, *argv]  # CMake leaves the launcher out
    subprocess.run(argv, cwd=entry["directory"], env={**os.environ, "WARMCC_INTERNAL_BUILD": "1"}, check=True)
with ThreadPoolExecutor(int(jobs)) as pool:
    list(pool.map(prepare, json.load(open(commands))))
EOF
echo "prepared: $(cut -f1,3 "$out/log" | sort | uniq -c | sort -rn | head -5 | tr -s ' \t' ' ' | tr '\n' ';')"

# The first build only teaches warmcc the template names: see "Template names" in docs/design.md.
ninja -C "$out/build" -t clean > /dev/null
ninja -C "$out/build" -j "$jobs" > "$out/learn-build.txt" 2>&1 || { tail -20 "$out/learn-build.txt"; exit 1; }
ninja -C "$out/build" -t clean > /dev/null
: > "$out/log"
run warm
grep -q '^warm' "$out/log" || { echo "nothing was compiled from warm headers, so this proves nothing"; exit 1; }
echo "compiled: $(cut -f1 "$out/log" | sort | uniq -c | tr -s ' \t' ' ' | tr '\n' ';')"
if cmp -s "$out/plain-failed.txt" "$out/warm-failed.txt"; then
    echo "same result for every test ($(grep -c . "$out/warm-failed.txt" || true) failures in both)"
else
    echo "DIFFERENT RESULTS"
    diff "$out/plain-failed.txt" "$out/warm-failed.txt"
    exit 1
fi
