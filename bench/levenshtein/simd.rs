//! Levenshtein distance, the SIMD row: Myers' algorithm for eight pairs at once. README.md defines the task.
//!
//! `simd [words] [rounds]` prints the checksum; `simd check` compares with a slow reference.

const LANES: usize = 8;
/// One value for each pair. The loops over it are what the compiler turns into vector instructions.
type Lanes = [u64; LANES];
/// For each byte, the positions in the pattern that hold it, as bits.
type Positions = [u64; 256];

/// The distances of up to eight pairs whose patterns have 1 to 64 bytes. `positions` is all zeros, and is again on return.
fn distances(pairs: &[(&[u8], &[u8])], positions: &mut [Positions; LANES], columns: &mut Vec<[u8; LANES]>) -> Lanes {
    let (mut last, mut score, mut length) = ([0; LANES], [0; LANES], [0; LANES]);
    let longest = pairs.iter().map(|&(_, text)| text.len()).max().unwrap_or(0);
    // The texts side by side: `columns[i]` holds byte `i` of each. After a text's end its lane goes on, but no longer counts.
    columns.clear();
    columns.resize(longest, [0; LANES]);
    for (lane, &(pattern, text)) in pairs.iter().enumerate() {
        for (j, &byte) in pattern.iter().enumerate() {
            positions[lane][byte as usize] |= 1 << j;
        }
        for (column, &byte) in columns.iter_mut().zip(text) {
            column[lane] = byte;
        }
        last[lane] = pattern.len() as u64 - 1;
        score[lane] = pattern.len() as u64;
        length[lane] = text.len() as u64;
    }
    let (mut up, mut down) = ([!0u64; LANES], [0u64; LANES]);
    for (i, column) in columns.iter().enumerate() {
        let mut equal = [0; LANES];
        for lane in 0..LANES {
            equal[lane] = positions[lane][column[lane] as usize];
        }
        for lane in 0..LANES {
            let counts = ((i as u64) < length[lane]) as u64;
            let diagonal = ((equal[lane] & up[lane]).wrapping_add(up[lane]) ^ up[lane]) | equal[lane] | down[lane];
            let right_up = down[lane] | !(diagonal | up[lane]);
            let right_down = up[lane] & diagonal;
            // `last` is below 64 already; the mask tells the compiler so.
            let change = (right_up >> (last[lane] & 63) & counts).wrapping_sub(right_down >> (last[lane] & 63) & counts);
            score[lane] = score[lane].wrapping_add(change);
            let right_up = right_up << 1 | 1;
            up[lane] = right_down << 1 | !(diagonal | right_up);
            down[lane] = right_up & diagonal;
        }
    }
    for (lane, &(pattern, _)) in pairs.iter().enumerate() {
        for &byte in pattern {
            positions[lane][byte as usize] = 0;
        }
    }
    score
}

struct Solver {
    positions: [Positions; LANES],
    columns: Vec<[u8; LANES]>,
    /// The pairs, by the length of their text.
    order: Vec<usize>,
}

impl Solver {
    fn new(longest: usize) -> Solver {
        assert!(longest <= 64, "this row has patterns of at most 64 bytes");
        Solver { positions: [[0; 256]; LANES], columns: Vec::new(), order: Vec::new() }
    }

    fn round(&mut self, pairs: &Pairs) -> i64 {
        // A counting sort, so that eight texts of about the same length run together. The longest lengths share a place.
        let place = |i: usize| pairs.get(i).0.len().max(pairs.get(i).1.len()).min(255);
        let mut starts = [0; 257];
        for i in 0..pairs.len() {
            starts[place(i) + 1] += 1;
        }
        for length in 0..256 {
            starts[length + 1] += starts[length];
        }
        self.order.resize(pairs.len(), 0);
        for i in 0..pairs.len() {
            self.order[starts[place(i)]] = i;
            starts[place(i)] += 1;
        }

        let mut sum = 0;
        let mut group: [(&[u8], &[u8]); LANES] = [(&[], &[]); LANES];
        let mut numbers = [0; LANES];
        let mut full = 0;
        for &i in &self.order {
            let (a, b) = pairs.get(i);
            let (pattern, text) = if a.len() < b.len() { (a, b) } else { (b, a) };
            if pattern.is_empty() {
                sum += (i as i64 + 1) * text.len() as i64;
                continue;
            }
            group[full] = (pattern, text);
            numbers[full] = i as i64 + 1;
            full += 1;
            if full == LANES {
                sum += weigh(&numbers, &distances(&group, &mut self.positions, &mut self.columns));
                full = 0;
            }
        }
        sum + weigh(&numbers[..full], &distances(&group[..full], &mut self.positions, &mut self.columns))
    }
}

fn weigh(numbers: &[i64], distances: &Lanes) -> i64 {
    numbers.iter().zip(distances).map(|(number, &distance)| number * distance as i64).sum()
}

const WORDS_ROUNDS: i64 = 1000;
/// The longest first string that `check` tries: the shorter string has at most 64 bytes.
const CHECK_LONGEST: u64 = 64;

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
        "check" => return check(),
        _ => panic!("usage: [words|check] [rounds]"),
    };
    let rounds = args.get(1).map_or(rounds, |n| n.parse().expect("a number of rounds"));
    let mut solver = Solver::new(pairs.longest());
    let mut sum = 0;
    for _ in 0..rounds {
        sum += solver.round(&pairs);
    }
    println!("{}", sum);
}
