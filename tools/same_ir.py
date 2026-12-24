#!/usr/bin/env python3
"""Compares the LLVM IR that clang makes with and without warmcc's precompiled header, with every private constant written
out where it is used. Shows whether objects that differ only in unnamed constants still do the same.

Usage: same_ir.py <warmcc> <build dir with compile_commands.json> <end of a source path>...
"""
import collections
import functools
import glob
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
import time

PRIVATE = re.compile(r"(@[\w.$]+) = private (.*)")
NAME = re.compile(r"@[\w.$]+")
# Attribute groups and metadata are only numbered.
NUMBER = re.compile(r"#\d+|![\w.]*\d+")


def written_out(ir):
    """The lines that matter, and how often each private constant occurs."""
    lines = ir.splitlines()
    constants = {m[1]: m[2] for line in lines if (m := PRIVATE.match(line))}

    @functools.cache
    def contents(name):
        return f"<{expand(constants[name])}>"

    def expand(text):
        return NUMBER.sub("#", NAME.sub(lambda m: contents(m[0]) if m[0] in constants else m[0], text))

    kept = [expand(x) for x in lines if not PRIVATE.match(x) and not x.startswith(("!", "attributes"))]
    return kept, collections.Counter(expand(c) for c in constants.values())


def build_pch(warmcc, command, entry, folder):
    """warmcc only prepares a header for a file that was edited, so this adds an empty line for a moment."""
    env = {**os.environ, "WARMCC_DIR": folder + "/cache", "WARMCC_LOG": folder + "/log"}
    source = os.path.join(entry["directory"], entry["file"])
    original, times = open(source, "rb").read(), os.stat(source)
    compile_once = [warmcc, *command, "-c", "-o", folder + "/x.o"]
    try:
        subprocess.run(compile_once, cwd=entry["directory"], env=env, capture_output=True)
        with open(source, "ab") as f:
            f.write(b"\n")
        subprocess.run(compile_once, cwd=entry["directory"], env=env, capture_output=True)
        deadline = time.time() + 120
        while "build\t" not in open(folder + "/log").read() and time.time() < deadline:
            time.sleep(0.1)
    finally:
        with open(source, "wb") as f:
            f.write(original)
        os.utime(source, ns=(times.st_atime_ns, times.st_mtime_ns))
    found = glob.glob(folder + "/cache/pch/*/p.pch")
    return os.path.dirname(found[0]) if found else None


def warm_flags(pch):
    """What `warm_flags` in src/warm.rs passes."""
    size = len(open(pch + "/p.hpp", "rb").read().split(b"\n", 1)[1])
    flags = ["-include-pch", pch + "/p.pch", "-Xclang", f"-preamble-bytes={size},1", "-ivfsoverlay", pch + "/overlay.yaml"]
    names = [line.split("\t") for line in open(pch + "/paths").read().splitlines()]
    maps = [f"-fmacro-prefix-map={stored}={name}" for stored, name in names]
    return flags + (["-fno-file-reproducible", *maps] if maps else [])


def compare(warmcc, entry):
    command = shlex.split(entry["command"])
    at = command.index("-o")
    del command[at : at + 2]
    command.remove("-c")
    with tempfile.TemporaryDirectory(dir=os.environ.get("BENCH_TMP")) as folder:
        pch = build_pch(warmcc, command, entry, folder)
        if not pch:
            return "no precompiled header"
        ir = ["-g0", "-w", "-Xclang", "-disable-llvm-passes", "-S", "-emit-llvm", "-o", "-"]
        run = lambda extra: subprocess.run([command[0], *extra, *command[1:], *ir], cwd=entry["directory"], capture_output=True, text=True, check=True).stdout
        (plain, plain_constants), (warm, warm_constants) = written_out(run([])), written_out(run(warm_flags(pch)))
    if plain != warm:
        return "DIFFERENT"
    if set(plain_constants) != set(warm_constants):
        return "DIFFERENT CONSTANTS"
    extra = (plain_constants - warm_constants).total(), (warm_constants - plain_constants).total()
    return "same" + (f", repeated constants: {extra[0]} only in plain, {extra[1]} only in warm" if any(extra) else "")


def main():
    warmcc, build, *ends = sys.argv[1:]
    for entry in json.load(open(build + "/compile_commands.json")):
        if entry["file"].endswith(tuple(ends)):
            print(f"{os.path.basename(entry['file'])}: {compare(os.path.abspath(warmcc), entry)}", flush=True)


main()
