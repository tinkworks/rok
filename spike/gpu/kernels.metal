// The kernels that docs/gpu.md measures, by hand, in each form that rok's compiler could write them (#43, #46).
// main.swift compiles this file once for each form, with these macros:
//
// IDX     the type of positions: `long`, as rok's rules say, or `int`, where 32 bits are known to be enough
// CHECK   0 none
//         1 an access out of bounds is skipped, and a read gives zero
//         2 the same, and the first item that did it is noted
//         3 the position is moved to the nearest one that is right
//         4 the item ends there, and the first item that did it is noted
//         5 a read takes the nearest position that is right and a write is skipped; the item remembers that, and
//           notes it once at its end
// PROVED  1: accesses whose position follows from the item's number, loops and lengths alone aren't checked here,
//         for the CPU checked their largest position before the kernel started. Those that depend on data still are.
// STOPS   1: overflow in a position is noted too, as in a dev build
#include <metal_stdlib>
using namespace metal;

struct Args {
    long n;        // items in a row
    long length;   // of each slice, unless a kernel says otherwise
    long entries;  // of a sparse matrix
    float a;
};

typedef device atomic_uint *Faults;

// One number for each check in a kernel: the lowest item that failed it. So the answer is the same on every run.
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

#define MUL(a, b) mul_(a, b, faults, item)
#define ADD(a, b) add_(a, b, faults, item)

// A position is read as unsigned, so one comparison finds a negative one too.
#define INSIDE(i, width, length) (as_type<UIDX>(IDX(i)) <= as_type<UIDX>(IDX((length) - (width))))

// Leaves `position` in `at`, and says in `ok` whether the access may happen.
#if CHECK == 0
#define GUARD(at, ok, position, width, length, number) IDX at = (position); const bool ok = true;
#elif CHECK == 1
#define GUARD(at, ok, position, width, length, number) IDX at = (position); const bool ok = INSIDE(at, width, length);
#elif CHECK == 2
#define GUARD(at, ok, position, width, length, number)                                                               \
    IDX at = (position); const bool ok = INSIDE(at, width, length); if (!ok) note(faults, number, item);
#elif CHECK == 3
#define GUARD(at, ok, position, width, length, number)                                                               \
    IDX at = clamp(IDX(position), IDX(0), IDX((length) - (width))); const bool ok = true;
#elif CHECK == 4
#define GUARD(at, ok, position, width, length, number)                                                               \
    IDX at = (position); const bool ok = true; if (!INSIDE(at, width, length)) { note(faults, number, item); return; }
#elif CHECK == 5
#define GUARD(at, ok, position, width, length, number)                                                               \
    IDX at = (position); const bool ok = INSIDE(at, width, length); bad |= uint(!ok) << number;                      \
    at = as_type<IDX>(min(as_type<UIDX>(at), as_type<UIDX>(IDX((length) - (width)))));
#endif
#if CHECK == 5
#define BEGIN uint bad = 0;
#define END if (bad) note(faults, ctz(bad), item);
#define READ(ok, value, none) (value)   // the position is right by now, so nothing depends on `ok`
#else
#define BEGIN
#define END
#define READ(ok, value, none) ((ok) ? (value) : (none))
#endif

#if PROVED
#define EASY(at, ok, position, width, length, number) IDX at = (position); const bool ok = true;
#else
#define EASY(at, ok, position, width, length, number) GUARD(at, ok, position, width, length, number)
#endif

kernel void saxpy(device const float *x [[buffer(0)]], device float *y [[buffer(1)]],
                  constant Args &args [[buffer(3)]], Faults faults [[buffer(4)]],
                  uint item [[thread_position_in_grid]]) {
    BEGIN
    const IDX i = IDX(item), length = IDX(args.length);
    EASY(at, ok, i, 1, length, 0)
    float v = READ(ok, x[at], 0);
    EASY(to, fine, i, 1, length, 1)
    if (fine) y[to] = args.a * v + y[to];
    END
}

