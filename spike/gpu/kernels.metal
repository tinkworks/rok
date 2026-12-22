// The kernels that docs/gpu.md measures, by hand, in each form that rok's compiler could write them (#43, #46).
// main.swift compiles this file once for each form, with these macros:
//
// NUM     the type of the numbers that a position is made of: the item's number, loop counters, lengths
// IDX     the type of the position itself. `long` for both is what rok's rules say. `int` is right where the CPU
//         worked out that 32 bits are enough. `int` and `long`: each part fits 32 bits, a product may not
// CHECK   0 none
//         1 an access out of bounds is skipped by a branch, a read gives zero, and the item is noted at once
//         2 a read takes the nearest position that is right; the item remembers the first check that failed, and
//           notes it once at its end. A write is skipped
//         3 the same, but the read gives zero
// ITEM    1: an item first works out the last position that its loop can ask for. If that is right, the loop runs
//         without checks and in 32 bits; else the loop with checks does
// STOPS   1: overflow in a position is noted too, as in a dev build
#include <metal_stdlib>
using namespace metal;

struct Args {
    long n;        // items in a row
    long length;   // of each slice, unless a kernel says otherwise
    long entries;  // of a sparse matrix
    float a;
    int refuse;    // 1: with ITEM, every item takes the loop with checks
};

typedef device atomic_uint *Faults;

// One number for each check in a kernel: the lowest item that failed it first. So the answer is the same on every run.
static void note(Faults faults, uint check, uint item) {
    atomic_fetch_min_explicit(&faults[check], item, memory_order_relaxed);
}

static inline IDX mul_(IDX a, IDX b, Faults faults, uint item) {
#if STOPS
    long wide = long(a) * long(b);
    bool small = long(a) == long(int(a)) && long(b) == long(int(b));
    if (!small && mulhi(long(a), long(b)) != (wide >> 63)) note(faults, 7, item);
    return IDX(wide);
#else
    return a * b;
#endif
}

static inline IDX add_(IDX a, IDX b, Faults faults, uint item) {
#if STOPS
    IDX sum = IDX(as_type<ulong>(long(a)) + as_type<ulong>(long(b)));
    if (((sum ^ a) & (sum ^ b)) < 0) note(faults, 7, item);
    return sum;
#else
    return a + b;
#endif
}

#define MUL(a, b) mul_(IDX(a), IDX(b), faults, item)
#define ADD(a, b) add_(IDX(a), IDX(b), faults, item)

// The last position at which `width` elements fit. A slice that is too short, or empty, gives 0: it is bound to memory
// with that many spare elements, so 0 can be read, and `inside` says no.
static inline IDX last(NUM width, NUM length) { return length >= width ? IDX(length - width) : IDX(0); }
// A position is read as unsigned, so one comparison finds a negative one too.
static inline bool inside(IDX at, NUM width, NUM length) {
    return length >= width && as_type<UIDX>(at) <= as_type<UIDX>(last(width, length));
}
static inline IDX nearest(IDX at, NUM width, NUM length) {
    return as_type<IDX>(min(as_type<UIDX>(at), as_type<UIDX>(last(width, length))));
}

// Leaves the position to use in `at`, and says in `ok` whether it was right.
#if CHECK == 0
#define GUARD(at, ok, position, width, length, number) IDX at = (position); const bool ok = true;
#elif CHECK == 1
#define GUARD(at, ok, position, width, length, number)                                                               \
    IDX at = (position); const bool ok = inside(at, width, length); if (!ok) note(faults, number, item);
#else
#define GUARD(at, ok, position, width, length, number)                                                               \
    IDX at = (position); const bool ok = inside(at, width, length);                                                  \
    bad = bad != 0 || ok ? bad : number + 1; at = nearest(at, width, length);
#endif

