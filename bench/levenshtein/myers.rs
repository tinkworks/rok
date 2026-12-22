//! Levenshtein distance, the bit-parallel row: Myers' algorithm, 64 cells at a time. README.md defines the task.
//!
//! `myers [words|long] [rounds]` prints the checksum; `myers check` compares with a slow reference.

/// For each byte, the positions in 64 bytes of the pattern that hold it, as bits.
type Positions = [u64; 256];

/// The distance for a pattern of 1 to 64 bytes. `positions` is all zeros, and is again on return.
fn one_block(pattern: &[u8], text: &[u8], positions: &mut Positions) -> i64 {
    for (j, &byte) in pattern.iter().enumerate() {
        positions[byte as usize] |= 1 << j;
    }
    let last = pattern.len() - 1;
    // Bit `j` says that the cell below row `j` of this column is one more (`up`) or one less (`down`) than the one above it.
    let (mut up, mut down) = (!0u64, 0u64);
    let mut score = pattern.len() as u64;
    for &byte in text {
        let equal = positions[byte as usize];
        let diagonal = ((equal & up).wrapping_add(up) ^ up) | equal | down;
        // The same for each row's cell against the one to its left.
        let right_up = down | !(diagonal | up);
        let right_down = up & diagonal;
        score = score + (right_up >> last & 1) - (right_down >> last & 1);
        let right_up = right_up << 1 | 1;
        up = right_down << 1 | !(diagonal | right_up);
        down = right_up & diagonal;
    }
    for &byte in pattern {
        positions[byte as usize] = 0;
    }
    score as i64
}

/// The same for a longer pattern: a column is a row of blocks, and each hands its last row's change to the next.
fn blocks(pattern: &[u8], text: &[u8], positions: &mut [Positions], columns: &mut [(u64, u64)]) -> i64 {
    let count = (pattern.len() + 63) / 64;
    let (positions, columns) = (&mut positions[..count], &mut columns[..count]);
    for (j, &byte) in pattern.iter().enumerate() {
        positions[j / 64][byte as usize] |= 1 << (j % 64);
    }
    for column in columns.iter_mut() {
        *column = (!0, 0);
    }
    let last = (pattern.len() - 1) % 64;
    let mut score = pattern.len() as u64;
    for &byte in text {
        // The row above the first grows by one with every byte of the text.
        let (mut carry_up, mut carry_down) = (1, 0);
        let (mut last_up, mut last_down) = (0, 0);
        for (positions, column) in positions.iter().zip(columns.iter_mut()) {
            let (up, down) = *column;
            let equal = positions[byte as usize];
            let vertical = equal | down;
            let equal = equal | carry_down;
            let diagonal = ((equal & up).wrapping_add(up) ^ up) | equal;
            let right_up = down | !(diagonal | up);
            let right_down = up & diagonal;
            last_up = right_up;
            last_down = right_down;
            let shifted_up = right_up << 1 | carry_up;
            let shifted_down = right_down << 1 | carry_down;
            carry_up = right_up >> 63;
            carry_down = right_down >> 63;
            *column = (shifted_down | !(vertical | shifted_up), shifted_up & vertical);
        }
        score = score + (last_up >> last & 1) - (last_down >> last & 1);
    }
    for (j, &byte) in pattern.iter().enumerate() {
        positions[j / 64][byte as usize] = 0;
    }
    score as i64
}

struct Solver {
    positions: Vec<Positions>,
    columns: Vec<(u64, u64)>,
}

impl Solver {
    fn new(longest: usize) -> Solver {
        let blocks = longest / 64 + 1;
        Solver { positions: vec![[0; 256]; blocks], columns: vec![(0, 0); blocks] }
    }

    fn distance(&mut self, a: &[u8], b: &[u8]) -> i64 {
        let (pattern, text) = if a.len() < b.len() { (a, b) } else { (b, a) };
        if pattern.is_empty() {
            text.len() as i64
        } else if pattern.len() <= 64 {
            one_block(pattern, text, &mut self.positions[0])
        } else {
            blocks(pattern, text, &mut self.positions, &mut self.columns)
        }
    }

    fn round(&mut self, pairs: &Pairs) -> i64 {
        let mut sum = 0;
        for i in 0..pairs.len() {
            let (a, b) = pairs.get(i);
            sum += (i as i64 + 1) * self.distance(a, b);
        }
        sum
    }
}

const WORDS_ROUNDS: i64 = 500;
const LONG_ROUNDS: i64 = 100;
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
