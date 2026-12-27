# warmcc

Faster C++ rebuilds with the Clang you already have.

When you edit a `.cpp` file, most of the compile time goes to parsing the same headers again. warmcc remembers them,
so only your code is compiled. In debug builds that typically makes a recompile 1.3 to 3 times faster, with the same
machine code out.

> **Early version:** reviews still find rare cases where a program built with warmcc misbehaves. Use it while you
> develop, and build releases without it.

## Use it

Download it for Linux (swap `x86_64` for `aarch64` on ARM):

```sh
mkdir -p ~/.local/bin
curl -fsSL https://github.com/Hexay/warmcc/releases/latest/download/warmcc-x86_64-unknown-linux-musl.tar.gz | tar -xz -C ~/.local/bin
```

On macOS the names end in `aarch64-apple-darwin` (Apple silicon) or `x86_64-apple-darwin` (Intel). With Rust, you can
run `cargo install --git https://github.com/Hexay/warmcc` instead.

Then, with `warmcc` on your `PATH`:

```sh
cmake -B build -DCMAKE_CXX_COMPILER=clang++ -DCMAKE_CXX_COMPILER_LAUNCHER=warmcc
```

There is nothing to change in your project. The first two compiles of a file run at normal speed while warmcc learns
its headers. Edits after that are fast. Use it instead of ccache or sccache, not together with them.

## Results

Time to recompile one file after a small edit, debug build:

| Project | Speedup | Same code as plain Clang | Fast mode |
|---|---|---|---|
| Abseil | 2.9x | 60 of 60 files | 3.8x |
| Stockfish\* | 2.3x | 10 of 10 files | |
| assimp | 2.3x | 38 of 38 files | |
| OpenCV | 2.2x | 54 of 54 files | |
| LevelDB | 2.1x | 39 of 39 files | |
| Protobuf | 2.1x | 59 of 59 files | |
| Godot | 2.0x | 55 of 55 files | |
| spdlog | 2.0x | 56 of 56 files | |
| Catch2 | 1.9x | 60 of 60 files | |
| DuckDB | 1.9x | 58 of 58 files | 3.3x |
| LLVM | 1.9x | 77 of 77 files | |
| kakoune | 1.8x | 58 of 58 files | |
| RocksDB | 1.7x | 46 of 46 files | 2.0x |
| btop | 1.6x | 5 of 5 files | |
| Taskflow | 1.6x | 32 of 32 files | |
| yaml-cpp | 1.6x | 56 of 56 files | |
| EnTT | 1.5x | 60 of 60 files | |
| FlatBuffers | 1.5x | 55 of 55 files | |
| GLM | 1.5x | 37 of 37 files | |
| oneTBB | 1.5x | 15 of 15 files | |
| fmt | 1.3x | 29 of 29 files | |
| JsonCpp\* | 1.3x | 5 of 5 files | |
| range-v3 | 1.3x | 51 of 51 files | |
| simdjson | 1.3x | 49 of 49 files | |
| Eigen (examples) | 1.2x | 24 of 24 files | |
| GoogleTest | 1.2x | 57 of 57 files | |
| toml++\* | 1.2x | 46 of 46 files | |
| nlohmann/json | 1.1x | 58 of 58 files | |
| CLI11 | none | 1 of 1 file | |

\* Optimized build. LLVM and OpenCV were built without their own precompiled headers, which turn warmcc off.

If your project already has precompiled headers, keep them: on 22 files of LLVM, its own were about as fast as warmcc
(0.56 s and 0.62 s per recompile, against 1.16 s with neither).

warmcc saves the time spent reading headers. Files that spend their time on their own templates gain little. Optimized
builds also gain less: 2.6x on Abseil, 1.5x on DuckDB.

Up to 60 files were tried per project, and 100 for LLVM. Those not counted above had headers warmcc would not reuse, so
they compiled at normal speed, or did not compile on their own. CLI11 and Eigen's own tests gain nothing because their
headers create global objects, which [Clang would initialize in the wrong order](docs/clang-init-order.md). All 359 of
Abseil's tests pass when every file is built from warm headers, in either mode.

**Tip:** a header that warmcc refuses also blocks the ones after it, so include it last. `warmcc --stats` names it.

`warmcc --stats` shows what it did for your project, and why any files were not sped up.

**Fast mode** (`export WARMCC_FAST=1`) also reuses template code from headers. It is experimental: a template used by a
header can miss an overload or definition that your `.cpp` adds later, which can change results or fail to link. See
[the details](docs/design.md#fast-mode).

## Is it safe?

warmcc is built to give up rather than guess:

- Every header is checked on every compile. If one changed, the normal compile runs.
- Each set of headers is compiled both ways and compared before it is used.
- Symbol names that Clang might write differently are checked against a normal compile.
- If anything fails or looks unusual, your original command runs.

That comparison exists for a reason: Clang's own precompiled headers can
[initialize globals in the wrong order](docs/clang-init-order.md).

## Limits

Update if you have a version before 0.1.19: those could silently get some C++20 code wrong.

It is a young project, tested with Clang 18 to 23 on Linux and Apple Clang on macOS. The unreleased Clang 24
works too. It does not speed up clean builds, the first compile after a header edit, or GCC. Each file's headers take 10
to 35 MB of disk, 10 GB in total by default.

Learning a file's headers takes 1 to 4 seconds of processor time in the background, and more for very large headers. You
wait less from the next edit on, but it takes 10 to 20 edits to save as much processor time. If you mostly edit headers
that many files include, warmcc does not help.

[How it works, settings and known gaps](docs/design.md)

## License

MIT
