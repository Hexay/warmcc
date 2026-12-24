# How warmcc works

1. The first compile of a file runs normally.
2. When the file is compiled again with different text, that compile also runs normally. The leading `#include` block
   is precompiled and checked in the background.
3. Later compiles load that block with `-include-pch` and `-preamble-bytes`, the mechanism clangd uses. The block's
   text, the flags, the compiler and every header must be unchanged.

**The check.** The block is compiled as a file of its own, with and without the precompiled header, and the
unoptimised LLVM IR must be identical. Headers that embed the date or time are refused. If the check fails, warmcc
looks for the longest run of includes that passes.

**After a header edit.** Files that depend on it compile normally once. Those you worked on in the last four hours are
warmed again in the background.

**What is left alone.** Anything that is not one C++ file compiled with `-c`: linking, C, modules, coverage, existing
precompiled headers. These commands run unmodified.

**When something breaks.** If a warm compile fails, the original command runs. If that one succeeds, the precompiled
block was at fault and is not used again until a header changes.

## Commands

`warmcc --stats` shows how many compiles were warm, the time saved, and why the others were not. `warmcc --clear`
deletes the cache.

## Settings

| Variable | Meaning |
|---|---|
| `WARMCC_DIR` | Cache directory (default `$XDG_CACHE_HOME/warmcc` or `~/.cache/warmcc`) |
| `WARMCC_MAX_GB` | Cache size limit, default 10 |
| `WARMCC_LOG` | Append one line per decision, with the reason, to this file |
| `WARMCC_DISABLE` | Run every command unmodified |
| `WARMCC_JOBS` | Background builds allowed at once, default 2 |
| `WARMCC_FAST` | Also reuse template code from headers (`-fpch-instantiate-templates`). Faster, but Clang emits templates in another order, so output is no longer byte-identical |

## Known gaps

- With `-g`, a few types that nothing refers to are missing from the debug info, as with any Clang PCH. Functions and
  the types they use are all there; `tools/debug_info.py` compares two object files.
- A new file that turns a failed `__has_include` into a successful one is not noticed.
- A new header that shadows an existing one is noticed in the include search path and beside the source file, but not
  beside another header.

## Prior art

[Cut!](https://github.com/segfault-survivor/cut) uses the same Clang mechanism.
[zapcc](https://github.com/yrnkrn/zapcc), a Clang fork, kept headers and templates in memory.
