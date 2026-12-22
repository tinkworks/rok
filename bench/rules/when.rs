//! Three ways to find the arm of a `when` over a number of cases, on arm64: compare with one after the other, search
//! by halves, or jump through a table. Each arm adds its own number. For docs/cases.md.
//!
//! rustc -O -o /tmp/when bench/rules/when.rs && /tmp/when

use std::arch::global_asm;
use std::hint::black_box;
use std::time::Instant;

// `x0`: the cases, a byte each. `x1`: how many. An arm is two instructions, so the arm of case `i` is at `arms + 8 * i`.
global_asm!(
    r#"
.macro begin
    mov x9, x0
    add x10, x0, x1
    mov x0, #0
    b 2f
1:  cmp x9, x10
    b.eq 3f
2:  ldrb w11, [x9], #1
.endm

.macro finish n, arms
\arms:
.set I, 0
.rept \n
    add x0, x0, #(I * 7 % 64 + 1)
    b 1b
.set I, I + 1
.endr
3:  ret
.endm

.macro search lo, hi, arms
.if (\hi) - (\lo) <= 3
.set I, \lo
.rept (\hi) - (\lo) - 1
    cmp w11, #(I)
    b.eq \arms + 8 * (I)
.set I, I + 1
.endr
    b \arms + 8 * ((\hi) - 1)
.else
    cmp w11, #(((\lo) + (\hi)) / 2)
    b.hs Lhigh\@
    search (\lo), (((\lo)+(\hi))/2), \arms
Lhigh\@:
    search (((\lo)+(\hi))/2), (\hi), \arms
.endif
.endm

.macro ways n
.p2align 6
.globl _chain\n
_chain\n:
    begin
.set I, 0
.rept \n - 1
    cmp w11, #(I)
    b.eq Lchain_arms\n + 8 * (I)
.set I, I + 1
.endr
    b Lchain_arms\n + 8 * (\n - 1)
    finish \n, Lchain_arms\n

.p2align 6
.globl _search\n
_search\n:
    begin
    search 0, \n, Lsearch_arms\n
    finish \n, Lsearch_arms\n

.p2align 6
.globl _table\n
_table\n:
    begin
    adr x12, Ltable\n
    ldrsw x13, [x12, x11, lsl #2]
    add x12, x12, x13
    br x12
.p2align 2
Ltable\n:
.set I, 0
.rept \n
    .long Ltable_arms\n - Ltable\n + 8 * I
.set I, I + 1
.endr
    finish \n, Ltable_arms\n
.endm

ways 2
ways 3
ways 4
ways 6
ways 8
ways 16
ways 32
ways 100
"#
);

type Way = unsafe extern "C" fn(*const u8, usize) -> u64;

fn nanos(way: Way, cases: &[u8]) -> f64 {
    let best = (0..25).map(|_| {
        let start = Instant::now();
        black_box(unsafe { way(cases.as_ptr(), cases.len()) });
        start.elapsed().as_secs_f64()
    });
    best.fold(f64::MAX, f64::min) * 1e9 / cases.len() as f64
}

fn row(n: usize, ways: [Way; 3]) {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let any: Vec<u8> = (0..1 << 20).map(|_| random(n) as u8).collect();
    let mostly: Vec<u8> = any.iter().map(|&c| if random(10) > 0 { (n / 2) as u8 } else { c }).collect();
    for (name, cases) in [("any case", any), ("one case in 9 of 10", mostly)] {
        let want: u64 = cases.iter().map(|&c| u64::from(c) * 7 % 64 + 1).sum();
        for way in ways {
            assert_eq!(unsafe { way(cases.as_ptr(), cases.len()) }, want);
        }
        let [chain, search, table] = ways.map(|way| nanos(way, &cases));
        println!("{n:3} cases, {name:20} chain {chain:6.2}  search {search:6.2}  table {table:6.2} ns");
    }
}

macro_rules! rows {
    ($($n:literal $chain:ident $search:ident $table:ident)*) => {
        unsafe extern "C" { $(
            fn $chain(cases: *const u8, len: usize) -> u64;
            fn $search(cases: *const u8, len: usize) -> u64;
            fn $table(cases: *const u8, len: usize) -> u64;
        )* }
        fn main() { $( row($n, [$chain, $search, $table]); )* }
    };
}

rows! {
    2 chain2 search2 table2
    3 chain3 search3 table3
    4 chain4 search4 table4
    6 chain6 search6 table6
    8 chain8 search8 table8
    16 chain16 search16 table16
    32 chain32 search32 table32
    100 chain100 search100 table100
}
