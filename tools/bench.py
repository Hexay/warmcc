"""Edits real files, rebuilds each with and without warmcc, and compares time, code, messages and depfiles.

usage: bench.py <warmcc> <build-dir with compile_commands.json> <files> <workers> [extra flags...]
Sources are edited in place and restored, so point it at a throwaway checkout.
"""
import collections
import json
import os
import random
import re
import resource
import shlex
import struct
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ProcessPoolExecutor

from edits import restore_when_stopped, restored, write


def code_sections(path):
    """Multiset of (name, contents) for every ELF section that is not debug info."""
    d = open(path, "rb").read()
    off, = struct.unpack_from("<Q", d, 0x28)
    num, stri = struct.unpack_from("<HH", d, 0x3C)
    num = num or struct.unpack_from("<Q", d, off + 32)[0]
    if stri == 0xFFFF:
        stri, = struct.unpack_from("<I", d, off + 40)
    heads = [struct.unpack_from("<IIQQQQIIQQ", d, off + 64 * i) for i in range(num)]
    names = heads[stri][4]
    out = collections.Counter()
    for h in heads:
        name = d[names + h[0]:d.index(b"\0", names + h[0])].decode()
        # Symbol indices shift when debug sections change size, so compare tables only without -g.
        if h[1] == 1 and "debug" not in name:
            out[name, d[h[4]:h[4] + h[5]]] += 1
    return out


def timed(cmd, cwd, env):
    a, t = resource.getrusage(resource.RUSAGE_CHILDREN), time.time()
    p = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)
    b = resource.getrusage(resource.RUSAGE_CHILDREN)
    return p, time.time() - t, b.ru_utime + b.ru_stime - a.ru_utime - a.ru_stime


def one(job):
    warmcc, entry, extra = job
    src, cwd = entry["file"], entry["directory"]
    argv = shlex.split(entry["command"])
    if os.path.basename(argv[0]) == "warmcc":
        argv = argv[1:]
    name = os.path.basename(src)
    with tempfile.TemporaryDirectory(dir=os.environ.get("BENCH_TMP"), ignore_cleanup_errors=True) as t, restored(src) as original:
        log = t + "/log"
        env = {**os.environ, "WARMCC_DIR": t + "/cache", "WARMCC_LOG": log}

        def command(obj):
            out = list(argv)
            for flag, value in (("-o", obj), ("-MF", obj + ".d"), ("-MT", obj)):
                if flag in out:
                    out[out.index(flag) + 1] = value
            return out + extra

        def edit(n):
            write(src, original + f"\nint warmcc_edit_{n}(int);\nint warmcc_edit_{n}(int x) {{ return x * {n}; }}\n".encode())

        for n in (1, 2):
            edit(n)
            p, *_ = timed([warmcc, *command(t + "/w.o")], cwd, env)
            if p.returncode:
                return name, "skipped: does not compile", None
        deadline = time.time() + 240
        while "build\t" not in open(log).read():
            if time.time() > deadline or "warming" not in open(log).read():
                return name, "never warmed: " + open(log).read().splitlines()[-1].split("\t")[2], None
            time.sleep(0.1)
        edit(3)
        warm, warm_wall, warm_cpu = timed([warmcc, *command(t + "/w.o")], cwd, env)
        lines = [x.split("\t") for x in open(log).read().splitlines()]
        if lines[-1][0] != "warm":
            built = next(x[2] for x in lines if x[0] == "build")
            return name, f"plain: {lines[-1][2]} ({built})", None
        plain, plain_wall, plain_cpu = timed(command(t + "/p.o"), cwd, os.environ)
        same = open(t + "/w.o", "rb").read() == open(t + "/p.o", "rb").read()
        verdict = "identical file" if same else "identical code" if code_sections(t + "/w.o") == code_sections(t + "/p.o") else "DIFFERENT CODE"
        if warm.stderr != plain.stderr:
            verdict += ", DIFFERENT MESSAGES"
        deps = [open(t + f"/{x}.o.d").read().split(":", 1)[1].split() if os.path.exists(t + f"/{x}.o.d") else None for x in "wp"]
        if deps[0] != deps[1]:
            verdict += ", DIFFERENT DEPFILE"
        pch = sum(os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(t + "/cache/pch") for f in fs)
        return name, verdict, (plain_wall, warm_wall, plain_cpu, warm_cpu, pch)


def work(job):
    try:
        return one(job)
    except SystemExit:
        # Stopped: do not start on the next file.
        os._exit(1)


def main():
    warmcc, build, count, workers, *extra = sys.argv[1:]
    entries = json.load(open(build + "/compile_commands.json"))
    entries = [e for e in entries if re.search(r"\.(cc|cpp|cxx)$", e["file"]) and "third_party" not in e["file"]]
    # One configuration per file: two workers must not edit the same one.
    entries = list({e["file"]: e for e in entries if os.path.exists(e["file"])}.values())
    random.Random(5).shuffle(entries)
    jobs = [(os.path.abspath(warmcc), e, extra) for e in entries[:int(count)]]
    verdicts, rows = collections.Counter(), []
    with ProcessPoolExecutor(int(workers), initializer=restore_when_stopped) as ex:
        for name, verdict, row in ex.map(work, jobs):
            verdicts[verdict] += 1
            if row:
                rows.append(row)
            if "DIFFERENT" in verdict or "constant" in verdict or "private field" in verdict:
                print(f"  {verdict}: {name}")
    print(f"{os.path.basename(build)} {' '.join(extra)}: {len(jobs)} files, {dict(verdicts)}")
    if rows:
        plain, warm, plain_cpu, warm_cpu, size = map(sum, zip(*rows))
        ratios = sorted(r[0] / r[1] for r in rows)
        print(f"  recompile after edit: {plain / len(rows):.2f}s -> {warm / len(rows):.2f}s mean, {plain / warm:.1f}x total"
              f" ({plain_cpu / warm_cpu:.1f}x CPU), median {ratios[len(ratios) // 2]:.1f}x,"
              f" range {ratios[0]:.1f}-{ratios[-1]:.1f}x, {size / len(rows) / 1e6:.0f} MB per file")


if __name__ == "__main__":
    main()
