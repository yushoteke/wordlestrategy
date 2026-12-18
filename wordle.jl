"""Load all words from `words.txt`, one word per line."""
function load_words(path::AbstractString = joinpath(@__DIR__, "words.txt"))
    words = String[]
    for line in eachline(path)
        word = strip(line)
        isempty(word) || push!(words, word)
    end
    return words
end

# SCOWL tiers: 70 = allowed guesses, 40 = candidate answers, 80 = larger test tier.
const allowed_words = load_words(joinpath(@__DIR__, "scowl_70.txt"));
const possible_words = load_words(joinpath(@__DIR__, "scowl_40.txt"));
const large_words = load_words(joinpath(@__DIR__, "scowl_80.txt"));

@enum state::UInt8 begin
    inplace = 1
    inword = 2
    notin = 3
end

function guess_pattern(guess_word::String, true_word::String)
    nl = length(guess_word)
    g = collect(guess_word)
    t = collect(true_word)

    # equality_grid[i, j] is true when guess_word[i] == true_word[j]
    equality_grid = [g[i] == t[j] for i in 1:nl, j in 1:nl]
    result = fill(notin, nl)

    # Green pass: exact matches consume all occurrences of that letter
    for i in 1:nl
        if equality_grid[i, i]
            result[i] = inplace
            for k in 1:nl
                equality_grid[i, k] = false
                equality_grid[k, i] = false
            end
        end
    end

    # Yellow pass: misplaced matches consume one occurrence each
    for i in 1:nl
        for j in 1:nl
            if equality_grid[i, j]
                result[i] = inword
                for k in 1:nl
                    equality_grid[i, k] = false
                    equality_grid[k, j] = false
                end
                break
            end
        end
    end

    return (result...,)
end

const patterns = NTuple{5,state}[
    (p...,) for p in Iterators.product(
        (inplace, inword, notin),
        (inplace, inword, notin),
        (inplace, inword, notin),
        (inplace, inword, notin),
        (inplace, inword, notin),
    )
];

function filter_candidates(guesses::Vector{String}, colors::Vector{NTuple{5,state}}, candidates::Vector{String})
    return filter(candidates) do word
        all(i -> guess_pattern(guesses[i], word) == colors[i], eachindex(guesses))
    end
end

function pattern_freq(guess::String, cands::Vector{String})
    freq = zeros(Float64, size(patterns)) 
    for cand in cands 
        colors = guess_pattern(guess,cand)
        freq[colors] += 1
    end
end

"""
    naive_find_optimal_guess(candidates::Vector{String};
                             guess_pool::Vector{String} = allowed_words,
                             memo = Dict(),
                             al_prune_ratio = 0.85,
                             threaded = true)

Given the current state as the list of possible true words `candidates`,
return the guess minimizing the expected number of total guesses needed to
finish the game under optimal play.

The state depends only on the remaining candidate set, not on the history of
guesses that produced it, so the recursion is memoized by candidate set in
`memo`. For a guess, the candidates split into at most 3^5 patterns; each
pattern fixes the next candidate set, and the guess's cost is
`1 + sum_p (|S_p| / |S|) * E(S_p)`.

`guess_pool` is the list of words allowed as guesses; it defaults to all
allowed words, and can be restricted at child states. A guess that produces
only a single pattern over `candidates` (in particular any previously guessed
word) yields no information and is skipped instead of recursing on itself.

Phase 3 prunes guesses at the current state by their average remaining
candidate list length `AL(g) = sum_p (|S_p| / |S|) * |S_p| = sum_p |S_p|^2 / |S|`:
skip a guess `g` if some other guess has
`AL(other) < AL(g) * al_prune_ratio`.
All kept guesses are evaluated with exact recursive sub-state costs.
Bucket construction is parallelized with Julia threads when `threaded=true`
(run with `julia -t auto` to use multiple threads).
"""
function naive_find_optimal_guess(
    candidates::Vector{String};
    guess_pool::Vector{String} = allowed_words,
    memo = Dict{Tuple{Vararg{String}},Tuple{Float64,Union{Nothing,String}}}(),
    al_prune_ratio::Float64 = 0.85,
    threaded::Bool = true,
)
    _, best = naive_optimal_expected(
        candidates, guess_pool, memo, al_prune_ratio, threaded)
    return best
end

