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

**The real command.** Before each reuse, warmcc asks Clang's driver which command it would run (`-###`, about 8 ms).
Flags from configuration files and compiler wrappers, and the standard library that was picked, must be the same too.

**Paths.** The block is precompiled from a file that only exists in a Clang file overlay, beside the source. Quoted
includes, messages, `__FILE__` and `__BASE_FILE__` therefore come out as they would without warmcc.

**After a header edit.** Files that depend on it compile normally once. Those you worked on in the last four hours are
warmed again in the background.

**What is left alone.** Anything that is not one C++ file compiled with `-c`: linking, C, modules, coverage, existing
precompiled headers, and any flag warmcc does not know (`src/args.rs`). These commands run unmodified. So does a
compiler that is a script, because it may take flags from places warmcc cannot see.

**When something breaks.** If a warm compile fails, the original command runs. If that one succeeds, the precompiled
block was at fault and is not used again until a header changes.

**Template names.** Clang puts some template expressions into symbol names as they were written: `is<T>` or
`detail::is<T>`. If headers write the same one both ways, a precompiled header can change which is used, and another file
may then fail to link. warmcc remembers these names from each normal compile. If a warm compile makes a new one, the
normal compile runs too; if that spells it differently, the headers are not reused again until they change. The same goes
for lambdas in inline functions, which may or may not carry the function's ABI tag. The first use of a library function
that holds one, such as `std::to_string`, therefore costs a normal compile.

**Second names.** If the rest of a file includes an already loaded header by another path, such as `nnue/../types.h`,
Clang can forget its include guard and report the second name. warmcc then compiles normally. Most such files would have
been fine, but there is no cheap way to tell.

**Unused private fields.** Clang forgets which private fields were still unused when it saves a precompiled header, so
`-Wunused-private-field` (part of `-Wall`) would be lost. The background build lists those fields from Clang's syntax
tree. If a source defines the last missing functions of such a class, and it is not plain from the text that it uses the
field, a second Clang reads the source and prints the class, which shows what is used. If the field is not, the source
compiles normally. If the class befriends a template instance, Clang is also asked whether that is complete, as it does
not warn before. See `src/fields.rs`, `src/instances.rs`, `src/completes.rs` and `src/copies.rs`.

**Constants whose value is known later.** Clang notes for each constant in a function, such as `const int n = kMax;` or
`static const int n = limit();`, whether its value was known when it read it. `kMax` or the body of `limit()` may only
come further down, in another header or in the source. A precompiled header forgets the note. One object would then set
`n` when the program runs and another expect it to be set already, which can crash. So:

- The background build has Clang write every function of the headers, with and without the precompiled header, and
  refuses headers for which the code differs. See `src/codegen.rs`.
- Headers that use a `constexpr` function without a body are refused. Clang's own warnings name those. See `src/late.rs`.
- If the source defines a constant that the headers read, it is compiled normally. See `src/constants.rs`.
- Clang writes a lambda only where it is called, so headers with such a `static` constant in a lambda are refused. See
  `src/lambdas.rs`.
- No reading of the text finds every such variable, so the object decides in the end. For each variable that a warm object
  shares with others, warmcc looks at whether it is read-only, has a value or is zero, and whether it has a guard. A
  normal compile with the same headers must have shown exactly that. The background build does such a compile. If the
  source later brings in another variable, for example by its first call of a lambda with a `static` one, it is compiled
  normally once. If that shows something else, the headers are not used again until one changes. See `src/preset.rs`.
- If a shared variable in a lambda has a guard, the source is always compiled normally, as the lambda's code was never
  compared.

**Places in bitcode.** With `-flto`, Clang writes down where assembly is, and where a function is called that has the
attribute `error` or `warning`. After a precompiled header those numbers differ. So such headers are not reused, and a
source is compiled normally if a later header or a macro brings in either. See `src/places.rs`.

**New files.** warmcc records where a new file would change what an `#include` or `__has_include` finds, and looks there
before each reuse. It also compares everything on disk at the start and end of the background build. Headers that ask
about a file name warmcc cannot work out are refused, and so is everything if the search path has a header map, as Xcode
writes them.

**Many files at once.** Two background builds run at a time and up to 32 more wait for their turn. Each takes several
times as long as a normal compile, at low priority.

**Messages.** Warnings from the headers are saved and shown again. If they would be wrapped to fit the terminal, or
would read differently together with the source's own, the file is compiled normally.

**Stopping.** If warmcc is told to stop, or is killed on Linux, it stops Clang too and ends the same way. An object
written afterwards would look finished to the next `make`.

**Attributes.** A precompiled header forgets which sections can be written, so headers that put a variable in a named
`section` are refused, as are constants tagged with `type_tag_for_datatype`. A function may have a section, but a source
that names the same one is compiled normally.

**Functions reached by symbol.** Clang itself calls some functions by name, such as `__cxa_pure_virtual`, and so do
`weakref` and `asm("name")`. If a precompiled header defines one, Clang forgets to emit it. So if an object lacks a symbol
that the headers may define, and a normal compile did not lack it, the result is discarded. With `-flto`,
calls that only the linker adds, such as `memcpy` for a copy, cannot be seen. See `src/bitcode.rs`.

**`consteval`.** A template or lambda that calls a `consteval` function with its own parameter becomes `consteval` too.
Before version 24, Clang forgets that in a precompiled header. Clang's dump of the headers marks such functions, so
headers that contain one are not reused. The standard libraries contain none. See `src/immediate.rs`.

