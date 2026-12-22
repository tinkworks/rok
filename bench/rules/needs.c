// What a hidden parameter for `needs` costs (docs/capabilities.md). Times, on macOS and in ns:
//
// 1. a call in a tree of calls, like fib's, in which every function passes the capabilities on and only a leaf looks
//    at one, for each way to pass them;
// 2. an operation that is chosen by a comparison, against one called through a table;
// 3. the clock and random numbers;
// 4. opening a file by its path, and beneath an open folder that the path may not leave.
//
// clang -O2 -o /tmp/needs bench/rules/needs.c && /tmp/needs
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

// Never inlined, and its second call of itself stays a call. Not `static`: clang would drop arguments that never change.
#define FAR __attribute__((noinline, disable_tail_calls))
#define KEEP(x) __asm__ volatile("" : "+r"(x))

typedef struct {
    int64_t slot[8];
} Env;
static const Env SYSTEM;
static __thread const Env *here = &SYSTEM;

// The leaf looks at one slot and finds 0, the system's own.
static inline int64_t leaf(int64_t n, int64_t slot) { return slot == 0 ? n : -1; }

FAR int64_t none(int64_t n);
FAR int64_t none(int64_t n) {
    KEEP(n);
    if (n < 2) return n;
    return none(n - 1) + none(n - 2);
}
FAR int64_t one(int64_t n, const Env *e);
FAR int64_t one(int64_t n, const Env *e) {
    KEEP(n);
    if (n < 2) return leaf(n, e->slot[2]);
    return one(n - 1, e) + one(n - 2, e);
}
// Swift's convention for `self`: x20, which a callee gives back as it was.
FAR __attribute__((swiftcall)) int64_t fixed(int64_t n, __attribute__((swift_context)) const Env *e);
FAR __attribute__((swiftcall)) int64_t fixed(int64_t n, __attribute__((swift_context)) const Env *e) {
    KEEP(n);
    if (n < 2) return leaf(n, e->slot[2]);
    return fixed(n - 1, e) + fixed(n - 2, e);
}
FAR int64_t five(int64_t n, const int64_t *a, const int64_t *b, const int64_t *c, const int64_t *d, const int64_t *e);
FAR int64_t five(int64_t n, const int64_t *a, const int64_t *b, const int64_t *c, const int64_t *d,
                        const int64_t *e) {
    KEEP(n);
    if (n < 2) return leaf(n, *a) + *b + *c + *d + *e;
    return five(n - 1, a, b, c, d, e) + five(n - 2, a, b, c, d, e);
}
FAR int64_t thread(int64_t n);
FAR int64_t thread(int64_t n) {
    KEEP(n);
    if (n < 2) return leaf(n, here->slot[2]);
    return thread(n - 1) + thread(n - 2);
}

typedef struct {
    int64_t (*get)(int64_t);
} Table;
FAR int64_t get(int64_t x);
FAR int64_t get(int64_t x) {
    KEEP(x);
    return x + 1;
}
static const Table TABLE = {get};

static double now(void) { return (double)clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }

static int compare(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}
// Lowest and median of 25 runs, for each of `count` operations.
#define TIME(name, count, body)                                                  \
    do {                                                                         \
        double t[25];                                                            \
        for (int r = 0; r < 25; r++) {                                           \
            double start = now();                                                \
            body;                                                                \
            t[r] = (now() - start) / (double)(count);                            \
        }                                                                        \
        qsort(t, 25, sizeof t[0], compare);                                      \
        printf("%-44s %9.2f %9.2f\n", name, t[0], t[12]);                        \
    } while (0)
#define REPEAT(n, body) for (int64_t i = 0; i < (n); i++) { body; }

static void must(int ok, const char *what) {
    if (!ok) {
        perror(what);
        exit(1);
    }
}

