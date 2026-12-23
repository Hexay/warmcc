# warmcc

Faster C++ rebuilds with the Clang you already have.

When you edit a `.cpp` file, most of the compile time goes to parsing the same headers again. warmcc remembers them,
so only your code is compiled. In debug builds that makes a recompile about 2 to 3.5 times faster, with the same
machine code out.

## Use it

```sh
cargo install --git https://github.com/Hexay/warmcc
cmake -B build -DCMAKE_CXX_COMPILER=clang++ -DCMAKE_CXX_COMPILER_LAUNCHER=warmcc
```

There is nothing to change in your project. The first two compiles of a file run at normal speed while warmcc learns
its headers. Edits after that are fast.

## Results

Time to recompile one file after a small edit, debug build:

| Project | Speedup | Same code as plain Clang |
|---|---|---|
| Abseil | 3.1x to 3.6x | 12 of 12 files |
| DuckDB | 1.9x to 2.3x | 10 of 10 files |
| RocksDB | 1.7x on 12 of 14 files | 12 of 12 files |

Optimized builds gain less: 3.2x on Abseil, 1.3x on DuckDB. Measure your own project with `tools/bench.py`.

## Is it safe?

warmcc is built to give up rather than guess:

- Every header is checked on every compile. If one changed, the normal compile runs.
- Each set of headers is compiled both ways and compared before it is used.
- If anything fails or looks unusual, your original command runs.

That comparison exists for a reason: Clang's own precompiled headers can
[initialize globals in the wrong order](docs/clang-init-order.md).

## Limits

It is a young project, tested on Linux with Clang 21. It does not speed up clean builds, the first compile after a
header edit, or GCC. Each file's headers take 10 to 30 MB of disk, 10 GB in total by default.

[How it works, settings and known gaps](docs/design.md)

## License

MIT
