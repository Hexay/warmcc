# How warmcc works

1. The first compile of a file runs normally.
2. When the file is compiled again with different text, that compile also runs normally. The leading `#include` block
   is precompiled and checked in the background.
3. Later compiles load that block with `-include-pch` and `-preamble-bytes`, the mechanism clangd uses. The block's
   text, the flags, the compiler and every header must be unchanged.

**The check.** The block is compiled as a file of its own, with and without the precompiled header, and the
unoptimised LLVM IR must be identical. Headers are also refused if they use the date or time, or leave behind pragma
state that a precompiled header loses, such as an unmatched `push_macro`. If the check fails, warmcc looks for the
longest run of includes that passes.

**Paths.** The block is precompiled from a file that only exists in a Clang file overlay, beside the source. Quoted
includes, messages, `__FILE__` and `__BASE_FILE__` therefore come out as they would without warmcc.

**After a header edit.** Files that depend on it compile normally once. Those you worked on in the last four hours are
warmed again in the background.

**What is left alone.** Anything that is not one C++ file compiled with `-c`: linking, C, modules, coverage, existing
precompiled headers, and any flag warmcc does not know (`src/args.rs`). These commands run unmodified. So does a
compiler that is a script, because it may take flags from places warmcc cannot see.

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
| `WARMCC_FAST` | Experimental, see below |

## Fast mode

`WARMCC_FAST=1` adds `-fpch-instantiate-templates`, so templates that headers use are instantiated once, when the block
is precompiled. Two things change:

- Clang emits templates in another order, so output is not byte-identical.
- Those templates cannot see what the `.cpp` file adds after its includes. Normally Clang waits until the end of the
  file. If the `.cpp` adds an overload or specialization that such a template would pick up, the result can differ. If
  it defines a static member of a class template that a header function uses, linking can fail.

warmcc's check cannot catch this, because it does not see the rest of the file. Leave fast mode off if you are unsure.

## Known gaps

- With `-g`, a few declarations that nothing refers to are missing from the debug info, as with any Clang PCH.
  Functions and the types they use are all there; `tools/debug_info.py` compares two object files.
- With `-g`, headers beside the source can be listed under another directory entry. Clang builds that record their
  command line, such as Debian's Clang 18, record warmcc's extra arguments too.
- Compiler-made names of file-local lambdas can be numbered differently.
- Warnings from headers come first and are counted on a line of their own ("1 warning generated").
- Clang can repeat an "In file included from" line that it would otherwise leave out, notes can show a header's
  absolute path, and header warnings are not coloured.
- With `-fsanitize`, the dependency file can list the sanitizer's own files in another place.
- `#pragma clang deprecated` and `final` on macros in system headers do not warn, unless `-Werror` is used.
- A new file that turns a failed `__has_include` into a successful one is not noticed.
- A new header that shadows an existing one is noticed in the include search path and beside the source file, but not
  beside another header.
- A Clang configuration file is noticed when it changes or appears beside the compiler, but not when it first appears
  in a system or home directory. Compiler wrappers that are programs, not scripts, may hide flags in the same way.
- Files that start with a byte order mark always compile normally.

## Prior art

[Cut!](https://github.com/segfault-survivor/cut) uses the same Clang mechanism.
[zapcc](https://github.com/yrnkrn/zapcc), a Clang fork, kept headers and templates in memory.