// Each item makes one element, with a loop that multiplies a row by a column.
kernel void multiply(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                     device float *c [[buffer(2)]], constant Args &args [[buffer(3)]],
                     Faults faults [[buffer(4)]], uint2 place [[thread_position_in_grid]]) {
    BEGIN
    const IDX n = IDX(args.n), length = IDX(args.length), i = IDX(place.y), j = IDX(place.x);
    const uint item = place.y * uint(args.n) + place.x;
    float sum = 0;
    for (IDX k = 0; k < n; k = ADD(k, IDX(1))) {
        EASY(p, left, ADD(MUL(i, n), k), 1, length, 0)
        EASY(q, right, ADD(MUL(k, n), j), 1, length, 1)
        sum = fma(READ(left, a[p], 0), READ(right, b[q], 0), sum);
    }
    EASY(to, fine, ADD(MUL(i, n), j), 1, length, 2)
    if (fine) c[to] = sum;
    END
}

static inline float4 four(device const float *from, IDX at) { return float4(*(device const packed_float4 *)(from + at)); }

// Each item makes 4 by 4 elements, from vectors of four. Ordinary code, with nothing of Metal's own.
kernel void multiply_tiles(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                           device float *c [[buffer(2)]], constant Args &args [[buffer(3)]],
                           Faults faults [[buffer(4)]], uint2 place [[thread_position_in_grid]]) {
    BEGIN
    const IDX n = IDX(args.n), length = IDX(args.length), i = IDX(place.y) * 4, j = IDX(place.x) * 4;
    const uint item = place.y * uint(args.n / 4) + place.x;
    float4 sum[4] = {float4(0), float4(0), float4(0), float4(0)};
    for (IDX k = 0; k < n; k = ADD(k, IDX(4))) {
        float4 left[4], right[4];
        for (int r = 0; r < 4; r++) {
            EASY(p, ok, ADD(MUL(ADD(i, IDX(r)), n), k), 4, length, 0)
            left[r] = READ(ok, four(a, p), float4(0));
        }
        for (int r = 0; r < 4; r++) {
            EASY(q, ok, ADD(MUL(ADD(k, IDX(r)), n), j), 4, length, 1)
            right[r] = READ(ok, four(b, q), float4(0));
        }
        for (int r = 0; r < 4; r++) {
            sum[r] = fma(float4(left[r].x), right[0], sum[r]);
            sum[r] = fma(float4(left[r].y), right[1], sum[r]);
            sum[r] = fma(float4(left[r].z), right[2], sum[r]);
            sum[r] = fma(float4(left[r].w), right[3], sum[r]);
        }
    }
    for (int r = 0; r < 4; r++) {
        EASY(to, ok, ADD(MUL(ADD(i, IDX(r)), n), j), 4, length, 2)
        if (ok) *(device packed_float4 *)(c + to) = packed_float4(sum[r]);
    }
    END
}

// 32 items together make 16 by 16 elements, with Metal's own 8 by 8 matrices. Where MLX's speed comes from.
kernel void multiply_simd(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]],
                          device float *c [[buffer(2)]], constant Args &args [[buffer(3)]],
                          Faults faults [[buffer(4)]], uint2 place [[threadgroup_position_in_grid]]) {
    BEGIN
    typedef simdgroup_float8x8 M;
    const IDX n = IDX(args.n), length = IDX(args.length), i = IDX(place.y) * 16, j = IDX(place.x) * 16;
    const IDX span = n * 7 + 8;   // an 8 by 8 part touches from its first element to this many further on
    const uint item = place.y * uint(args.n / 16) + place.x;
    const ulong row = ulong(args.n);
    const M zero = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);
    M sum[2][2] = {{zero, zero}, {zero, zero}};
    for (IDX k = 0; k < n; k = ADD(k, IDX(8))) {
        M left[2] = {zero, zero}, right[2] = {zero, zero};
        for (int r = 0; r < 2; r++) {
            EASY(p, ok, ADD(MUL(ADD(i, IDX(r * 8)), n), k), span, length, 0)
            if (READ(ok, true, false)) simdgroup_load(left[r], a + p, row);
        }
        for (int r = 0; r < 2; r++) {
            EASY(q, ok, ADD(ADD(MUL(k, n), j), IDX(r * 8)), span, length, 1)
            if (READ(ok, true, false)) simdgroup_load(right[r], b + q, row);
        }
        for (int r = 0; r < 2; r++)
            for (int s = 0; s < 2; s++) simdgroup_multiply_accumulate(sum[r][s], left[r], right[s], sum[r][s]);
    }
    for (int r = 0; r < 2; r++)
        for (int s = 0; s < 2; s++) {
            EASY(to, ok, ADD(ADD(MUL(ADD(i, IDX(r * 8)), n), j), IDX(s * 8)), span, length, 2)
            if (ok) simdgroup_store(sum[r][s], c + to, row);
        }
    END
}

