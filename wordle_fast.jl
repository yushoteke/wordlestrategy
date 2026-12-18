# Fast expected-guesses search for Wordle.
#
# This file is intentionally separate from wordle.jl so the existing solver
# remains untouched.  It implements the same AL-pruned recursion as
# `naive_optimal_expected`, but uses:
#   * a precomputed UInt8 pattern matrix over the input word pool,
#   * integer word/candidate indices instead of repeated string patterns,
#   * a valid branch-and-bound lower bound (E(S) >= 2 - 1/k),
#   * closed forms for the 1-, 2-, and 3-candidate endgames.
#
# The fast path is exact with respect to the supplied guess pool and pruning
# ratio: for the same ratio and distinct candidate words it evaluates the same
# retained guesses and returns the same expected cost as naive_optimal_expected.
# The main speedup is that pattern lookup is O(1) and subproblems are not
# evaluated once the lower bound proves they cannot beat the incumbent.
# Equal-cost guesses can be reported in a different order (floating-point
# summation order / deterministic endgame ties).
#
# Public API:
#   fast_optimal_expected(candidates, guess_pool, memo, al_prune_ratio=0.85)
#   fast_find_optimal_guess(candidates; guess_pool=allowed_words, ...)
#
# `memo` is a Dict{Vector{Int32},Tuple{Float64,Int32}} owned by this solver.
# It may be reused across calls that use the same guess pool and prune ratio.

if !isdefined(@__MODULE__, :guess_pattern)
    include(joinpath(@__DIR__, "wordle.jl"))
end

const FastMemo = Dict{Vector{Int32},Tuple{Float64,Int32}}

struct FastPatternTable
    P::Matrix{UInt8}                    # P[candidate_id, guess_id]
    guess_words::Vector{String}
    cand_words::Vector{String}
    guess_index::Dict{String,Int32}
    cand_index::Dict{String,Int32}
    cand_to_guess::Vector{Int32}        # answer ID -> guess ID (0 if absent)
end

@inline function word_bytes(w::String)
    return (codeunit(w, 1), codeunit(w, 2), codeunit(w, 3),
            codeunit(w, 4), codeunit(w, 5))
end

# Same Wordle scoring convention as guess_pattern, encoded in base 3 with
# green = 0, yellow = 1, grey = 2.  All-green is therefore code 0.
@inline function fast_pattern_code(gb::NTuple{5,UInt8}, ab::NTuple{5,UInt8})
    yellow_mask = 0x00
    code = 0
    place = 1
    @inbounds for i in 1:5
        gi = gb[i]
        if gi == ab[i]
            d = 0
        else
            total = 0
            consumed_green = 0
            @inbounds for j in 1:5
                if ab[j] == gi
                    total += 1
                    if gb[j] == gi
                        consumed_green += 1
                    end
                end
            end
            consumed_yellow = 0
            @inbounds for j in 1:i-1
                if (yellow_mask & (0x01 << (j - 1))) != 0 && gb[j] == gi
                    consumed_yellow += 1
                end
            end
            if total - consumed_green - consumed_yellow > 0
                d = 1
                yellow_mask |= (0x01 << (i - 1))
            else
                d = 2
            end
        end
        code += d * place
        place *= 3
    end
    return UInt8(code)
end

function build_pattern_table(
    guess_words::Vector{String},
    cand_words::Vector{String};
    threaded::Bool = true,
)
    guess_bytes = [word_bytes(w) for w in guess_words]
    cand_bytes = [word_bytes(w) for w in cand_words]
    G = length(guess_bytes)
    A = length(cand_bytes)
    P = Matrix{UInt8}(undef, A, G)
    if threaded && Threads.nthreads() > 1 && G * A >= 20_000
        Threads.@threads :static for g in 1:G
            gb = guess_bytes[g]
            @inbounds for a in 1:A
                P[a, g] = fast_pattern_code(gb, cand_bytes[a])
            end
        end
    else
        @inbounds for g in 1:G
            gb = guess_bytes[g]
            for a in 1:A
                P[a, g] = fast_pattern_code(gb, cand_bytes[a])
            end
        end
    end
    guess_index = Dict{String,Int32}(w => Int32(i) for (i, w) in enumerate(guess_words))
    cand_index = Dict{String,Int32}(w => Int32(i) for (i, w) in enumerate(cand_words))
    cand_to_guess = Int32[get(guess_index, w, Int32(0)) for w in cand_words]
    return FastPatternTable(
        P,
        guess_words,
        cand_words,
        guess_index,
        cand_index,
        cand_to_guess,
    )
end