#if CHECK >= 2
#define BEGIN uint bad = 0;
#define END if (bad) note(faults, bad - 1, item);
#else
#define BEGIN
#define END
#endif
#if CHECK == 2
#define READ(ok, value, none) (value)               // the position is right by now, so nothing depends on `ok`
#elif CHECK == 3
#define READ(ok, value, none) select(none, value, ok)
#else
#define READ(ok, value, none) ((ok) ? (value) : (none))
#endif

// Whether an item may use the loop in 32 bits: its numbers fit, so that a product of two fits 64.
static inline bool small(constant Args &args) {
    return args.refuse == 0 && args.n > 0 && args.n <= INT_MAX && args.length <= INT_MAX;
}

// `y` is the item's own element (rule 4), so only `x` has a position to check. No loop, so ITEM changes nothing.
kernel void saxpy(device const float *x [[buffer(0)]], device float *y [[buffer(1)]],
                  constant Args &args [[buffer(3)]], Faults faults [[buffer(4)]],
                  uint item [[thread_position_in_grid]]) {
    BEGIN
    const NUM length = NUM(args.length);
    GUARD(at, ok, IDX(item), 1, length, 0)
    y[item] = args.a * READ(ok, x[at], 0.0f) + y[item];
    END
}

// Each item makes one element, with a loop that multiplies a row by a column: docs/gpu.md's `multiply`.
kernel void multiply(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                     device float *c [[buffer(2)]], constant Args &args [[buffer(3)]],
                     Faults faults [[buffer(4)]], uint item [[thread_position_in_grid]]) {
#if ITEM
    if (small(args)) {
        const int n = int(args.n), row = int(item / uint(n)), column = int(item % uint(n));
        if (long(row) * n + (n - 1) < args.length && long(n - 1) * n + column < args.length) {
            float sum = 0;
            for (int k = 0; k < n; k++) sum = fma(a[row * n + k], b[k * n + column], sum);
            c[item] = sum;
            return;
        }
    }
#endif
    BEGIN
    const NUM n = NUM(args.n), length = NUM(args.length), row = NUM(item) / n, column = NUM(item) % n;
    float sum = 0;
    for (NUM k = 0; k < n; k = NUM(ADD(k, 1))) {
        GUARD(p, left, ADD(MUL(row, n), k), 1, length, 0)
        const float x = READ(left, a[p], 0.0f);
        GUARD(q, right, ADD(MUL(k, n), column), 1, length, 1)
        sum = fma(x, READ(right, b[q], 0.0f), sum);
    }
    c[item] = sum;
    END
}

static inline float4 four(device const float *from, IDX at) { return float4(*(device const packed_float4 *)(from + at)); }

static inline void add_tile(thread float4 *sum, thread const float4 *left, thread const float4 *right) {
    for (int r = 0; r < 4; r++) {
        sum[r] = fma(float4(left[r].x), right[0], sum[r]);
        sum[r] = fma(float4(left[r].y), right[1], sum[r]);
        sum[r] = fma(float4(left[r].z), right[2], sum[r]);
        sum[r] = fma(float4(left[r].w), right[3], sum[r]);
    }
}

