"""Edits a source file for a measurement and always puts it back, also when the script is stopped with SIGTERM."""
import contextlib
import os
import signal
import sys

MARK = b"warmcc_edit_"


def restore_when_stopped():
    """`finally` blocks do not run on SIGTERM unless it raises something. Call this once in every process that edits."""
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))


@contextlib.contextmanager
def restored(path, keep_time=True):
    """Gives the original bytes and puts them back at the end. With `keep_time` a build system will not notice."""
    with open(path, "rb") as f:
        original = f.read()
    if MARK in original:
        raise RuntimeError(f"{path} still has an edit from an earlier run: restore it first")
    times = os.stat(path)
    try:
        yield original
    finally:
        with open(path, "wb") as f:
            f.write(original)
        if keep_time:
            os.utime(path, ns=(times.st_atime_ns, times.st_mtime_ns))


def write(path, content):
    with open(path, "wb") as f:
        f.write(content)
