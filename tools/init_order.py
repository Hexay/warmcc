"""Does a PCH change the order in which a header's globals are initialised? Stock clang only.

usage: init_order.py <compiler> <case.h>... [-- flags]
Each case is compiled with an empty main file, once by #include and once from a PCH, and the initialisation order is
read from unoptimised LLVM IR. Exit status 1 if any order differs.
"""
import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

DEFINE = re.compile(r"^define [^\n]*@([\w.$]+)\([^\n]*\{\n(.*?)^\}", re.S | re.M)


def order(ir):
    bodies = dict(DEFINE.findall(ir))
    entry = "".join(body for name, body in bodies.items() if "_GLOBAL__sub_I" in name)
    found = []
    for init in re.findall(r"call void @(__cxx_global_var_init[.\d]*)", entry):
        # Internal-linkage variables are mangled _ZL<name> or _ZN..L<name>E.
        names = re.findall(r"@(_ZL\w+|_ZN\w*?L\d+\w+E)\b", bodies[init])
        found.append(re.sub(r"^_ZN?(\d+[a-z]+)?L\d+|E$", "", names[0]) if names else "?")
    return found


def check(compiler, header, flags):
    with tempfile.TemporaryDirectory() as t:
        header = os.path.abspath(header)
        pch, main = t + "/h.pch", t + "/m.cc"
        with open(main, "w") as f:
            f.write("int warm;\n")

        def ir(*args):
            cmd = [compiler, *flags, "-w", "-S", "-emit-llvm", "-Xclang", "-disable-llvm-passes", *args, main, "-o", "-"]
            return order(subprocess.run(cmd, check=True, capture_output=True, text=True).stdout)

        try:
            subprocess.run([compiler, *flags, "-w", "-x", "c++-header", header, "-o", pch],
                           check=True, capture_output=True, text=True)
            return ir("-include", header), ir("-include-pch", pch)
        except subprocess.CalledProcessError as e:
            return e.stderr[:300], None


def main():
    argv = sys.argv[1:]
    cut = argv.index("--") if "--" in argv else len(argv)
    (compiler, *headers), flags = argv[:cut], argv[cut + 1:]
    bad = False
    with ThreadPoolExecutor(4) as ex:
        for h, (plain, pch) in zip(headers, ex.map(lambda h: check(compiler, h, flags), headers)):
            name = os.path.basename(h)
            if pch is None:
                print(f"ERROR {name}: {plain}")
            elif plain == pch:
                print(f"ok    {name}: {' '.join(plain)}")
            else:
                bad = True
                print(f"WRONG {name}:\n      include {' '.join(plain)}\n      pch     {' '.join(pch)}")
    sys.exit(bad)


if __name__ == "__main__":
    main()
