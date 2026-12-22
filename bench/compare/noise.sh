#!/usr/bin/env bash
# How much one command's numbers move between runs of the same build: its time, the instructions it executes and the
# bytes it allocates. For choosing what a check against slowdowns in CI may rest on (README.md in this folder).
#
#   bench/compare/noise.sh RUNS COMMAND [ARGS...]
#
# Prints a line for each run and then, for each measure, the median, the lowest, the highest and the range between them
# as a share of the median. Instructions and allocations come from Valgrind (Cachegrind and DHAT), which runs the
# command about 50 times slower and one thread at a time; without Valgrind, as on macOS, those columns say
# "not installed". Time is the whole process, from Perl's clock.
#
# Exit codes: 0 every run worked, 1 a run failed (its output is shown) or a measure of it couldn't be read, 2 a wrong
# command line, 4 no such command or no perl.
set -euo pipefail

if [[ $# -lt 2 || ! $1 =~ ^[1-9][0-9]*$ ]]; then
    echo "usage: $0 RUNS COMMAND [ARGS...]" >&2
    exit 2
fi
runs=$1
shift
if ! command -v "$1" >/dev/null; then
    echo "$0: no command $1" >&2
    exit 4
fi
if ! command -v perl >/dev/null; then
    echo "$0: no perl, which times the runs" >&2
    exit 4
fi
valgrind=$(command -v valgrind || true)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

# Runs the command once with what is in front of it, and stops everything if it fails.
attempt() {
    # Emptied, so that what the last run left there is never read as this one's.
    : >"$scratch/report"
    if ! "$@" >"$scratch/out" 2>"$scratch/err"; then
        echo "$0: failed: $*" >&2
        tail -n 20 "$scratch/err" "$scratch/report" >&2
        exit 1
    fi
}

# The number after a label in Valgrind's report, without its commas.
number() {
    sed -n "s/.*$1 *\([0-9][0-9,]*\).*/\1/p" "$scratch/report" | head -n 1 | tr -d ,
}

# Stops everything if what was read for a measure of a run is no number: it was not taken, and is not 0.
taken() {
    if ! [[ $3 =~ ^[0-9]+(\.[0-9]+)?$ ]]; then
        echo "$0: run $1: no $2 was read, but \"$3\"" >&2
        tail -n 20 "$scratch/report" >&2
        exit 1
    fi
}

names=(run ms instructions allocated_bytes)
(
    IFS=$'\t'
    echo "${names[*]}"
)
for ((n = 1; n <= runs; n++)); do
    # The time and Valgrind's reports go to a file of their own: the command writes what it likes to its outputs.
    attempt perl -MTime::HiRes=time -e '
        $file = shift; $t = time; $s = system { $ARGV[0] } @ARGV; $t = time - $t;
        open($f, ">", $file) && printf($f "%.3f\n", $t * 1e3) && close($f) or die "$file: $!\n";
        exit($s ? 1 : 0)' "$scratch/report" "$@"
    ms=$(cat "$scratch/report")
    taken "$n" ms "$ms"
    instructions="not installed"
    allocated="not installed"
    if [[ -n $valgrind ]]; then
        attempt "$valgrind" --tool=cachegrind --cache-sim=no --cachegrind-out-file=/dev/null --log-file="$scratch/report" "$@"
        instructions=$(number "I *refs:")
        taken "$n" instructions "$instructions"
        attempt "$valgrind" --tool=dhat --dhat-out-file=/dev/null --log-file="$scratch/report" "$@"
        allocated=$(number "Total:")
        taken "$n" allocated_bytes "$allocated"
    fi
    printf '%s\t%s\t%s\t%s\n' "$n" "$ms" "$instructions" "$allocated"
done | tee "$scratch/runs"

echo
printf 'measure\tmedian\tlowest\thighest\trange\n'
for column in 2 3 4; do
    name=${names[column - 1]}
    values=$(cut -f "$column" "$scratch/runs" | sort -g)
    if [[ $values == *"not installed"* ]]; then
        printf '%s\tnot installed\n' "$name"
        continue
    fi
    echo "$values" | awk -v name="$name" '
        { v[NR] = $1 }
        END {
            m = (NR % 2) ? v[(NR + 1) / 2] : (v[NR / 2] + v[NR / 2 + 1]) / 2
            printf "%s\t%.6g\t%.6g\t%.6g\t%.2f%%\n", name, m, v[1], v[NR], (m > 0 ? (v[NR] - v[1]) / m * 100 : 0)
        }'
done