function fast_get_table(
    guess_pool::Vector{String},
    candidates::Vector{String};
    threaded::Bool = true,
)
    return build_pattern_table(unique(guess_pool), unique(candidates);
                               threaded = threaded)
end

@inline function decode_guess(ref::Int32, table::FastPatternTable)
    ref > 0 && return table.guess_words[Int(ref)]
    ref < 0 && return table.cand_words[Int(-ref)]
    return nothing
end

# Closed-form endgames.  These are only used when every candidate word is in
# the guess pool, which is the normal solver situation.
@inline function endgame_2(cids::Vector{Int32}, table::FastPatternTable,
                           cand_rank::Vector{Int32})
    # Both candidates are in the pool.  A candidate guess costs 1.5; a
    # non-candidate distinguishing guess costs 2.  Prefer the first candidate
    # in the original pool order, matching the existing solver's tie-breaking.
    best_c = cids[1]
    for c in cids
        if cand_rank[c] < cand_rank[best_c]
            best_c = c
        end
    end
    return (1.5, -best_c)
end

@inline function endgame_3(cids::Vector{Int32}, table::FastPatternTable,
                           cand_rank::Vector{Int32})
    c1, c2, c3 = cids[1], cids[2], cids[3]
    best_ref = Int32(0)
    best_rank = typemax(Int32)
    # A candidate guess that distinguishes the other two gives 5/3.
    for (i, c) in enumerate(cids)
        if i == 1
            o1, o2 = c2, c3
        elseif i == 2
            o1, o2 = c1, c3
        else
            o1, o2 = c1, c2
        end
        gid = table.cand_to_guess[c]
        gid == 0 && continue
        p1 = table.P[o1, gid]
        p2 = table.P[o2, gid]
        if p1 != p2
            r = cand_rank[c]
            if r < best_rank
                best_rank = r
                best_ref = -c
            end
        end
    end
    if best_ref != 0
        return (5.0 / 3.0, best_ref)
    end
    # No splitting candidate: cost is 2.0.  Pick the first candidate in the
    # original pool order.
    best_c = cids[1]
    for c in cids
        if cand_rank[c] < cand_rank[best_c]
            best_c = c
        end
    end
    return (2.0, -best_c)
end

function _fast_opt(
    cand_ids::Vector{Int32},
    pool_ids::Vector{Int32},
    table::FastPatternTable,
    memo::FastMemo,
    ratio::Float64,
    cand_rank::Vector{Int32},
    all_cands_in_pool::Bool,
)
    key = cand_ids
    cached = get(memo, key, nothing)
    cached !== nothing && return cached

    n = length(cand_ids)
    if n == 0
        memo[key] = (0.0, Int32(0))
        return memo[key]
    elseif n == 1
        memo[key] = (1.0, -cand_ids[1])
        return memo[key]
    end

    if all_cands_in_pool && n == 2
        val = endgame_2(cand_ids, table, cand_rank)
        memo[key] = val
        return val
    elseif all_cands_in_pool && n == 3
        val = endgame_3(cand_ids, table, cand_rank)
        memo[key] = val
        return val
    end

    m = length(pool_ids)
    if m == 0
        # The old implementation falls back to candidates[1] when no guess is
        # available.  This is only hit with a deliberately empty pool.
        memo[key] = (1.0, -cand_ids[1])
        return memo[key]
    end

    sumsqs = Vector{Int}(undef, m)
    nbuckets = Vector{Int}(undef, m)
    has_green = Vector{Bool}(undef, m)
    counts = zeros(Int, 243)

    informative = Int32[]
    min_al = Inf
    for j in 1:m
        gid = pool_ids[j]
        fill!(counts, 0)
        b = 0
        ss = 0
        @inbounds for cid in cand_ids
            code = Int(table.P[cid, gid]) + 1
            c = counts[code]
            if c == 0
                b += 1
            end
            ss += 2 * c + 1
            counts[code] = c + 1
        end
        sumsqs[j] = ss
        nbuckets[j] = b
        has_green[j] = counts[1] > 0
        if b > 1
            push!(informative, Int32(j))
            al = ss / n
            if al < min_al
                min_al = al
            end
        end
    end

    if isempty(informative)
        memo[key] = (1.0, -cand_ids[1])
        return memo[key]
    end

    filtered_pool = Int32[pool_ids[j] for j in informative]

    kept = Int32[]
    for j in informative
        al = sumsqs[j] / n
        if !(min_al < al * ratio)
            push!(kept, j)
        end
    end

    if isempty(kept)
        memo[key] = (1.0, -cand_ids[1])
        return memo[key]
    end

    lb0 = Vector{Float64}(undef, m)
    for j in kept
        delta = has_green[j] ? 1 : 0
        lb0[j] = 1.0 + (2 * n - nbuckets[j] - delta) / n
    end
    sort!(kept, by = j -> (lb0[j], j))

    # Reusable bucket storage for guesses at this state.
    buckets = [Int32[] for _ in 1:243]
    used = Int[]


    best_cost = Inf
    best_ref = Int32(0)
    best_orig = typemax(Int32)

    for j in kept
        if lb0[j] > best_cost + 1e-12
            continue
        end

        gid = pool_ids[j]
        empty!(used)
        @inbounds for cid in cand_ids
            code = Int(table.P[cid, gid]) + 1
            if isempty(buckets[code])
                push!(used, code)
            end
            push!(buckets[code], cid)
        end

        allgreen = isempty(buckets[1]) ? 0 : length(buckets[1])
        non_green_count = n - allgreen
        non_green_buckets = length(used) - (allgreen > 0 ? 1 : 0)
        remaining_lb = (2 * non_green_count - non_green_buckets) / n
        partial = 1.0

        # Largest buckets first, so a guess that cannot win is aborted earlier.
        sort!(used, by = code -> -length(buckets[code]))

        aborted = false
        for code in used
            if code == 1
                continue
            end
            if partial + remaining_lb > best_cost + 1e-12
                aborted = true
                break
            end
            k = length(buckets[code])
            blb = (k / n) * (2.0 - 1.0 / k)
            # The recursive key must own its candidate vector: the parent
            # reuses/clears its bucket arrays after this call returns.
            sub = copy(buckets[code])
            sub_cost, _ = _fast_opt(
                sub, filtered_pool, table, memo, ratio, cand_rank,
                all_cands_in_pool,
            )
            partial += (k / n) * sub_cost
            remaining_lb -= blb
            if partial + remaining_lb > best_cost + 1e-12
                aborted = true
                break
            end
        end

        for code in used
            empty!(buckets[code])
        end

        if !aborted
            if partial < best_cost || (partial == best_cost && j < best_orig)
                best_cost = partial
                best_ref = gid
                best_orig = j
            end
        end
    end

    if best_ref == 0
        memo[key] = (1.0, -cand_ids[1])
    else
        memo[key] = (best_cost, best_ref)
    end
    return memo[key]
