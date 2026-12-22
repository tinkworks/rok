//! What `f"…"` costs as one buffer and as a text for each part, what cutting a text checks, and by how much a list
//! should grow (docs/memory.md). How to run it: bench/README.md.
use std::fmt::Write;
use std::hint::black_box;
use std::time::Instant;

const PAIRS: &[u8; 200] = b"0001020304050607080910111213141516171819202122232425262728293031323334353637383940414243444546474849\
5051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899";

/// Writes a number's digits at the end of `out`, with no text of its own in between.
fn push_number(out: &mut String, n: i64) {
    let mut digits = [0u8; 20];
    let (mut at, mut left) = (20, n.unsigned_abs());
    while left >= 100 {
        let two = (left % 100) as usize * 2;
        left /= 100;
        at -= 2;
        digits[at..at + 2].copy_from_slice(&PAIRS[two..two + 2]);
    }
    if left >= 10 {
        at -= 2;
        digits[at..at + 2].copy_from_slice(&PAIRS[left as usize * 2..left as usize * 2 + 2]);
    } else {
        at -= 1;
        digits[at] = b'0' + left as u8;
    }
    if n < 0 {
        at -= 1;
        digits[at] = b'-';
    }
    out.push_str(std::str::from_utf8(&digits[at..]).unwrap_or(""));
}

/// The median and the least of 21 runs, in ns for each of `n`.
fn time<R>(name: &str, n: usize, mut f: impl FnMut() -> R) {
    let mut all: Vec<f64> = (0..21)
        .map(|_| {
            let t = Instant::now();
            black_box(f());
            t.elapsed().as_secs_f64() * 1e9 / n as f64
        })
        .collect();
    all.sort_by(f64::total_cmp);
    println!("{name:52} {:>9.2} ns   (least {:.2})", all[10], all[0]);
}

fn main() {
    const N: usize = 200_000;
    let names: Vec<String> = (0..1024).map(|i| format!("name {}", i * 7919 % 10_007)).collect();
    let row = |i: usize| (names[i & 1023].as_str(), i as i64 * 37, (i as i64) % 90);

    println!("f\"Hello, {{name}}: {{id}} is {{age}} years old\" as a new text");
    time("a text for each part, joined with +", N, || {
        (0..N)
            .map(|i| {
                let (n, id, age) = black_box(row(i));
                (String::from("Hello, ") + n + ": " + &id.to_string() + " is " + &age.to_string() + " years old").len()
            })
            .sum::<usize>()
    });
    time("Rust's format!", N, || {
        (0..N)
            .map(|i| {
                let (n, id, age) = black_box(row(i));
                black_box(format!("Hello, {n}: {id} is {age} years old")).len()
            })
            .sum::<usize>()
    });
    let direct = |out: &mut String, (n, id, age): (&str, i64, i64)| {
        out.push_str("Hello, ");
        out.push_str(n);
        out.push_str(": ");
        push_number(out, id);
        out.push_str(" is ");
        push_number(out, age);
        out.push_str(" years old");
    };
    time("one buffer that starts empty", N, || {
        (0..N)
            .map(|i| {
                let mut s = String::new();
                direct(&mut s, black_box(row(i)));
                black_box(s).len()
            })
            .sum::<usize>()
    });
    time("one buffer with room for all of it", N, || {
        (0..N)
            .map(|i| {
                let r = black_box(row(i));
                let mut s = String::with_capacity(23 + r.0.len() + 40);
                direct(&mut s, r);
                black_box(s).len()
            })
            .sum::<usize>()
    });

    println!("\nThe same at the end of a text that is there");
    let mut out = String::with_capacity(N * 48);
    time("made first, then copied", N, || {
        out.clear();
        for i in 0..N {
            let (n, id, age) = black_box(row(i));
            out.push_str(&format!("Hello, {n}: {id} is {age} years old"))
        }
        out.len()
    });
    time("Rust's write!", N, || {
        out.clear();
        for i in 0..N {
            let (n, id, age) = black_box(row(i));
            let _ = write!(out, "Hello, {n}: {id} is {age} years old");
        }
        out.len()
    });
    time("written straight into it", N, || {
        out.clear();
        for i in 0..N {
            direct(&mut out, black_box(row(i)))
        }
        out.len()
    });

    println!("\nText of 1 MiB, ns a KiB");
    let ascii: String = "The quick brown fox, 12 lines of it.\n".chars().cycle().take(1 << 20).collect();
    let mixed: String = "Zażółć gęślą jaźń, 日本語 and the rest.\n".chars().cycle().take(700_000).collect();
    for (name, t) in [("ASCII", &ascii), ("mixed", &mixed)] {
        let kib = t.len() / 1024;
        time(&format!("{name}: is it UTF-8?"), kib, || std::str::from_utf8(black_box(t.as_bytes())).is_ok());
        time(&format!("{name}: count the characters"), kib, || black_box(t).chars().count());
        time(&format!("{name}: find a line's end, all of them"), kib, || black_box(t).bytes().filter(|b| *b == b'\n').count());
    }

    println!("\nCutting 1,000,000 pieces out of a text");
    let cuts: Vec<(usize, usize)> = (0..1_000_000).map(|i| (i % 1_000_000, i % 1_000_000 + 1 + i * 7 % 40)).collect();
    time("as bytes: the bounds are checked", cuts.len(), || {
        cuts.iter().map(|&(a, b)| usize::from(black_box(&ascii.as_bytes()[a..b])[0])).sum::<usize>()
    });
    time("as text: the characters' edges too", cuts.len(), || {
        cuts.iter().map(|&(a, b)| usize::from(black_box(&ascii[a..b]).as_bytes()[0])).sum::<usize>()
    });

    println!("\nA list that grows, ns an element");
    for n in [10, 1000, 1_000_000, 30_000_000] {
        for (name, num, den) in [("1.5", 3, 2), ("2", 2, 1)] {
            let again = (1_000_000 / n).max(1);
            time(&format!("{n} numbers, times {name}"), n * again, || {
                (0..again)
                    .map(|_| {
                        let mut v: Vec<i64> = Vec::new();
                        for i in 0..n {
                            if v.len() == v.capacity() {
                                let to = (v.capacity() * num / den).max(8);
                                v.reserve_exact(to - v.len());
                            }
                            v.push(i as i64);
                        }
                        black_box(&v).len()
                    })
                    .sum::<usize>()
            });
        }
    }
}