// Each item makes 4 by 4 elements, from vectors of four. Its part of `c` isn't in one piece, so rok can't say it yet.
kernel void multiply_tiles(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                           device float *c [[buffer(2)]], constant Args &args [[buffer(3)]],
                           Faults faults [[buffer(4)]], uint2 place [[thread_position_in_grid]]) {
    const uint item = place.y * uint(args.n / 4) + place.x;
    float4 sum[4] = {float4(0), float4(0), float4(0), float4(0)};
#if ITEM
    if (small(args)) {
        const int n = int(args.n), i = int(place.y) * 4, j = int(place.x) * 4, k_last = (n - 1) / 4 * 4;
        if ((long(i) + 3) * n + k_last + 3 < args.length && (long(k_last) + 3) * n + j + 3 < args.length
            && (long(i) + 3) * n + j + 3 < args.length) {
            for (int k = 0; k < n; k += 4) {
                float4 left[4], right[4];
                for (int r = 0; r < 4; r++) left[r] = float4(*(device const packed_float4 *)(a + ((i + r) * n + k)));
                for (int r = 0; r < 4; r++) right[r] = float4(*(device const packed_float4 *)(b + ((k + r) * n + j)));
                add_tile(sum, left, right);
            }
            for (int r = 0; r < 4; r++) *(device packed_float4 *)(c + ((i + r) * n + j)) = packed_float4(sum[r]);
            return;
        }
    }
#endif
    BEGIN
    const NUM n = NUM(args.n), length = NUM(args.length), i = NUM(place.y) * 4, j = NUM(place.x) * 4;
    for (NUM k = 0; k < n; k = NUM(ADD(k, 4))) {
        float4 left[4], right[4];
        for (int r = 0; r < 4; r++) {
            GUARD(p, ok, ADD(MUL(ADD(i, r), n), k), 4, length, 0)
            left[r] = READ(ok, four(a, p), float4(0));
        }
        for (int r = 0; r < 4; r++) {
            GUARD(q, ok, ADD(MUL(ADD(k, r), n), j), 4, length, 1)
            right[r] = READ(ok, four(b, q), float4(0));
        }
        add_tile(sum, left, right);
    }
    for (int r = 0; r < 4; r++) {
        GUARD(to, ok, ADD(MUL(ADD(i, r), n), j), 4, length, 2)
        if (ok) *(device packed_float4 *)(c + to) = packed_float4(sum[r]);
    }
    END
}

// 32 items together make 16 by 16 elements, with Metal's own 8 by 8 matrices. Where MLX's speed comes from.
kernel void multiply_simd(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                          device float *c [[buffer(2)]], constant Args &args [[buffer(3)]],
                          Faults faults [[buffer(4)]], uint2 place [[threadgroup_position_in_grid]]) {
    typedef simdgroup_float8x8 M;
    const uint item = place.y * uint(args.n / 16) + place.x;
    const ulong line = ulong(args.n);
    const M zero = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);
    M sum[2][2] = {{zero, zero}, {zero, zero}};
#if ITEM
    if (small(args)) {
        const int n = int(args.n), i = int(place.y) * 16, j = int(place.x) * 16, k_last = (n - 1) / 8 * 8;
        if ((long(i) + 15) * n + k_last + 7 < args.length && (long(k_last) + 7) * n + j + 15 < args.length
            && (long(i) + 15) * n + j + 15 < args.length) {
            for (int k = 0; k < n; k += 8) {
                M left[2], right[2];
                for (int r = 0; r < 2; r++) simdgroup_load(left[r], a + ((i + r * 8) * n + k), line);
                for (int r = 0; r < 2; r++) simdgroup_load(right[r], b + (k * n + j + r * 8), line);
                for (int r = 0; r < 2; r++)
                    for (int s = 0; s < 2; s++) simdgroup_multiply_accumulate(sum[r][s], left[r], right[s], sum[r][s]);
            }
            for (int r = 0; r < 2; r++)
                for (int s = 0; s < 2; s++) simdgroup_store(sum[r][s], c + ((i + r * 8) * n + j + s * 8), line);
            return;
        }
    }
#endif
    BEGIN
    const NUM n = NUM(args.n), length = NUM(args.length), i = NUM(place.y) * 16, j = NUM(place.x) * 16;
    const NUM span = n * 7 + 8;   // an 8 by 8 part touches from its first element to this many further on
    for (NUM k = 0; k < n; k = NUM(ADD(k, 8))) {
        M left[2] = {zero, zero}, right[2] = {zero, zero};
        for (int r = 0; r < 2; r++) {
            GUARD(p, ok, ADD(MUL(ADD(i, r * 8), n), k), span, length, 0)
            if (CHECK == 2 || ok) simdgroup_load(left[r], a + p, line);
        }
        for (int r = 0; r < 2; r++) {
            GUARD(q, ok, ADD(ADD(MUL(k, n), j), r * 8), span, length, 1)
            if (CHECK == 2 || ok) simdgroup_load(right[r], b + q, line);
        }
        for (int r = 0; r < 2; r++)
            for (int s = 0; s < 2; s++) simdgroup_multiply_accumulate(sum[r][s], left[r], right[s], sum[r][s]);
    }
    for (int r = 0; r < 2; r++)
        for (int s = 0; s < 2; s++) {
            GUARD(to, ok, ADD(ADD(MUL(ADD(i, r * 8), n), j), s * 8), span, length, 2)
            if (ok) simdgroup_store(sum[r][s], c + to, line);
        }
    END
}