end

function fast_optimal_expected(
    candidates::Vector{String},
    guess_pool::Vector{String},
    memo::FastMemo = FastMemo(),
    al_prune_ratio::Float64 = 0.85,
    threaded::Bool = true,
)
    isempty(candidates) && return (0.0, nothing)
    isempty(guess_pool) && return (1.0, candidates[1])

    table = fast_get_table(guess_pool, candidates; threaded = threaded)

    cand_ids = Int32[table.cand_index[w] for w in candidates]
    sort!(cand_ids)
    unique!(cand_ids)

    pool_ids = Int32[table.guess_index[w] for w in guess_pool]
    unique!(pool_ids)

    all_cands_in_pool = true
    for w in candidates
        if !haskey(table.guess_index, w)
            all_cands_in_pool = false
            break
        end
    end

    # Rank used only for deterministic endgame tie-breaking.
    cand_rank = fill(typemax(Int32), length(table.cand_words))
    pool_pos = Dict{String,Int32}(w => Int32(i) for (i, w) in enumerate(guess_pool))
    for (i, w) in enumerate(table.cand_words)
        r = get(pool_pos, w, typemax(Int32))
        cand_rank[i] = r
    end

    cost, ref = _fast_opt(
        cand_ids, pool_ids, table, memo, al_prune_ratio,
        cand_rank, all_cands_in_pool,
    )
    return (cost, decode_guess(ref, table))
end

function fast_find_optimal_guess(
    candidates::Vector{String};
    guess_pool::Vector{String} = allowed_words,
    memo::FastMemo = FastMemo(),
    al_prune_ratio::Float64 = 0.85,
    threaded::Bool = true,
)
    _, best = fast_optimal_expected(
        candidates, guess_pool, memo, al_prune_ratio, threaded)
    return best
end

"""
    fast_solver(guesses, colors; candidates=possible_words, guess_pool=nothing,
                al_prune_ratio=0.85, threaded=true)

Same interface and filtering/fallback behavior as `solver` in wordle.jl, but
calls the fast search. `colors` use 1 = green, 2 = yellow, 3 = grey.
"""
function fast_solver(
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

    return fast_find_optimal_guess(
        remaining;
        guess_pool = effective_guess_pool,
        al_prune_ratio = al_prune_ratio,
        threaded = threaded,
    )
end
