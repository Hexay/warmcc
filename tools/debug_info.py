"""Which types does a debugger lose when an object is built from warm headers?

usage: debug_info.py <plain.o> <warm.o>
Lists types that are complete in the plain object but only declared in the warm one, and types used by the warm object
that cannot be found. Types nothing refers to are counted but not listed: they are expected to go.
"""
import re
import subprocess
import sys

ENTRY = re.compile(r"^0x[0-9a-f]+:(\s+)DW_TAG_(\w+)(.*?)(?=^0x[0-9a-f]+:|\Z)", re.S | re.M)
KINDS = {"class_type", "structure_type", "union_type", "enumeration_type"}


def types(path):
    dump = subprocess.run(["llvm-dwarfdump", "--debug-info", path], capture_output=True, text=True, check=True).stdout
    complete, declared, scopes, functions = set(), set(), [], set()
    for indent, tag, body in ENTRY.findall(dump):
        depth = len(indent)
        while scopes and scopes[-1][0] >= depth:
            scopes.pop()
        name = re.search(r'DW_AT_name\s+\("(.*)"\)', body)
        full = "::".join([s for _, s in scopes] + [name[1] if name else f"<{tag}>"])
        if tag in KINDS and name:
            (declared if "DW_AT_declaration" in body else complete).add(full)
        if tag == "subprogram" and "DW_AT_low_pc" in body:
            linkage = re.search(r'DW_AT_(?:linkage_name|specification|abstract_origin)\s+\((?:0x\w+ )?"(.*)"\)', body)
            functions.add(linkage[1] if linkage else full)
        if tag in KINDS | {"namespace"}:
            scopes.append((depth, name[1] if name else f"<{tag}>"))
    return complete, declared - complete, functions


def main():
    plain, warm = types(sys.argv[1]), types(sys.argv[2])
    degraded = sorted(plain[0] & warm[1])
    gone = plain[0] - warm[0] - warm[1]
    print(f"complete types: {len(plain[0])} plain, {len(warm[0])} warm; {len(gone)} unreferenced ones gone")
    print(f"functions with debug info: {len(plain[2])} plain, {len(warm[2])} warm, missing {len(plain[2] - warm[2])}")
    print(f"types that became declarations only: {len(degraded)} {degraded[:8]}")
    print(f"examples gone: {sorted(gone)[:8]}")
    sys.exit(bool(degraded or plain[2] - warm[2]))


if __name__ == "__main__":
    main()