// A sparse matrix by a vector. Which elements of `x` it reads depends on data, so nobody can check that in advance.
kernel void sparse(device const float *x [[buffer(0)]], device const float *values [[buffer(1)]],
                   device float *y [[buffer(2)]], constant Args &args [[buffer(3)]],
                   Faults faults [[buffer(4)]], device const uint *columns [[buffer(5)]],
                   device const uint *rows [[buffer(6)]], uint item [[thread_position_in_grid]]) {
    BEGIN
    const NUM length = NUM(args.length), entries = NUM(args.entries);
    GUARD(s, ok_s, IDX(item), 1, length + 1, 0)
    const NUM first = NUM(READ(ok_s, rows[s], 0u));
    GUARD(e, ok_e, ADD(item, 1), 1, length + 1, 1)
    const NUM end = NUM(READ(ok_e, rows[e], 0u));
    float sum = 0;
#if ITEM
    if (args.refuse == 0 && args.length <= INT_MAX && args.entries <= INT_MAX && end <= entries) {
        for (int p = int(first); p < int(end); p++) {
            const uint column = columns[p];   // from data, so checked at each step in any case
            const bool ok = column < uint(length);
            bad = bad != 0 || ok ? bad : 5;
            sum = fma(values[p], x[min(column, uint(length) - 1)], sum);
        }
        y[item] = sum;
        END
        return;
    }
#endif
    for (NUM p = first; p < end; p = NUM(ADD(p, 1))) {
        GUARD(v, ok_v, IDX(p), 1, entries, 2)
        const float value = READ(ok_v, values[v], 0.0f);
        GUARD(c, ok_c, IDX(p), 1, entries, 3)
        const IDX column = IDX(READ(ok_c, columns[c], 0u));
        GUARD(q, ok_q, column, 1, length, 4)
        sum = fma(value, READ(ok_q, x[q], 0.0f), sum);
    }
    y[item] = sum;
    END
}

// The mean of the 5 by 5 elements around each. At the edges the nearest one inside counts again.
kernel void blur(device const float *from [[buffer(0)]], device float *to [[buffer(1)]],
                 constant Args &args [[buffer(3)]], Faults faults [[buffer(4)]],
                 uint item [[thread_position_in_grid]]) {
    float sum = 0;
#if ITEM
    if (small(args) && args.n * args.n <= args.length) {
        const int n = int(args.n), y = int(item / uint(n)), x = int(item % uint(n));
        for (int dy = -2; dy <= 2; dy++)
            for (int dx = -2; dx <= 2; dx++) sum += from[clamp(y + dy, 0, n - 1) * n + clamp(x + dx, 0, n - 1)];
        to[item] = sum * 0.04f;
        return;
    }
#endif
    BEGIN
    const NUM n = NUM(args.n), length = NUM(args.length), y = NUM(item) / n, x = NUM(item) % n;
    for (NUM dy = -2; dy <= 2; dy++)
        for (NUM dx = -2; dx <= 2; dx++) {
            const NUM row = clamp(NUM(ADD(y, dy)), NUM(0), n - 1), column = clamp(NUM(ADD(x, dx)), NUM(0), n - 1);
            GUARD(p, ok, ADD(MUL(row, n), column), 1, length, 0)
            sum += READ(ok, from[p], 0.0f);
        }
    to[item] = sum * 0.04f;
    END
}

