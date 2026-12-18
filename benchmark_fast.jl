# Benchmark the fast kernel (wordle_fast.jl) against the naive search.
#
# Usage:
#   julia -t auto benchmark_fast.jl
#   julia -t auto benchmark_fast.jl --full
#
# Candidate answers are SCOWL size 40; allowed guesses are SCOWL size 80.
# The medium cases are candidate sets after the fixed first guess "reams".
# The --full case is the full 3,706-word candidate set.
#
# Both implementations get the same candidate set, guess pool, ratio, and
# threaded setting.  Times include each implementation's own pattern-table
# construction.

using Printf

include(joinpath(@__DIR__, "wordle_fast.jl"))

const RATIO = 0.85
const FIRST_GUESS = "reams"
const MEDIUM_PATTERNS = ["YYYXX", "XXYXX", "XYXXX", "XXXXX"]

pattern_string(p::NTuple{5,state}) =
    String([p[i] == inplace ? 'G' : p[i] == inword ? 'Y' : 'X' for i in 1:5])

function build_reams_buckets()
    buckets = Dict{String,Vector{String}}()
    for w in possible_words
        p = pattern_string(guess_pattern(FIRST_GUESS, w))
        push!(get!(buckets, p, String[]), w)
    end
    return buckets
end

function main()
    do_full = "--full" in ARGS

    println("Julia threads: ", Threads.nthreads())
    println("Candidate pool: possible_words (", length(possible_words), " words)")
    println("Guess pool: allowed_words (", length(allowed_words), " words)")

    buckets = build_reams_buckets()

    cases = Tuple{String,Vector{String}}[]
    for pat in MEDIUM_PATTERNS
        push!(cases, (pat, buckets[pat]))
    end
    if do_full
        push!(cases, ("FULL", copy(possible_words)))
    end

    # Warm up both implementations on a small state so JIT compilation is not
    # included in the timed solves.
    tiny = ["aback", "abate", "tares"]
    naive_optimal_expected(
        tiny, allowed_words,
        Dict{Tuple{Vararg{String}},Tuple{Float64,Union{Nothing,String}}}(),
        RATIO, true,
    )
    fast_optimal_expected(tiny, allowed_words, FastMemo(), RATIO, true)

    results = NamedTuple[]
    for (name, cands) in cases
        println("\nRunning ", name, " (n=", length(cands), ") ...")
        flush(stdout)

        memo_fast = FastMemo()
        fast_result = nothing
        t_fast = @elapsed begin
            fast_result = fast_optimal_expected(
                cands, allowed_words, memo_fast, RATIO, true)
        end

        memo_naive =
            Dict{Tuple{Vararg{String}},Tuple{Float64,Union{Nothing,String}}}()
        naive_result = nothing
        t_naive = @elapsed begin
            naive_result = naive_optimal_expected(
                cands, allowed_words, memo_naive, RATIO, true)
        end

        cost_fast, guess_fast = fast_result
        cost_naive, guess_naive = naive_result
        abs_diff = abs(cost_fast - cost_naive)
        guess_match = guess_fast == guess_naive

        push!(results, (
            name = name,
            n = length(cands),
            t_naive = t_naive,
            t_fast = t_fast,
            cost_naive = cost_naive,
            cost_fast = cost_fast,
            guess_naive = guess_naive,
            guess_fast = guess_fast,
            guess_match = guess_match,
            abs_diff = abs_diff,
            memo_naive = length(memo_naive),
            memo_fast = length(memo_fast),
        ))

        @printf("  current: %8.3f s  cost=%.12f  guess=%s  memo=%d\n",
                t_naive, cost_naive, string(guess_naive), length(memo_naive))
        @printf("  fast:    %8.3f s  cost=%.12f  guess=%s  memo=%d\n",
                t_fast, cost_fast, string(guess_fast), length(memo_fast))
        @printf("  speedup=%.2fx  |Δcost|=%.3e  guess_match=%s\n",
                t_naive / t_fast, abs_diff, guess_match)
        flush(stdout)
    end

    println("\nSummary (ratio=", RATIO, ", threaded current vs fast kernel)")
    @printf("%-8s %6s %12s %12s %10s %14s %14s %8s %8s\n",
            "case", "n", "current(s)", "fast(s)", "speedup",
            "current_cost", "fast_cost", "Δcost", "guess?")
    for r in results
        @printf("%-8s %6d %12.3f %12.3f %9.2fx %14.9f %14.9f %8.1e %8s\n",
                r.name, r.n, r.t_naive, r.t_fast, r.t_naive / r.t_fast,
                r.cost_naive, r.cost_fast, r.abs_diff, r.guess_match)
    end

    total_naive = sum(r.t_naive for r in results)
    total_fast = sum(r.t_fast for r in results)
    println("\nTotal solve time: current=", round(total_naive, digits = 3),
            " s, fast=", round(total_fast, digits = 3),
            " s, solve speedup=", round(total_naive / total_fast, digits = 2), "x")
end

main()
