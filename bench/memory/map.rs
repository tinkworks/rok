//! What a map that keeps the order of its entries costs beside Rust's `HashMap`, with a slow and a fast hash, and what
//! an attacker who knows the fast hash's key can do (docs/memory.md). How to run it: bench/README.md.
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::hint::black_box;
use std::time::Instant;

/// Multiplies to 128 bits and folds the halves together.
fn fold(a: u64, b: u64) -> u64 {
    let wide = u128::from(a) * u128::from(b);
    (wide as u64) ^ (wide >> 64) as u64
}

/// The fast hash: one folded multiplication for each 16 bytes, keyed with two secret numbers.
#[derive(Clone, Copy)]
struct Fast(u64, u64);
struct FastState(Fast, u64);
impl BuildHasher for Fast {
    type Hasher = FastState;
    fn build_hasher(&self) -> FastState {
        FastState(*self, self.0)
    }
}
fn word(b: &[u8]) -> u64 {
    let mut w = [0; 8];
    w[..b.len()].copy_from_slice(b);
    u64::from_le_bytes(w)
}
impl Hasher for FastState {
    fn write(&mut self, b: &[u8]) {
        let mut state = self.1 ^ b.len() as u64;
        if b.len() <= 16 {
            let half = b.len().min(8);
            let (x, y) = if b.len() >= 8 { (word(&b[..8]), word(&b[b.len() - 8..])) } else { (word(&b[..half]), 0) };
            self.1 = fold(state ^ x, self.0.1 ^ y);
            return;
        }
        for c in b[..b.len() - 1].chunks_exact(16) {
            state = fold(state ^ word(&c[..8]), self.0.1 ^ word(&c[8..]));
        }
        let last = &b[b.len() - 16..];
        self.1 = fold(state ^ word(&last[..8]), self.0.1 ^ word(&last[8..]));
    }
    fn write_u8(&mut self, _: u8) {}
    fn write_u64(&mut self, x: u64) {
        self.1 = fold(self.1 ^ x, self.0.1);
    }
    fn finish(&self) -> u64 {
        self.1
    }
}

trait Key: Eq + std::hash::Hash + Clone {}
impl Key for u64 {}
impl Key for String {}

