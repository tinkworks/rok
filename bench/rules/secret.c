// What docs/secrets.md costs on Apple silicon, before rok can do any of it: the processor's data-independent timing mode
// (DIT), wiping, a log line that is off, and the code of a hidden value. macOS 15.2 or later:
// clang -O2 -march=armv8.5-a -o /tmp/secret bench/rules/secret.c && /tmp/secret
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <timingsafe.h>

#define KEEP(x) __asm__ volatile("" : "+r"(x) : : "memory")
#define RUNS 25
#define TIME(name, n, body)                                                                        \
    do {                                                                                           \
        double t[RUNS];                                                                            \
        for (int r = 0; r < RUNS; r++) {                                                           \
            double start = now();                                                                  \
            for (long i = 0; i < (long)(n); i++) {                                                 \
                body;                                                                              \
            }                                                                                      \
            t[r] = (now() - start) / (n);                                                          \
        }                                                                                          \
        qsort(t, RUNS, sizeof *t, compare);                                                        \
        printf("%-52s %8.3f  (%.3f to %.3f)\n", name, t[RUNS / 2], t[0], t[RUNS - 1]);             \
    } while (0)

static double now(void) { return (double)clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }

static int compare(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static inline void on(void) { __asm__ volatile("msr dit, #1\nsb" : : : "memory"); }
static inline void off(void) { __asm__ volatile("msr dit, #0" : : : "memory"); }
static inline uint64_t is_on(void) {
    uint64_t x;
    __asm__ volatile("mrs %0, dit" : "=r"(x) : : "memory");
    return x;
}

struct node {
    struct node *next;
    uint64_t pad[15];
};

static uint64_t numbers[4096];
static _Atomic uint8_t level = 1;

static __attribute__((noinline, cold)) void line(uint64_t x) { numbers[x & 4095]++; }

#define ROT(x, k) (((x) << (k)) | ((x) >> (64 - (k))))
#define ROUND                                                                                      \
    v0 += v1, v1 = ROT(v1, 13) ^ v0, v0 = ROT(v0, 32), v2 += v3, v3 = ROT(v3, 16) ^ v2;            \
    v0 += v3, v3 = ROT(v3, 21) ^ v0, v2 += v1, v1 = ROT(v1, 17) ^ v2, v2 = ROT(v2, 32);

// SipHash-2-4 of one 8-byte number.
static uint64_t code(uint64_t k0, uint64_t k1, uint64_t m) {
    uint64_t v0 = k0 ^ 0x736f6d6570736575, v1 = k1 ^ 0x646f72616e646f6d;
    uint64_t v2 = k0 ^ 0x6c7967656e657261, v3 = k1 ^ 0x7465646279746573;
    uint64_t end = 8ull << 56;
    v3 ^= m;
    ROUND ROUND v0 ^= m;
    v3 ^= end;
    ROUND ROUND v0 ^= end;
    v2 ^= 0xff;
    ROUND ROUND ROUND ROUND return v0 ^ v1 ^ v2 ^ v3;
}

int main(void) {
    uint64_t x = 1;
    for (int i = 0; i < 4096; i++) numbers[i] = (uint64_t)i * 0x9e3779b97f4a7c15;
    // 32 MiB of nodes in a random circle, and a list of pointers to them in another order than memory has.
    uint32_t count = 1 << 18, *order = malloc(count * sizeof *order);
    struct node *nodes = aligned_alloc(128, count * sizeof *nodes), **list = malloc(count * sizeof *list);
    for (uint32_t i = 0; i < count; i++) order[i] = i;
    for (uint32_t i = count - 1; i > 0; i--) {
        uint32_t j = arc4random_uniform(i + 1), t = order[i];
        order[i] = order[j], order[j] = t;
    }
    for (uint32_t i = 0; i < count; i++) {
        nodes[order[i]] = (struct node){.next = &nodes[order[(i + 1) % count]]};
        list[i] = &nodes[order[i]];
    }

    puts("ns each, the median of 25 (least to most)");
    TIME("an empty turn of the loop", 1000000, KEEP(x));
    TIME("read DIT", 1000000, x += is_on());
    TIME("DIT on, a barrier, off", 1000000, on(); off());
    TIME("the same by timingsafe_enable_if_supported", 1000000,
         timingsafe_token_t t = timingsafe_enable_if_supported(); timingsafe_restore_if_supported(t));
    for (int dit = 0; dit < 2; dit++) {
        if (dit) on();
        printf("DIT %s:\n", dit ? "on" : "off");
        TIME("  add 4,096 numbers", 2000, uint64_t s = 0; for (int j = 0; j < 4096; j++) s += numbers[j]; KEEP(s));
        TIME("  multiply 4,096 in a chain", 500, uint64_t s = x | 1;
             for (int j = 0; j < 4096; j++) { s = s * numbers[j] + 1; KEEP(s); });
        TIME("  follow a pointer, 32 MiB", count, static struct node *at; at = at ? at->next : nodes; KEEP(at));
        TIME("  read behind a list of pointers, 32 MiB", count, x += list[i]->pad[0]);
        off();
    }
    uint8_t buffer[1024];
    TIME("wipe 64 bytes", 1000000, memset(buffer, 0, 64); __asm__ volatile("" : : "r"(buffer) : "memory"));
    TIME("wipe 1,024 bytes", 1000000, memset(buffer, 0, 1024); __asm__ volatile("" : : "r"(buffer) : "memory"));
    TIME("clear 17 registers and the flags", 10000000,
         __asm__ volatile("mov x0, xzr\nmov x1, xzr\nmov x2, xzr\nmov x3, xzr\nmov x4, xzr\nmov x5, xzr\n"
                          "mov x6, xzr\nmov x7, xzr\nmov x9, xzr\nmov x10, xzr\nmov x11, xzr\nmov x12, xzr\n"
                          "mov x13, xzr\nmov x14, xzr\nmov x15, xzr\nmov x16, xzr\nmov x17, xzr\ncmp xzr, xzr"
                          : : : "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x9", "x10", "x11", "x12", "x13",
                            "x14", "x15", "x16", "x17", "cc"));
    TIME("a log line that is off", 10000000, KEEP(x); if (__builtin_expect(level > 3, 0)) line(x));
    TIME("the code of a hidden number", 1000000, x = code(0x1234, 0x5678, x); KEEP(x));
    return 0;
}
