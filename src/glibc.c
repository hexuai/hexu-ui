/* Zig puts its compiler runtime into libghostty-vt.a, and `zig cc` into every program. That runtime has
 * a memcpy, roundf and others for any CPU, and a linker takes them before those of glibc, which suit the
 * CPU they run on. These definitions come before both and call glibc. The versions keep the program
 * running on the glibc that the Makefile names. Functions whose results may differ in the last bit,
 * such as sinf, are left out. */
#include <stddef.h>

#if defined(__x86_64__)
#define BASE "GLIBC_2.2.5"
#define MEMCPY "GLIBC_2.14"
#elif defined(__aarch64__)
#define BASE "GLIBC_2.17"
#define MEMCPY BASE
#endif

#ifdef BASE
#define FROM_GLIBC(version, result, name, params, args) \
  extern result glibc_##name params; \
  __asm__(".symver glibc_" #name ", " #name "@" version); \
  __attribute__((visibility("hidden"))) result name params { return glibc_##name args; }

FROM_GLIBC(MEMCPY, void *, memcpy, (void *to, const void *from, size_t size), (to, from, size))
FROM_GLIBC(BASE, void *, memmove, (void *to, const void *from, size_t size), (to, from, size))
FROM_GLIBC(BASE, void *, memset, (void *to, int byte, size_t size), (to, byte, size))
FROM_GLIBC(BASE, int, memcmp, (const void *a, const void *b, size_t size), (a, b, size))
FROM_GLIBC(BASE, int, bcmp, (const void *a, const void *b, size_t size), (a, b, size))
FROM_GLIBC(BASE, size_t, strlen, (const char *text), (text))

FROM_GLIBC(BASE, float, roundf, (float x), (x))
FROM_GLIBC(BASE, float, floorf, (float x), (x))
FROM_GLIBC(BASE, float, ceilf, (float x), (x))
FROM_GLIBC(BASE, float, truncf, (float x), (x))
FROM_GLIBC(BASE, float, fmodf, (float x, float y), (x, y))
FROM_GLIBC(BASE, double, round, (double x), (x))
FROM_GLIBC(BASE, double, floor, (double x), (x))
FROM_GLIBC(BASE, double, ceil, (double x), (x))
FROM_GLIBC(BASE, double, trunc, (double x), (x))
#endif