// rok's `dot` (docs/numbers.md): an item adds one block of 2048 in 32 running sums and folds them. The CPU adds the
// blocks' sums in pairs.
kernel void dot_blocks(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                       device float *sums [[buffer(2)]], uint item [[thread_position_in_grid]]) {
    float4 s[8] = {float4(0), float4(0), float4(0), float4(0), float4(0), float4(0), float4(0), float4(0)};
    device const packed_float4 *x = (device const packed_float4 *)(a + item * 2048);
    device const packed_float4 *y = (device const packed_float4 *)(b + item * 2048);
    for (uint i = 0; i < 512; i += 8)
        for (uint j = 0; j < 8; j++) s[j] = fma(float4(x[i + j]), float4(y[i + j]), s[j]);
    for (uint half_ = 4; half_ > 0; half_ /= 2)
        for (uint j = 0; j < half_; j++) s[j] += s[j + half_];
    float2 two = s[0].xy + s[0].zw;
    sums[item] = (two.x + two.y) + 0.0f;
}

// One operation of each kind, to compare bits with the CPU's.
kernel void operations(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                       device float *out [[buffer(2)]], constant Args &args [[buffer(3)]],
                       uint item [[thread_position_in_grid]]) {
    const uint n = uint(args.length);
    const float x = a[item], y = b[item];
    out[item] = x + y;
    out[n + item] = x * y;
    out[2 * n + item] = x / y;
    out[3 * n + item] = sqrt(x);
    out[4 * n + item] = x * y + args.a;   // must not become one operation
    out[5 * n + item] = fma(x, y, args.a);
}

// What has no answer: a division by zero, the smallest number by -1, a float that no `NUM` can hold. Metal promises
// nothing for them, so CHECK 1 puts a number in place, and CHECK 2 notes it as well.
kernel void divide(device const NUM *a [[buffer(0)]], device const NUM *b [[buffer(1)]], device NUM *out [[buffer(2)]],
                   Faults faults [[buffer(4)]], uint item [[thread_position_in_grid]]) {
    BEGIN
    const NUM lowest = NUM(1) << (sizeof(NUM) * 8 - 1);
    NUM x = a[item];
    const NUM y = b[item];
    for (int i = 0; i < 16; i++) {
#if CHECK
        const bool wrong = y == 0 || (y == -1 && x == lowest);
#if CHECK == 2
        bad |= uint(wrong);
#endif
        x = (wrong ? 0 : x / (wrong ? 1 : y)) + 1000003;
#else
        x = x / y + 1000003;
#endif
    }
    out[item] = x;
    END
}

kernel void convert(device const float *a [[buffer(0)]], device NUM *out [[buffer(2)]], Faults faults [[buffer(4)]],
                    uint item [[thread_position_in_grid]]) {
    BEGIN
    const float limit = sizeof(NUM) == 8 ? 0x1p63f : 0x1p31f;
    float x = a[item];
    NUM sum = 0;
    for (int i = 0; i < 16; i++) {
#if CHECK
        const bool fits = x >= -limit && x < limit;
#if CHECK == 2
        bad |= uint(!fits);
#endif
        sum ^= fits ? NUM(x) : x != x ? NUM(0) : x < 0 ? NUM(1) << (sizeof(NUM) * 8 - 1) : ~(NUM(1) << (sizeof(NUM) * 8 - 1));
#else
        sum ^= NUM(x);
#endif
        x = x * 1.5f + 1.0f;
    }
    out[item] = sum;
    END
}

// Reads and writes at `n`, past the end of its slice.
kernel void stray(device float *x [[buffer(1)]], device float *y [[buffer(2)]], constant Args &args [[buffer(3)]],
                  Faults faults [[buffer(4)]], uint item [[thread_position_in_grid]]) {
    BEGIN
    GUARD(at, ok, IDX(args.n), 1, NUM(args.length), 0)
    y[item] = READ(ok, x[at], 0.0f);
    if (ok) x[at] = 7;
    END
}
