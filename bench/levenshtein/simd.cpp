// Levenshtein distance, the SIMD row: Myers' algorithm for eight pairs at once. README.md defines the task.
//
// `simd [words] [rounds]` prints the checksum; `simd check` compares with a slow reference.

// Up to "The row" plain.cpp, myers.cpp and simd.cpp are the same: each is one file, so that any harness can compile it.
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <utility>
#include <vector>

// Park and Miller's generator. It never overflows 64 bits, so a language without wrapping arithmetic gives the same numbers.
struct Random {
    uint64_t state = 42;

    uint64_t below(uint64_t n) {
        state = state * 48271 % 2147483647;
        return state % n;
    }

    uint8_t letter(uint64_t letters) { return (uint8_t)(97 + below(letters)); }
};

struct Bytes {
    const uint8_t *data;
    size_t len;
};

// Pair `i` is the bytes from `ends[2 * i]` to `ends[2 * i + 1]`, and from there to `ends[2 * i + 2]`.
struct Pairs {
    std::vector<uint8_t> text;
    std::vector<size_t> ends = {0};

    size_t len() const { return ends.size() / 2; }
    Bytes string(size_t k) const { return {text.data() + ends[k], ends[k + 1] - ends[k]}; }
    Bytes a(size_t i) const { return string(2 * i); }
    Bytes b(size_t i) const { return string(2 * i + 1); }

    // The most bytes that the shorter string of a pair has.
    size_t longest() const {
        size_t longest = 0;
        for (size_t i = 0; i < len(); i++) longest = std::max(longest, std::min(a(i).len, b(i).len));
        return longest;
    }

    // `count` pairs. The first string has `least` to `most` letters. The second has too, or, in every other pair, is an edited copy.
    static Pairs generate(size_t count, uint64_t least, uint64_t most, uint64_t letters) {
        Random random;
        Pairs pairs;
        std::vector<uint8_t> &text = pairs.text;
        for (size_t i = 0; i < count; i++) {
            size_t start = text.size();
            for (uint64_t k = least + random.below(most - least + 1); k > 0; k--) text.push_back(random.letter(letters));
            size_t end = text.size();
            pairs.ends.push_back(end);
            if (i % 2 == 0) {
                for (uint64_t k = least + random.below(most - least + 1); k > 0; k--) text.push_back(random.letter(letters));
            } else {
                for (size_t k = start; k < end; k++) {
                    // Of ten letters, one is replaced, one gets a new letter before it and one is left out.
                    uint64_t edit = random.below(10);
                    if (edit < 2) text.push_back(random.letter(letters));
                    if (edit != 0 && edit != 2) {
                        uint8_t same = text[k];
                        text.push_back(same);
                    }
                }
            }
            pairs.ends.push_back(text.size());
        }
        return pairs;
    }
};

// The definition, with the whole table: slow, and written to be read.
static int64_t reference(Bytes a, Bytes b) {
    std::vector<std::vector<int64_t>> table(a.len + 1, std::vector<int64_t>(b.len + 1));
    for (size_t i = 0; i <= a.len; i++) {
        for (size_t j = 0; j <= b.len; j++) {
            if (i == 0) {
                table[i][j] = (int64_t)j;
            } else if (j == 0) {
                table[i][j] = (int64_t)i;
            } else if (a.data[i - 1] == b.data[j - 1]) {
                table[i][j] = table[i - 1][j - 1];
            } else {
                table[i][j] = 1 + std::min({table[i - 1][j - 1], table[i - 1][j], table[i][j - 1]});
            }
        }
    }
    return table[a.len][b.len];
}

// Compares with the reference, for first strings of every length up to `longest`: each pair alone, then all in one round.
template <typename Solver> static int check(uint64_t longest) {
    int checked = 0;
    for (uint64_t letters : {1, 2, 26, 159}) {
        for (uint64_t most = 0; most <= longest; most++) {
            for (uint64_t least : {(uint64_t)0, most}) {
                Pairs pairs = Pairs::generate(16, least, most, letters);
                Solver solver(pairs.longest());
                int64_t sum = 0;
                bool same = true;
                for (size_t i = 0; i < pairs.len(); i++) {
                    Bytes a = pairs.a(i), b = pairs.b(i);
                    Pairs one;
                    one.text.assign(a.data, a.data + a.len + b.len);
                    one.ends = {0, a.len, a.len + b.len};
                    int64_t expected = reference(a, b);
                    same = same && solver.round(one) == expected;
                    sum += (int64_t)(i + 1) * expected;
                    checked++;
                }
                if (!same || solver.round(pairs) != sum) {
                    fprintf(stderr, "wrong for %d letters, %d to %d long\n", (int)letters, (int)least, (int)most);
                    return 1;
                }
            }
        }
    }
    printf("%d pairs agree with the reference\n", checked);
    return 0;
}