/// Entries in the order they came, and a table that says where each is. The table is in groups of 8 places. A place has a
/// tag of a byte (0 is free, 1 was removed, else 128 and 7 bits of the hash) and the entry's number. The tags of a group
/// are looked at together, as one number. Each entry's hash is kept, so that a growing table asks for none again.
struct Ordered<K, V> {
    tags: Vec<u64>,
    places: Vec<[u32; 8]>,
    hashes: Vec<u32>,
    entries: Vec<Option<(K, V)>>,
    live: usize,
    fast: Fast,
    /// Set once a probe was too long: from then on this map uses the slow hash.
    slow: Option<RandomState>,
    guard: usize,
}
/// A probe of more groups than this makes the map use the slow hash.
const GUARD: usize = 64;
const ONES: u64 = 0x0101_0101_0101_0101;
const TOPS: u64 = ONES << 7;
/// The top bit of each byte that is 0. A byte above one that is 0 may be marked too, if it is 1.
fn zeros(w: u64) -> u64 {
    w.wrapping_sub(ONES) & !w & TOPS
}
fn tag(h: u32) -> u64 {
    u64::from(h >> 25 | 0x80)
}
impl<K: Key, V> Ordered<K, V> {
    fn new(fast: Fast, slow: bool, guard: usize) -> Self {
        let slow = slow.then(RandomState::new);
        Ordered { tags: vec![0], places: vec![[0; 8]], hashes: Vec::new(), entries: Vec::new(), live: 0, fast, slow, guard }
    }
    fn hash<Q: std::hash::Hash + ?Sized>(&self, k: &Q) -> u32 {
        match &self.slow {
            None => self.fast.hash_one(k) as u32,
            Some(s) => s.hash_one(k) as u32,
        }
    }
    /// The group and place that hold the key, and how many groups were looked at.
    fn find(&self, k: &K, h: u32) -> (Option<(usize, usize)>, usize) {
        let mask = self.tags.len() - 1;
        let (mut g, mut n) = (h as usize & mask, 1);
        loop {
            let w = self.tags[g];
            let mut same = zeros(w ^ tag(h) * ONES);
            while same != 0 {
                let i = same.trailing_zeros() as usize / 8;
                if self.entries[self.places[g][i] as usize].as_ref().is_some_and(|e| e.0 == *k) {
                    return (Some((g, i)), n);
                }
                same &= same - 1;
            }
            if zeros(w) != 0 {
                return (None, n);
            }
            g = (g + n) & mask;
            n += 1;
        }
    }
    fn get(&self, k: &K) -> Option<&V> {
        let (g, i) = self.find(k, self.hash(k)).0?;
        self.entries[self.places[g][i] as usize].as_ref().map(|e| &e.1)
    }
    fn place(&mut self, h: u32, at: u32) {
        let mask = self.tags.len() - 1;
        let (mut g, mut n) = (h as usize & mask, 1);
        // Free or removed: the top bit is 0.
        while !self.tags[g] & TOPS == 0 {
            g = (g + n) & mask;
            n += 1;
        }
        let i = (!self.tags[g] & TOPS).trailing_zeros() as usize / 8;
        self.tags[g] = self.tags[g] & !(0xff << (i * 8)) | tag(h) << (i * 8);
        self.places[g][i] = at;
    }
    /// Makes the table again with `groups`, and drops the holes that removed entries left.
    fn rebuild(&mut self, groups: usize, hash: bool) {
        if self.live < self.entries.len() {
            let mut i = 0;
            let entries = &self.entries;
            self.hashes.retain(|_| {
                i += 1;
                entries[i - 1].is_some()
            });
            self.entries.retain(Option::is_some);
        }
        self.tags.clear();
        self.tags.resize(groups, 0);
        self.places.resize(groups, [0; 8]);
        for i in 0..self.entries.len() {
            if let (true, Some(e)) = (hash, &self.entries[i]) {
                self.hashes[i] = self.hash(&e.0);
            }
            self.place(self.hashes[i], i as u32);
        }
    }
    fn insert(&mut self, k: K, v: V) {
        let h = self.hash(&k);
        let (found, n) = self.find(&k, h);
        if let Some((g, i)) = found {
            self.entries[self.places[g][i] as usize] = Some((k, v));
            return;
        }
        // Holes count: they go when the table is made again. If many, the same size will do.
        if (self.entries.len() + 1) * 8 > self.tags.len() * 8 * 7 {
            self.rebuild(if self.live * 2 < self.entries.len() { self.tags.len() } else { self.tags.len() * 2 }, false);
        }
        self.place(h, self.entries.len() as u32);
        self.entries.push(Some((k, v)));
        self.hashes.push(h);
        self.live += 1;
        if n > self.guard && self.slow.is_none() {
            self.slow = Some(RandomState::new());
            self.rebuild(self.tags.len(), true);
        }
    }
    /// Leaves a hole in the entries, so that the others keep their order.
    fn remove(&mut self, k: &K) -> bool {
        let Some((g, i)) = self.find(k, self.hash(k)).0 else { return false };
        self.tags[g] = self.tags[g] & !(0xff << (i * 8)) | 1 << (i * 8);
        self.entries[self.places[g][i] as usize] = None;
        self.live -= 1;
        true
    }
    /// As rok would lay it out: a bit says that an entry is a hole, not the `Option` here.
    fn bytes(&self) -> usize {
        self.tags.len() * 40 + self.entries.capacity() * (size_of::<(K, V)>() + 4) + self.entries.capacity() / 8
    }
}

/// `HashMap`'s table: a byte and an entry for each bucket, full at 7 of 8.
fn std_bytes<K, V, S>(m: &HashMap<K, V, S>) -> usize {
    let buckets = (m.capacity() * 8 / 7).next_power_of_two();
    buckets * (size_of::<(K, V)>() + 1) + 16
}

fn random(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x
}

/// The median of `runs` times, in ns for each of `n`.
fn time<R>(runs: usize, n: usize, mut f: impl FnMut() -> R) -> f64 {
    let mut all: Vec<f64> = (0..runs)
        .map(|_| {
            let t = Instant::now();
            black_box(f());
            t.elapsed().as_secs_f64() * 1e9 / n as f64
        })
        .collect();
    all.sort_by(f64::total_cmp);
    all[runs / 2]
}

