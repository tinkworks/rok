//! What a call that can throw costs when nothing is thrown, on arm64, in several conventions doing the same work. For docs/cases.md.
//!
//! rustc -O -o /tmp/throws bench/rules/throws.rs && /tmp/throws
use std::{arch::global_asm, hint::black_box, time::Instant};
global_asm!(
    r#"
.p2align 6
_leaf_plain: add x0, x0, x0, lsl #1
  add x0, x0, #1
  ret
.p2align 6
.globl _mid_plain
_mid_plain: stp x29, x30, [sp, #-16]!
  mov x29, sp
  bl _leaf_plain
  add x0, x0, #1
  ldp x29, x30, [sp], #16
  ret
.p2align 6
_leaf_x8: cmp x0, x1
  b.eq 1f
  add x0, x0, x0, lsl #1
  add x0, x0, #1
  mov x8, #0
  ret
1: mov x0, #7
  mov x8, #1
  ret
.p2align 6
.globl _mid_x8
_mid_x8: stp x29, x30, [sp, #-16]!
  mov x29, sp
  bl _leaf_x8
  cbnz x8, 1f
  add x0, x0, #1
  mov x8, #0
1: ldp x29, x30, [sp], #16
  ret
.p2align 6
_leaf_cf: cmp x0, x1
  b.eq 1f
  add x0, x0, x0, lsl #1
  add x0, x0, #1
  cmn xzr, xzr
  ret
1: mov x0, #7
  cmp xzr, xzr
  ret
.p2align 6
.globl _mid_cf
_mid_cf: stp x29, x30, [sp, #-16]!
  mov x29, sp
  bl _leaf_cf
  b.cs 1f
  add x0, x0, #1
  cmn xzr, xzr
1: ldp x29, x30, [sp], #16
  ret
"#
);
unsafe extern "C" {
    fn mid_plain(x: u64, b: u64) -> u64;
    fn mid_x8(x: u64, b: u64) -> u64;
    fn mid_cf(x: u64, b: u64) -> u64;
}
#[derive(Clone, Copy)]
pub enum E {
    A,
    B,
}
#[inline(never)]
fn leaf_r(x: u64, b: u64) -> Result<u64, E> {
    if x == b {
        return Err(black_box(E::B));
    }
    Ok(x.wrapping_mul(3).wrapping_add(1))
}
#[inline(never)]
fn mid_r(x: u64, b: u64) -> Result<u64, E> {
    Ok(leaf_r(x, b)?.wrapping_add(1))
}
#[inline(never)]
fn leaf_c(x: u64, b: u64) -> u64 {
    if x == b {
        return black_box(7);
    }
    x.wrapping_mul(3).wrapping_add(1)
}
#[inline(never)]
fn mid_c(x: u64, b: u64) -> u64 {
    leaf_c(x, b).wrapping_add(1)
}
type Big = [u64; 5];
#[inline(never)]
fn leaf_b(x: u64, b: u64) -> Result<Big, E> {
    if x == b {
        return Err(black_box(E::A));
    }
    Ok([x, b, x ^ b, x.wrapping_add(1), 1])
}
#[inline(never)]
fn mid_b(x: u64, b: u64) -> Result<Big, E> {
    let mut v = leaf_b(x, b)?;
    v[0] = v[0].wrapping_add(1);
    Ok(v)
}
#[inline(never)]
fn leaf_o(o: &mut Big, x: u64, b: u64) -> u64 {
    if x == b {
        return 1;
    }
    *o = [x, b, x ^ b, x.wrapping_add(1), 1];
    0
}
#[inline(never)]
fn mid_o(o: &mut Big, x: u64, b: u64) -> u64 {
    if leaf_o(o, x, b) != 0 {
        return 1;
    }
    o[0] = o[0].wrapping_add(1);
    0
}
const N: u64 = 20_000_000;
macro_rules! t {
    ($n:expr, |$x:ident| $e:expr) => {{
        let mut best = f64::MAX;
        for _ in 0..15 {
            let s = Instant::now();
            let mut $x = 1u64;
            for _ in 0..N {
                $x = $e & 0xffff_ffff;
            }
            black_box($x);
            best = best.min(s.elapsed().as_secs_f64());
        }
        println!("{:34} {:.3} ns", $n, best * 1e9 / N as f64);
    }};
}
fn main() {
    let b = black_box(u64::MAX);
    for _ in 0..2 {
        unsafe {
            t!("asm: cannot throw, no test", |x| mid_plain(x, b));
            t!("rust -O: tests, plain u64", |x| mid_c(x, b));
            t!("asm: exit number in x8", |x| mid_x8(x, b));
            t!("asm: carry flag", |x| mid_cf(x, b));
            t!("rust -O: Result<u64, E>", |x| mid_r(x, b).unwrap_or(0));
            t!("rust -O: Result<[u64;5], E>", |x| mid_b(x, b).map_or(0, |v| v[0]));
            t!("40 bytes by address, number apart", |x| {
                let mut o = [0; 5];
                if mid_o(&mut o, x, b) != 0 { 0 } else { o[0] }
            });
        }
        println!();
    }
}