// A sparse matrix by a vector. Which elements of `x` it reads depends on data, so nobody can check that in advance.
kernel void sparse(device const float *x [[buffer(0)]], device const float *values [[buffer(1)]],
                   device float *y [[buffer(2)]], constant Args &args [[buffer(3)]],
                   Faults faults [[buffer(4)]], device const uint *columns [[buffer(5)]],
                   device const uint *rows [[buffer(6)]], uint item [[thread_position_in_grid]]) {
    BEGIN
    const IDX length = IDX(args.length), entries = IDX(args.entries), row = IDX(item);
    EASY(s, ok_s, row, 1, length + 1, 0)
    EASY(e, ok_e, ADD(row, IDX(1)), 1, length + 1, 1)
    const IDX end = READ(ok_e, IDX(rows[e]), 0);
    float sum = 0;
    for (IDX p = READ(ok_s, IDX(rows[s]), 0); p < end; p = ADD(p, IDX(1))) {
        GUARD(c, ok_c, p, 1, entries, 2)
        const IDX column = READ(ok_c, IDX(columns[c]), 0);
        GUARD(v, ok_v, p, 1, entries, 3)
        GUARD(q, ok_q, column, 1, length, 4)
        sum = fma(READ(ok_v, values[v], 0), READ(ok_q, x[q], 0), sum);
    }
    EASY(to, fine, row, 1, length, 5)
    if (fine) y[to] = sum;
    END
}

// The mean of the 5 by 5 elements around each. At the edges the nearest one inside counts again.
kernel void blur(device const float *from [[buffer(0)]], device float *to [[buffer(1)]],
                 constant Args &args [[buffer(3)]], Faults faults [[buffer(4)]],
                 uint2 place [[thread_position_in_grid]]) {
    BEGIN
    const IDX n = IDX(args.n), length = IDX(args.length), y = IDX(place.y), x = IDX(place.x);
    const uint item = place.y * uint(args.n) + place.x;
    float sum = 0;
    for (IDX dy = -2; dy <= 2; dy++)
        for (IDX dx = -2; dx <= 2; dx++) {
            const IDX row = clamp(ADD(y, dy), IDX(0), n - 1), column = clamp(ADD(x, dx), IDX(0), n - 1);
            EASY(p, ok, ADD(MUL(row, n), column), 1, length, 0)
            sum += READ(ok, from[p], 0);
        }
    EASY(q, fine, ADD(MUL(y, n), x), 1, length, 1)
    if (fine) to[q] = sum * 0.04f;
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

// Integer division. A guard gives 0 for a division by zero, which has no answer of its own in Metal.
kernel void divide(device const int *a [[buffer(0)]], device const int *b [[buffer(1)]],
                   device int *out [[buffer(2)]], uint item [[thread_position_in_grid]]) {
    int x = a[item];
    const int y = b[item];
    for (int i = 0; i < 16; i++) {
#if CHECK
        const bool wrong = y == 0 || (y == -1 && x == INT_MIN);
        x = (wrong ? 0 : x / (wrong ? 1 : y)) + 1000003;
#else
        x = x / y + 1000003;
#endif
    }
    out[item] = x;
}

// Writes one element past the end of its slice, unless that is checked.
kernel void stray(device float *x [[buffer(1)]], constant Args &args [[buffer(3)]], Faults faults [[buffer(4)]],
                  uint item [[thread_position_in_grid]]) {
    BEGIN
    GUARD(at, ok, IDX(args.n), 1, IDX(args.length), 0)
    if (ok) x[at] = 7;
    END
}
