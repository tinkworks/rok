//! Levenshtein distance, the plain row: the usual table, keeping two rows. README.md defines the task.
//!
//! `plain [words|long] [rounds]` prints the checksum; `plain check` compares with a slow reference.

/// The distance, one cell at a time. `prev` and `cur` have at least one cell more than the shorter string has bytes.
fn distance<'a>(a: &[u8], b: &[u8], mut prev: &'a mut [i32], mut cur: &'a mut [i32]) -> i64 {
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    // With the lengths tied together here, the compiler proves every index of the inner loop.
    prev = &mut prev[..short.len() + 1];
    cur = &mut cur[..short.len() + 1];
    for j in 0..prev.len() {
        prev[j] = j as i32;
    }
    for i in 0..long.len() {
        let byte = long[i];
        cur[0] = i as i32 + 1;
        for j in 0..short.len() {
            let replace = prev[j] + (short[j] != byte) as i32;
            cur[j + 1] = replace.min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[short.len()] as i64
}

struct Solver {
    prev: Vec<i32>,
    cur: Vec<i32>,
}

impl Solver {
    fn new(longest: usize) -> Solver {
        Solver { prev: vec![0; longest + 1], cur: vec![0; longest + 1] }
    }

    fn round(&mut self, pairs: &Pairs) -> i64 {
        let mut sum = 0;
        for i in 0..pairs.len() {
            let (a, b) = pairs.get(i);
            sum += (i as i64 + 1) * distance(a, b, &mut self.prev, &mut self.cur);
        }
        sum
    }
}

const WORDS_ROUNDS: i64 = 50;
const LONG_ROUNDS: i64 = 3;
/// The longest first string that `check` tries.
const CHECK_LONGEST: u64 = 200;

// From here on plain.rs, myers.rs and simd.rs are the same: each is one file, so that any harness can compile it.

/// Pair `i` is `text[ends[2 * i]..ends[2 * i + 1]]` and `text[ends[2 * i + 1]..ends[2 * i + 2]]`.
struct Pairs {
    text: Vec<u8>,
    ends: Vec<usize>,
}

impl Pairs {
    fn len(&self) -> usize {
        self.ends.len() / 2
    }

    fn get(&self, i: usize) -> (&[u8], &[u8]) {
        let (start, middle, end) = (self.ends[2 * i], self.ends[2 * i + 1], self.ends[2 * i + 2]);
        (&self.text[start..middle], &self.text[middle..end])
    }

    /// The most bytes that the shorter string of a pair has.
    fn longest(&self) -> usize {
        (0..self.len()).map(|i| self.get(i)).map(|(a, b)| a.len().min(b.len())).max().unwrap_or(0)
    }

    /// `count` pairs. The first string has `least` to `most` letters. The second has too, or, in every other pair, is an edited copy.
    fn generate(count: usize, least: u64, most: u64, letters: u64) -> Pairs {
        let mut random = Random(42);
        let mut text = Vec::new();
        let mut ends = vec![0];
        for i in 0..count {
            let start = text.len();
            for _ in 0..least + random.below(most - least + 1) {
                text.push(random.letter(letters));
            }
            let end = text.len();
            ends.push(end);
            if i % 2 == 0 {
                for _ in 0..least + random.below(most - least + 1) {
                    text.push(random.letter(letters));
                }
            } else {
                for k in start..end {
                    // Of ten letters, one is replaced, one gets a new letter before it and one is left out.
                    let edit = random.below(10);
                    if edit < 2 {
                        text.push(random.letter(letters));
                    }
                    if edit != 0 && edit != 2 {
                        text.push(text[k]);
                    }
                }
            }
            ends.push(text.len());
        }
        Pairs { text: text, ends: ends }
    }
}

/// Park and Miller's generator. It never overflows 64 bits, so a language without wrapping arithmetic gives the same numbers.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0 % n
    }

    fn letter(&mut self, letters: u64) -> u8 {
        (97 + self.below(letters)) as u8
    }
}

/// The definition, with the whole table: slow, and written to be read.
fn reference(a: &[u8], b: &[u8]) -> i64 {
    let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 0..a.len() + 1 {
        for j in 0..b.len() + 1 {
            table[i][j] = if i == 0 {
                j as i64
            } else if j == 0 {
                i as i64
            } else if a[i - 1] == b[j - 1] {
                table[i - 1][j - 1]
            } else {
                1 + table[i - 1][j - 1].min(table[i - 1][j]).min(table[i][j - 1])
            };
        }
    }
    table[a.len()][b.len()]
}

/// Compares with the reference, for first strings of every length up to `CHECK_LONGEST`: each pair alone, then all in one round.
fn check() {
    let mut checked = 0;
    for &letters in [1, 2, 26, 159].iter() {
        for most in 0..CHECK_LONGEST + 1 {
            for &least in [0, most].iter() {
                let pairs = Pairs::generate(16, least, most, letters);
                let mut solver = Solver::new(pairs.longest());
                let mut sum = 0;
                for i in 0..pairs.len() {
                    let (a, b) = pairs.get(i);
                    let one = Pairs { text: [a, b].concat(), ends: vec![0, a.len(), a.len() + b.len()] };
                    let expected = reference(a, b);
                    assert_eq!(solver.round(&one), expected, "{:?} and {:?}", a, b);
                    sum += (i as i64 + 1) * expected;
                    checked += 1;
                }
                assert_eq!(solver.round(&pairs), sum, "{} letters, {} to {} long", letters, least, most);
            }
        }
    }
    println!("{} pairs agree with the reference", checked);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (pairs, rounds) = match args.first().map_or("words", |set| set.as_str()) {
        "words" => (Pairs::generate(8192, 4, 64, 26), WORDS_ROUNDS),
        "long" => (Pairs::generate(32, 1000, 4000, 26), LONG_ROUNDS),
        "check" => return check(),
        _ => panic!("usage: [words|long|check] [rounds]"),
    };
    let rounds = args.get(1).map_or(rounds, |n| n.parse().expect("a number of rounds"));
    let mut solver = Solver::new(pairs.longest());
    let mut sum = 0;
    for _ in 0..rounds {
        sum += solver.round(&pairs);
    }
    println!("{}", sum);
}
