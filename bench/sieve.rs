fn main() {
    let n: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(50_000_000);
    let mut is = vec![true; n + 1];
    is[0] = false;
    if n >= 1 { is[1] = false; }
    let mut i = 2;
    while i * i <= n {
        if is[i] { let mut j = i * i; while j <= n { is[j] = false; j += i; } }
        i += 1;
    }
    let mut c = 0u64;
    for b in &is { if *b { c += 1; } }
    println!("{}", c);
}
