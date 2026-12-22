use std::{hint::black_box, time::Instant};
#[inline(never)]
fn strict(a: &[f32], b: &[f32]) -> f32 {
    let mut s = 0.0;
    for i in 0..a.len().min(b.len()) {
        s += a[i] * b[i];
    }
    s
}
#[inline(never)]
fn lanes(a: &[f32], b: &[f32]) -> f32 {
    let mut l = [0f32; 32];
    for (x, y) in a.chunks_exact(32).zip(b.chunks_exact(32)) {
        for k in 0..32 {
            l[k] += x[k] * y[k];
        }
    }
    l.iter().sum()
}
#[inline(never)]
fn wrap(a: &[i64]) -> i64 {
    let mut s = 0i64;
    for &x in a {
        s = s.wrapping_add(x);
    }
    s
}
#[inline(never)]
fn check(a: &[i64]) -> i64 {
    let mut s = 0i64;
    for &x in a {
        s = s.checked_add(x).expect("overflow");
    }
    s
}
#[derive(Clone, Copy)]
struct Big {
    p: [u8; 65536],
}
#[inline(never)]
fn by_val(b: Big, i: usize) -> u8 {
    black_box(&b).p[i]
}
#[inline(never)]
fn by_ref(b: &Big, i: usize) -> u8 {
    black_box(b).p[i]
}
fn time(name: &str, n: u32, mut f: impl FnMut()) {
    let mut best = f64::MAX;
    for _ in 0..15 {
        let t = Instant::now();
        for _ in 0..n {
            f()
        }
        best = best.min(t.elapsed().as_secs_f64() / n as f64);
    }
    println!("{name:28} {:>10.1} ns", best * 1e9);
}
fn main() {
    let a: Vec<f32> = (0..4096).map(|i| (i % 7) as f32 * 0.5).collect();
    let b = a.clone();
    let v: Vec<i64> = (0..4096).collect();
    time("f32 dot 4096, strict", 2000, || {
        black_box(strict(black_box(&a), black_box(&b)));
    });
    time("f32 dot 4096, reorder", 2000, || {
        black_box(lanes(black_box(&a), black_box(&b)));
    });
    time("i64 sum 4096, wrapping", 2000, || {
        black_box(wrap(black_box(&v)));
    });
    time("i64 sum 4096, checked", 2000, || {
        black_box(check(black_box(&v)));
    });
    let big = Box::new(Big { p: [1; 65536] });
    time("64 KB struct by copy", 2000, || {
        black_box(by_val(black_box(*big), 5));
    });
    time("64 KB struct by reference", 2000, || {
        black_box(by_ref(black_box(&big), 5));
    });
}