macro_rules! measure {
    ($name:expr, $keys:expr, $miss:expr, $new:expr, $iter:expr, $bytes:expr) => {{
        let (keys, miss) = (&$keys, &$miss);
        let n = keys.len();
        // Small maps are too quick for the clock, so each run does them many times.
        let (again, runs) = ((200_000 / n).max(1), 15);
        let build = || {
            let mut m = $new;
            for (i, k) in keys.iter().enumerate() {
                m.insert(k.clone(), i as u64);
            }
            m
        };
        let made = time(runs, n * again, || (0..again).map(|_| build().get(&keys[0]).copied().unwrap_or(0)).sum::<u64>());
        let mut m = build();
        // Asked in another order than they came in.
        let step = 7919 % n.max(2) | 1;
        let get = |from: &Vec<_>| {
            time(runs, n * again, || {
                let (mut s, mut at) = (0, 0);
                for _ in 0..n * again {
                    s += m.get(&from[at]).copied().unwrap_or(1);
                    at = (at + step) % n;
                }
                s
            })
        };
        let (hit, missed) = (get(keys), get(miss));
        let each = time(runs, n * again, || (0..again).map(|_| $iter(&m)).sum::<u64>());
        let bytes = $bytes(&m) as f64 / n as f64;
        let churn = time(runs, n * again, || {
            for _ in 0..again {
                for i in 0..n / 2 {
                    m.remove(&keys[i]);
                }
                for i in 0..n / 2 {
                    m.insert(keys[i].clone(), 1);
                }
            }
        });
        println!("| {} | {made:.1} | {hit:.1} | {missed:.1} | {churn:.1} | {each:.2} | {bytes:.0} |", $name);
    }};
}

fn compare<K: Key>(what: &str, keys: &[K], miss: &[K], fast: Fast) {
    println!(
        "\n{what}, {} entries\n\n| Map | insert | find | miss | remove and insert | visit | bytes |\n|---|---|---|---|---|---|---|",
        keys.len()
    );
    let (keys, miss) = (keys.to_vec(), miss.to_vec());
    measure!("HashMap, SipHash", keys, miss, HashMap::<K, u64>::new(), |m: &HashMap<K, u64>| m.values().sum::<u64>(), std_bytes);
    measure!(
        "HashMap, fast",
        keys,
        miss,
        HashMap::<K, u64, Fast>::with_hasher(fast),
        |m: &HashMap<K, u64, Fast>| m.values().sum::<u64>(),
        std_bytes
    );
    let sum = |m: &Ordered<K, u64>| m.entries.iter().flatten().map(|e| e.1).sum::<u64>();
    measure!("ordered, SipHash", keys, miss, Ordered::<K, u64>::new(fast, true, usize::MAX), sum, Ordered::bytes);
    measure!("ordered, fast", keys, miss, Ordered::<K, u64>::new(fast, false, usize::MAX), sum, Ordered::bytes);
    measure!("ordered, fast, guarded", keys, miss, Ordered::<K, u64>::new(fast, false, GUARD), sum, Ordered::bytes);
}

fn main() {
    let secret = RandomState::new();
    let fast = Fast(secret.hash_one(1u64), secret.hash_one(2u64) | 1);
    let mut x = 88_172_645_463_325_252;
    println!("ns for each entry, the median of 15");
    for n in [100, 10_000, 1_000_000] {
        let numbers: Vec<u64> = (0..n as u64).collect();
        let other: Vec<u64> = (0..n as u64).map(|i| i + (1 << 40)).collect();
        compare("Numbers in a row", &numbers, &other, fast);
        let texts: Vec<String> = (0..n).map(|i| format!("{}_{i}", &"some_longer_name"[..random(&mut x) as usize % 16])).collect();
        let other: Vec<String> = texts.iter().map(|t| format!("{t}?")).collect();
        compare("Names of 2 to 22 bytes", &texts, &other, fast);
    }

    // The longest probe with good keys, which the guard has to stay above.
    const FULL: usize = (1 << 20) / 8 * 7;
    let mut longest = 0;
    for _ in 0..40 {
        let mut m = Ordered::<u64, ()>::new(Fast(random(&mut x), random(&mut x) | 1), false, usize::MAX);
        for _ in 0..FULL {
            let k = random(&mut x);
            m.insert(k, ());
        }
        longest = (0..FULL).fold(longest, |l, _| {
            let k = random(&mut x);
            l.max(m.find(&k, m.hash(&k)).1)
        });
    }
    println!("\nlongest probe in 40 full tables of 2^20 places: {longest} groups");

    // An attacker who learned the key looks for numbers that all start in one group of the table.
    let mut bad = Vec::new();
    while bad.len() < 20_000 {
        let k = random(&mut x);
        if fast.hash_one(k) & 0xfff == 0 {
            bad.push(k);
        }
    }
    println!("\n20,000 numbers made to collide, ms to insert them all:");
    for (name, guard) in [("no guard", usize::MAX), ("guarded", GUARD)] {
        let t = time(5, 1, || {
            let mut m = Ordered::new(fast, false, guard);
            bad.iter().for_each(|k| m.insert(*k, ()));
            m.live
        });
        println!("{name}: {:.2}", t / 1e6);
    }
}