**Concepts.** Clang remembers the first answer to a question such as "can a `Point` be printed?" for the rest of a file, but
not in a precompiled header. So warmcc has Clang list the questions that the headers ask and their answers. It does so by
compiling a copy of the headers in which `concept C = E;` reads `concept C = asked<T> && (E) && yes<T>;`, and `requires`
clauses likewise. Headers with a question that cannot be asked again are not reused, and if they change an answer
themselves, fewer of them are. Headers that declare a
`constexpr` or `auto` friend that only a template can define are refused, since any function body could then change an answer. On a warm compile, a second Clang asks the same questions again after the source, without
reading function bodies if it is Clang 20 or later. If an answer has changed, the source compiles normally. It is not
asked again while only the bodies of plain functions change. In C++20 projects this can double the time
of background builds; headers that take more than a minute to check are refused. See `src/answers.rs`, `src/question.rs` and `src/instrument.rs`.

**Friends.** If a class befriends one instance of a template, as in `friend class Handle<int>`, Clang checks the other
instances only where they are used, and forgets to with a precompiled header. A source that names such a template compiles
normally. See `src/friends.rs`.

**Lists of file names.** With flags such as `-fsanitize-ignorelist`, headers are only reused if their names stay as they are.

**Discarded results.** If the precompiled headers worked but the result could not be used three times in a row, warmcc
only tries again on every eighth compile, until it works or a header changes.

**Damaged files.** Everything saved is checked before use: small files by content, large ones by size. If a file is damaged,
the headers are built again.

**Header names.** Clang stores the header `inc/./a.h` as `/project/inc/a.h`. That would show in messages, and in what
`assert` and `std::source_location` report from templates. warmcc puts the original names back. If a header is included under two names and it is not clear
which one counts, it is not reused. Since Clang 23 this is more common, as in some files of GLM.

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
| `WARMCC_WAIT` | Seconds without a compile before background builds start, default 2. After 5 minutes they start anyway |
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

- Concept questions about types that contain a lambda are not asked again, nor are `requires` clauses in the standard
  library that are not written as a concept. An answer that changes and changes back within a source is not noticed.
- Code that uses a private or protected member without permission can be accepted if a template does it and the source
  reaches that template only through another name. A `requires` expression can then also say that it may.
- With `-g`, what nothing refers to is missing from the debug info, as with any Clang PCH: unused types and functions,
  `using` declarations and namespace aliases of headers. With standard headers that can be half of all entries. A debugger
  steps and shows variables as usual, but does not know an alias. `tools/debug_info.py` compares two object files.
- ccache and sccache cannot be combined with warmcc: behind it nothing is ever warm, and in front of it sccache fails.
- Objects for Windows and WebAssembly are compiled normally, as warmcc does not read these formats.
- With `-g`, headers beside the source can be listed under another directory entry. Clang builds that record their
  command line, such as Debian's Clang 18, record warmcc's extra arguments too.
- Compiler-made names of file-local lambdas can be numbered differently.
- If a header variable of class type asks `__builtin_constant_p` about a constant that is only defined further down, the
  source can see another answer. Clang itself gives both answers in one program then.
- In unoptimized builds, a lambda or a `static` function in a header can get other code that does the same if it copies a
  constant whose value is only known further down.
- With UndefinedBehaviorSanitizer, Clang 23 stores some type names twice, and fewer of them with warmcc. The program does
  the same; `tools/same_ir.py` shows this.
- After a warning in a header, Clang 21 and later can show a note that belongs to a hidden warning, such as "unnamed type
  used in template argument was declared here". With warmcc this note is missing.
- Quoted source lines in messages have fewer colours. Some warnings about templates, such as `-Wunsafe-buffer-usage`,
  can come in another order.
- With `-Weverything` or `-Wunused-macros`, headers after the source file's first `#define` are not reused.
  A header that turns those warnings on by a pragma, or undefines a built-in macro such as `__COUNTER__`, is refused.
  `-fdebug-macro` and a few other flags turn warmcc off: see `src/args.rs`.
- A source that mentions a macro its headers mark with `#pragma clang deprecated` or `final` compiles normally. If only
  a header included later uses the macro, its warning is lost.
- A private field that becomes unused gets no warning if the class's functions are defined through another name for the
  class, or by a macro that does not get the class as an argument.
- If headers ask a concept about a type in an unnamed namespace, `-Wunused-function` can word its warning about a function
  for that type in another way.
- With UndefinedBehaviorSanitizer and headers found through a relative path, or with both `-flto` and `-g`, most results
  cannot be used, so there is little or no gain.
- In C++26, a use of `p._` is accepted although the class has two members named `_`.
- With `-g`, a template that takes a lambda from a header has the header's absolute path in its name.
- When compiling for Windows, types without a name can get other symbol names.
- If a source reaches a header by its absolute name that the first headers reached by a relative one, the dependency file
  lists only the relative one.
- If a source reads itself with `#embed __FILE__`, its second entry in the dependency file is missing.
- Headers that define ordinary functions, such as `-inl.h` files, are often refused: Clang emits those functions in
  another order from a precompiled header.
- If a build rewrites a header every time, even one only named in `__has_include`, files that depend on it never stay
  fast.

## Prior art

[Cut!](https://github.com/segfault-survivor/cut) uses the same Clang mechanism.
[zapcc](https://github.com/yrnkrn/zapcc), a Clang fork, kept headers and templates in memory.
