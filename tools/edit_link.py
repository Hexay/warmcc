"""Edit-to-link time through ninja, with and without warmcc, for a build configured to launch warmcc.

usage: edit_link.py <ninja build dir> <target> <source>...
Sources are edited in place and restored, so point it at a throwaway checkout.
"""
import os
import subprocess
import sys
import tempfile
import time

from edits import restore_when_stopped, restored, write


def main():
    build, target, *sources = sys.argv[1:]
    restore_when_stopped()
    with tempfile.TemporaryDirectory(dir=os.environ.get("BENCH_TMP")) as t:
        log = t + "/log"
        env = {**os.environ, "WARMCC_DIR": t + "/cache", "WARMCC_LOG": log}

        def ninja(**extra):
            start = time.time()
            subprocess.run(["ninja", "-C", build, target], env={**env, **extra}, check=True, capture_output=True)
            return time.time() - start

        ninja()
        for src in sources:
            # Ninja must see the file change back, or it keeps the object of the last edit.
            with restored(src, keep_time=False) as original:

                def edit(n):
                    write(src, original + f"\nint warmcc_edit_{n}(int x) {{ return x * {n}; }}\n".encode())

                open(log, "w").close()
                for n in (1, 2):
                    edit(n)
                    ninja()
                while "build\t" not in open(log).read():
                    time.sleep(0.1)
                times = {"warm": [], "plain": []}
                for n in range(3, 7):
                    edit(n)
                    times["warm" if n % 2 else "plain"].append(ninja(**({} if n % 2 else {"WARMCC_DISABLE": "1"})))
                last = [x.split("\t") for x in open(log).read().splitlines() if x.startswith(("warm", "plain"))][-2]
                warm, plain = min(times["warm"]), min(times["plain"])
                print(f"{os.path.basename(src)}: {plain:.2f}s -> {warm:.2f}s, {plain / warm:.1f}x ({last[0]} {last[2]})", flush=True)


if __name__ == "__main__":
    main()
