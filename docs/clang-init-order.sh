#!/bin/sh
# A PCH changes dynamic initialisation order when a namespace is reopened. usage: repro.sh [clang++]
set -eu
cxx=${1:-clang++}
dir=$(mktemp -d)
trap 'rm -r "${dir:?}"' EXIT
cd "$dir"

cat > h.h <<'EOF'
#pragma once
struct S { int v; S(int x) : v(x) {} ~S() {} };
int make(int);
namespace n { int unrelated(); }
namespace n {
static S width(make(7));
static S area(width.v * 6);
}
EOF
cat > main.cc <<'EOF'
#include "h.h"
#include <cstdio>
int make(int x) { return x; }
int main() { std::printf("area = %d\n", n::area.v); }
EOF

"$cxx" --version | head -1
"$cxx" main.cc -o plain
printf '#include:       '; ./plain
"$cxx" -x c++-header h.h -o h.pch
"$cxx" -include-pch h.pch main.cc -o pch
printf '#include + PCH: '; ./pch