function naive_optimal_expected(
    candidates::Vector{String},
    guess_pool::Vector{String},
    memo::Dict{Tuple{Vararg{String}},Tuple{Float64,Union{Nothing,String}}},
    al_prune_ratio::Float64 = 0.85,
    threaded::Bool = true,
)
    key = Tuple(sort(candidates))
    haskey(memo, key) && return memo[key]

    n = length(candidates)
    if n == 0
        memo[key] = (0.0, nothing)
        return memo[key]
    elseif n == 1
        memo[key] = (1.0, candidates[1])
        return memo[key]
    end

    all_inplace = (inplace, inplace, inplace, inplace, inplace)
    best_cost = Inf
    best_guess = nothing

    # Phases 1 & 2: build all (guess, pattern, sub-candidates) buckets.
    # Guesses with a single bucket give no information and are removed; the
    # remaining guesses form the pool passed down to recursive calls.
    all_buckets = Vector{Tuple{String,Dict{NTuple{5,state},Vector{String}}}}(undef, length(guess_pool))
    if threaded && Threads.nthreads() > 1 && length(guess_pool) * n >= 20_000
        Threads.@threads :static for i in eachindex(guess_pool)
            g = guess_pool[i]
            buckets = Dict{NTuple{5,state},Vector{String}}()
            for w in candidates
                p = guess_pattern(g, w)
                push!(get!(buckets, p, String[]), w)
            end
            all_buckets[i] = (g, buckets)
        end
    else
        for i in eachindex(guess_pool)
            g = guess_pool[i]
            buckets = Dict{NTuple{5,state},Vector{String}}()
            for w in candidates
                p = guess_pattern(g, w)
                push!(get!(buckets, p, String[]), w)
            end
            all_buckets[i] = (g, buckets)
        end
    end

    filtered_guess_pool = String[g for (g, buckets) in all_buckets if length(buckets) > 1]
    guess_buckets = Tuple{String,Dict{NTuple{5,state},Vector{String}}}[
        (g, buckets) for (g, buckets) in all_buckets if length(buckets) > 1]

    # Phase 3: compute AL(g) for every guess and prune unpromising guesses.
    al_values = [sum(length(sub)^2 for sub in values(buckets)) / n
                 for (_, buckets) in guess_buckets]
    min_al = isempty(al_values) ? 0.0 : minimum(al_values)

    kept = Tuple{String,Dict{NTuple{5,state},Vector{String}}}[]
    for i in eachindex(guess_buckets)
        min_al < al_values[i] * al_prune_ratio && continue
        push!(kept, guess_buckets[i])
    end

    # Collect unique subs of kept guesses only, and recurse on all of them.
    unique_subs = Dict{Tuple{Vararg{String}},Vector{String}}()
    for (_, buckets) in kept
        for (p, sub) in buckets
            p == all_inplace && continue  # this guess is the answer, 0 more guesses
            unique_subs[Tuple(sort(sub))] = sub
        end
    end

    sub_costs = Dict{Tuple{Vararg{String}},Float64}()
    for (skey, sub) in unique_subs
        sub_cost, _ = naive_optimal_expected(
            sub, filtered_guess_pool, memo, al_prune_ratio, threaded)
        sub_costs[skey] = sub_cost
    end

    for (g, buckets) in kept
        cost = 1.0
        for (p, sub) in buckets
            p == all_inplace && continue  # this guess is the answer, 0 more guesses
            cost += (length(sub) / n) * sub_costs[Tuple(sort(sub))]
        end

        if cost < best_cost
            best_cost = cost
            best_guess = g
        end
    end

    if best_guess === nothing
        best_cost = 1.0
        best_guess = candidates[1]
    end
    memo[key] = (best_cost, best_guess)
    return memo[key]
end

"""
    solver(guesses::Vector{String}, colors::Vector{NTuple{5,Int64}};
           candidates::Vector{String} = possible_words,
           guess_pool::Vector{String} = allowed_words,
           al_prune_ratio::Float64 = 0.85,
           threaded::Bool = true)

Given the guesses already made and their colors, filter `candidates` and return
the next best guess. Colors are encoded per position using the `state` enum:
`1` = green (`inplace`), `2` = yellow (`inword`), `3` = grey (`notin`).
If filtering produces no candidates, retry against the full word list.
"""
function solver(
    guesses::Vector{String},
    colors::Vector{NTuple{5,Int64}};
    candidates::Vector{String} = possible_words,
    guess_pool::Union{Nothing,Vector{String}} = nothing,
    al_prune_ratio::Float64 = 0.85,
    threaded::Bool = true,
)
    length(guesses) == length(colors) ||
        throw(ArgumentError("guesses and colors must have the same length"))

    mapping = (inplace, inword, notin)
    state_colors = NTuple{5,state}[]
    for c in colors
        all(v -> 1 <= v <= 3, c) ||
            throw(ArgumentError("colors must contain only 1 (green), 2 (yellow), 3 (grey)"))
        push!(state_colors, (
            mapping[Int(c[1])],
            mapping[Int(c[2])],
            mapping[Int(c[3])],
            mapping[Int(c[4])],
            mapping[Int(c[5])],
        ))
    end

    remaining = filter_candidates(guesses, state_colors, candidates)
    using_default_pool = guess_pool === nothing
    effective_guess_pool = using_default_pool ? allowed_words : guess_pool
    if isempty(remaining)
        remaining = filter_candidates(guesses, state_colors, allowed_words)
        effective_guess_pool = allowed_words
    end
    isempty(remaining) &&
        throw(ArgumentError("no candidate words match the supplied guesses and colors"))

    memo = Dict{Tuple{Vararg{String}},Tuple{Float64,Union{Nothing,String}}}()
    return naive_find_optimal_guess(
        remaining;
        guess_pool = effective_guess_pool,
        memo = memo,
        al_prune_ratio = al_prune_ratio,
        threaded = threaded,
    )
end

