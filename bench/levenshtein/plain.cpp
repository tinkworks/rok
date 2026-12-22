// Levenshtein distance, the plain row: the usual table, keeping two rows. README.md defines the task.
//
// `plain [words|long] [rounds]` prints the checksum; `plain check` compares with a slow reference.

// Up to "The row" plain.cpp, myers.cpp and simd.cpp are the same: each is one file, so that any harness can compile it.
#include <algorithm>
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

// The distance, one cell at a time. `prev` and `cur` have at least one cell more than the shorter string has bytes.
static int64_t distance(Bytes a, Bytes b, int32_t *prev, int32_t *cur) {
    if (a.len >= b.len) std::swap(a, b);
    for (size_t j = 0; j <= a.len; j++) prev[j] = (int32_t)j;
    for (size_t i = 0; i < b.len; i++) {
        uint8_t byte = b.data[i];
        cur[0] = (int32_t)i + 1;
        for (size_t j = 0; j < a.len; j++) {
            int32_t replace = prev[j] + (a.data[j] != byte);
            cur[j + 1] = std::min(std::min(replace, prev[j + 1] + 1), cur[j] + 1);
        }
        std::swap(prev, cur);
    }
    return prev[a.len];
}

struct Solver {
    std::vector<int32_t> prev, cur;

    explicit Solver(size_t longest) : prev(longest + 1), cur(longest + 1) {}

    int64_t round(const Pairs &pairs) {
        int64_t sum = 0;
        for (size_t i = 0; i < pairs.len(); i++) sum += (int64_t)(i + 1) * distance(pairs.a(i), pairs.b(i), prev.data(), cur.data());
        return sum;
    }
};

int main(int argc, char **argv) { return run<Solver>(argc, argv, 50, 3, 200); }