int main(void) {
    const int64_t depth = 25, calls = 242785;  // 2 * fib(26) - 1
    volatile int64_t sink = 0;
    const Env *e = &SYSTEM;
    const Table *table = &TABLE;
    int64_t slot = 0;
    const int64_t *a = &slot, *b = &slot, *c = &slot, *d = &slot, *f = &slot;
    KEEP(e);
    KEEP(table);
    KEEP(a);
    KEEP(b);
    KEEP(c);
    KEEP(d);
    KEEP(f);
    printf("%-44s %9s %9s\n", "ns each", "lowest", "median");
    TIME("a call: nothing is passed", calls, sink += none(depth));
    TIME("a call: one hidden word, as a last argument", calls, sink += one(depth, e));
    TIME("a call: one hidden word, in a kept register", calls, sink += fixed(depth, e));
    TIME("a call: five hidden words", calls, sink += five(depth, a, b, c, d, f));
    TIME("a call: nothing, the leaf asks the thread", calls, sink += thread(depth));

    // Each needs the last one's result, so that nothing overlaps.
    const int64_t many = 1000000;
    int64_t x = 0;
    TIME("an operation: called directly", many, REPEAT(many, x = get(x)));
    TIME("an operation: compare, then directly", many,
         REPEAT(many, KEEP(slot); x = slot == 0 ? get(x) : table->get(x)));
    TIME("an operation: through a table", many, REPEAT(many, KEEP(table); x = table->get(x)));

    sink += x;

    const int64_t some = 100000;
    struct timespec ts;
    unsigned char bytes[256];
    TIME("clock_gettime, CLOCK_UPTIME_RAW", some, REPEAT(some, clock_gettime(CLOCK_UPTIME_RAW, &ts)));
    TIME("clock_gettime, CLOCK_REALTIME", some, REPEAT(some, clock_gettime(CLOCK_REALTIME, &ts)));
    TIME("getentropy, 8 bytes", 10000, REPEAT(10000, must(getentropy(bytes, 8) == 0, "getentropy")));
    TIME("getentropy, 256 bytes", 10000, REPEAT(10000, must(getentropy(bytes, 256) == 0, "getentropy")));

    char top[] = "/tmp/rok-needs-XXXXXX";
    must(mkdtemp(top) != NULL, "mkdtemp");
    int root = open(top, O_RDONLY | O_DIRECTORY);
    must(root >= 0, "open the folder");
    must(mkdirat(root, "a", 0700) == 0 && mkdirat(root, "a/b", 0700) == 0, "mkdirat");
    int made = openat(root, "a/b/file", O_CREAT | O_WRONLY, 0600);
    must(made >= 0 && close(made) == 0, "make the file");
    must(symlinkat("/etc", root, "out") == 0, "symlinkat");
    char path[128];
    snprintf(path, sizeof path, "%s/a/b/file", top);
    const int64_t files = 2000;
    int fd;
#define OPEN(name, call) TIME(name, files, REPEAT(files, fd = (call); must(fd >= 0, name); close(fd)))
    OPEN("open and close: by its whole path", open(path, O_RDONLY));
    OPEN("open and close: beneath an open folder", openat(root, "a/b/file", O_RDONLY | O_RESOLVE_BENEATH));
    OPEN("open and close: beneath, no links at all", openat(root, "a/b/file", O_RDONLY | O_NOFOLLOW_ANY));
    const char *outside[] = {"../", "a/../../", "/etc/hosts", "out/hosts"};
    for (int i = 0; i < 4; i++) {
        fd = openat(root, outside[i], O_RDONLY | O_RESOLVE_BENEATH);
        printf("beneath the folder, %-10s -> %s\n", outside[i], fd < 0 ? strerror(errno) : "OPENED");
        if (fd >= 0) close(fd);
    }
    unlinkat(root, "out", 0);
    unlinkat(root, "a/b/file", 0);
    unlinkat(root, "a/b", AT_REMOVEDIR);
    unlinkat(root, "a", AT_REMOVEDIR);
    must(rmdir(top) == 0, "rmdir");
    return 0;
}