template <typename Solver> static int run(int argc, char **argv, int64_t words_rounds, int64_t long_rounds, uint64_t check_longest) {
    const char *set = argc > 1 ? argv[1] : "words";
    if (strcmp(set, "check") == 0) return check<Solver>(check_longest);
    bool words = strcmp(set, "words") == 0;
    if (!words && strcmp(set, "long") != 0) {
        fprintf(stderr, "usage: [words|long|check] [rounds]\n");
        return 2;
    }
    Pairs pairs = words ? Pairs::generate(8192, 4, 64, 26) : Pairs::generate(32, 1000, 4000, 26);
    int64_t rounds = argc > 2 ? atoll(argv[2]) : words ? words_rounds : long_rounds;
    Solver solver(pairs.longest());
    int64_t sum = 0;
    for (int64_t r = 0; r < rounds; r++) sum += solver.round(pairs);
    printf("%lld\n", (long long)sum);
    return 0;
}

// The row.

const size_t LANES = 8;
// One value for each pair, as a vector of clang's: written as loops over arrays, clang left the work on scalars.
typedef uint64_t Lanes __attribute__((vector_size(LANES * sizeof(uint64_t))));

// For each byte, the positions in the pattern that hold it, as bits.
struct Positions {
    uint64_t of[256] = {};
};

struct Pair {
    Bytes pattern, text;
};

// The distances of up to eight pairs whose patterns have 1 to 64 bytes. `positions` is all zeros, and is again on return.
static Lanes distances(const Pair *pairs, size_t count, Positions *positions, std::vector<std::array<uint8_t, LANES>> &columns) {
    Lanes last = {}, score = {}, length = {};
    size_t longest = 0;
    for (size_t lane = 0; lane < count; lane++) longest = std::max(longest, pairs[lane].text.len);
    // The texts side by side: `columns[i]` holds byte `i` of each. After a text's end its lane goes on, but no longer counts.
    columns.clear();
    columns.resize(longest);
    for (size_t lane = 0; lane < count; lane++) {
        auto [pattern, text] = pairs[lane];
        for (size_t j = 0; j < pattern.len; j++) positions[lane].of[pattern.data[j]] |= (uint64_t)1 << j;
        for (size_t i = 0; i < text.len; i++) columns[i][lane] = text.data[i];
        last[lane] = pattern.len - 1;
        score[lane] = pattern.len;
        length[lane] = text.len;
    }
    Lanes up = ~Lanes{}, down = {};
    for (size_t i = 0; i < longest; i++) {
        Lanes equal;
        for (size_t lane = 0; lane < LANES; lane++) equal[lane] = positions[lane].of[columns[i][lane]];
        Lanes counts = (Lanes)(i < length) & 1;
        Lanes diagonal = (((equal & up) + up) ^ up) | equal | down;
        Lanes right_up = down | ~(diagonal | up);
        Lanes right_down = up & diagonal;
        score += (right_up >> last & counts) - (right_down >> last & counts);
        right_up = right_up << 1 | 1;
        up = right_down << 1 | ~(diagonal | right_up);
        down = right_up & diagonal;
    }
    for (size_t lane = 0; lane < count; lane++) {
        Bytes pattern = pairs[lane].pattern;
        for (size_t j = 0; j < pattern.len; j++) positions[lane].of[pattern.data[j]] = 0;
    }
    return score;
}

struct Solver {
    std::array<Positions, LANES> positions;
    std::vector<std::array<uint8_t, LANES>> columns;
    // The pairs, by the length of their text.
    std::vector<size_t> order;

    explicit Solver(size_t longest) {
        if (longest > 64) {
            fprintf(stderr, "this row has patterns of at most 64 bytes\n");
            exit(2);
        }
    }

    int64_t round(const Pairs &pairs) {
        // A counting sort, so that eight texts of about the same length run together. The longest lengths share a place.
        auto place = [&](size_t i) { return std::min(std::max(pairs.a(i).len, pairs.b(i).len), (size_t)255); };
        size_t starts[257] = {};
        for (size_t i = 0; i < pairs.len(); i++) starts[place(i) + 1]++;
        for (size_t length = 0; length < 256; length++) starts[length + 1] += starts[length];
        order.resize(pairs.len());
        for (size_t i = 0; i < pairs.len(); i++) order[starts[place(i)]++] = i;

        int64_t sum = 0;
        Pair group[LANES] = {};
        int64_t numbers[LANES] = {};
        size_t full = 0;
        auto finish = [&] {
            Lanes found = distances(group, full, positions.data(), columns);
            for (size_t lane = 0; lane < full; lane++) sum += numbers[lane] * (int64_t)found[lane];
            full = 0;
        };
        for (size_t i : order) {
            Bytes pattern = pairs.a(i), text = pairs.b(i);
            if (pattern.len >= text.len) std::swap(pattern, text);
            if (pattern.len == 0) {
                sum += (int64_t)(i + 1) * (int64_t)text.len;
                continue;
            }
            group[full] = {pattern, text};
            numbers[full++] = (int64_t)(i + 1);
            if (full == LANES) finish();
        }
        finish();
        return sum;
    }
};

int main(int argc, char **argv) { return run<Solver>(argc, argv, 1000, 0, 64); }
