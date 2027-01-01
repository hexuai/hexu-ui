#!/bin/sh
# The C compiler and linker that cargo and Porffor use for the target in ZIG_TARGET, such as
# x86_64-linux-gnu.2.28 or x86_64-linux-musl. Without a target it is the system's compiler, HOST_CC or
# HOST_CXX. With "c++" as the first argument it takes C++. CC_FLAGS goes to every call and CC_LIBS to
# every link.
language=cc host=${HOST_CC:-cc}
if [ "$1" = c++ ]; then language=c++ host=${HOST_CXX:-c++}; shift; fi
libs=$CC_LIBS
last_opt=
has_source=
for arg; do
  shift
  case "$arg" in
    # The target and linker that cc and rustc name in their own spelling.
    --target=* | -fuse-ld=* | -B*/gcc-ld) if [ -n "$ZIG_TARGET" ]; then continue; fi ;;
    -c) libs=; has_source=1 ;;
    *.c | *.cc | *.cpp | *.cxx | *.S | *.s) has_source=1 ;;
    -O0 | -O1 | -O2 | -O3 | -Os | -Oz | -Og) last_opt=$arg ;;
  esac
  set -- "$@" "$arg"
done
if [ -n "$ZIG_TARGET" ]; then
  # Zig's C driver maps -Oz to -cc1 -Os; forward -Xclang -Oz for true LLVM -Oz codegen.
  if [ "$last_opt" = -Oz ] && [ -n "$has_source" ]; then
    set -- "$@" -Xclang -Oz
  fi
  set -- "${ZIG:-zig}" "$language" -target "$ZIG_TARGET" "$@"
else
  set -- "$host" "$@"
fi
# shellcheck disable=SC2086
exec "$@" $CC_FLAGS $libs
