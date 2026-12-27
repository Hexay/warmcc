# Clang precompiled headers can reorder globals

C++ initializes the globals of a file in the order they are defined. When they come from a precompiled header, Clang
18 to 22 can use a different order, so one global may read another before it exists.

```cpp
struct S { int v; S(int x) : v(x) {} ~S() {} };
int make(int);
namespace n { int unrelated(); }
namespace n {
static S width(make(7));
static S area(width.v * 6);   // 42 normally, 0 from a precompiled header
}
```

It happens when a namespace is reopened, inside `extern "C"` blocks, and when globals in a namespace are followed by
globals outside it. This is stock Clang, without warmcc. Run [`clang-init-order.sh`](clang-init-order.sh) to see it,
or `tools/init_order.py` to test a header of your own.

It also happens when a variable is set at startup without calling anything, as in
`static const float scale = dpi / 96;`. Clang then gives it a place in the order only once something names it. That can
be after a variable that needs it.

The same goes for a call of a function that only reads, such as `strlen`, and for variables of templates. A template's
variable declared with `auto` can also come too early, before the source's own.

warmcc compares both ways of compiling a header block before using it, and leaves out headers that differ or have such a
variable. `warmcc --stats` names them. A source can be the first to use a variable of a template, so warmcc also looks at
each object: if one of these may be set at startup and is not known to keep its place, the file is compiled normally. See
`src/startup.rs`. Globals marked `constexpr` are not affected, because nothing runs at startup to initialize them.
