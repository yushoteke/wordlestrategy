//! Browser-side Wordle next-guess kernel.
//!
//! This is a port of the AL-pruned expected-guesses search in
//! `wordle_fast.jl`, with a tighter data layout for WebAssembly.  All word
//! data and history are supplied through linear memory by the JS worker.
//! Five-letter tables store dense `u8` pattern codes.  Six-letter tables use a
//! 9-bit packed bucket alphabet: response patterns are remapped per guess and
//! globally singleton patterns share one sentinel id (see `build_packed_six`).
//!
//! `solve` returns a packed i32:
//!
//!   bits 0..3   status (0 = ok, 1 = no matching words, 2 = invalid input)
//!   bits 4..5   target stage (0 = SCOWL 40, 1 = SCOWL 70, 2 = SCOWL 80)
//!   bits 8..15  number of guess ids written to the output buffer
//!
//! Equal expected-cost guesses are ordered by familiarity rank, then SCOWL
//! source level, then word id.

#![allow(clippy::needless_range_loop)]

use std::alloc::{Layout, alloc as raw_alloc, dealloc as raw_dealloc};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};

const NONE: u16 = u16::MAX;
const EPS: f64 = 1e-12;
const RATIO: f64 = 0.85;

const STATUS_OK: i32 = 0;
const STATUS_NO_MATCH: i32 = 1;
const STATUS_INVALID: i32 = 2;

static LAST_COST_BITS: AtomicU64 = AtomicU64::new(0);

const fn pattern_count<const L: usize>() -> usize {
    let mut count = 1usize;
    let mut i = 0usize;
    while i < L {
        count *= 3;
        i += 1;
    }
    count
}

/// Storage for one base-3 Wordle pattern code.  Five-letter patterns fit in a
/// byte (243 values); six-letter patterns need 729 values, so they use u16.
trait PatternCode: Copy + PartialEq {
    const BYTES: usize;

    fn from_usize(value: usize) -> Self;
    fn as_usize(self) -> usize;
    fn from_le_bytes(bytes: &[u8]) -> Self;
}

impl PatternCode for u8 {
    const BYTES: usize = 1;

    #[inline(always)]
    fn from_usize(value: usize) -> Self {
        value as u8
    }

    #[inline(always)]
    fn as_usize(self) -> usize {
        self as usize
    }

    #[inline(always)]
    fn from_le_bytes(bytes: &[u8]) -> Self {
        bytes[0]
    }
}

impl PatternCode for u16 {
    const BYTES: usize = 2;

    #[inline(always)]
    fn from_usize(value: usize) -> Self {
        value as u16
    }

    #[inline(always)]
    fn as_usize(self) -> usize {
        self as usize
    }

    #[inline(always)]
    fn from_le_bytes(bytes: &[u8]) -> Self {
        u16::from_le_bytes([bytes[0], bytes[1]])
    }
}

/// Marker returned for a response pattern that occurs for exactly one candidate
/// in the whole table.  Such patterns do not need distinct identifiers: the
/// solver only needs to know how many singleton branches a guess has.
const SINGLETON: usize = usize::MAX;

trait PatternTable {
    /// `guess_index` is a row of the table (a guess-pool index), and
    /// `candidate_index` is a column (an index into the candidate list).
    fn get(&self, guess_index: usize, candidate_index: usize) -> usize;
}

struct DenseTable<C> {
    data: Vec<C>,
    candidates: usize,
}

impl<C: PatternCode> PatternTable for DenseTable<C> {
    #[inline(always)]
    fn get(&self, guess_index: usize, candidate_index: usize) -> usize {
        self.data[guess_index * self.candidates + candidate_index].as_usize()
    }
}

struct FnvHasher(u64);

impl Default for FnvHasher {
    fn default() -> Self {
        Self(0xcbf29ce484222325u64)
    }
}

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FnvHasher>>;
type Memo = FastMap<Vec<u16>, (f64, u32)>;

#[inline]
fn word_array<const L: usize>(words: &[u8], word_id: u32) -> [u8; L] {
    let start = word_id as usize * L;
    let mut word = [0u8; L];
    word.copy_from_slice(&words[start..start + L]);
    word
}

/// Wordle scoring encoded in base 3 (green = 0, yellow = 1, grey = 2).
/// This matches `fast_pattern_code` in `wordle_fast.jl`.
#[inline(always)]
fn pattern_code<const L: usize, C: PatternCode>(guess: &[u8; L], answer: &[u8; L]) -> C {
    let mut remaining = [0u8; 26];
    for &letter in answer {
        remaining[(letter - b'a') as usize] += 1;
    }

    // Green matches consume the matching occurrence before yellows are
    // awarded, exactly as in the previous O(L^2) scorer.
    for i in 0..L {
        if guess[i] == answer[i] {
            remaining[(guess[i] - b'a') as usize] -= 1;
        }
    }

    let mut code = 0usize;
    let mut place = 1usize;
    for i in 0..L {
        let digit = if guess[i] == answer[i] {
            0
        } else {
            let count = &mut remaining[(guess[i] - b'a') as usize];
            if *count > 0 {
                *count -= 1;
                1
            } else {
                2
            }
        };
        code += digit * place;
        place *= 3;
    }
    C::from_usize(code)
}

#[inline]
fn history_matches<const L: usize, C: PatternCode>(
    words: &[u8],
    history: &[u8],
    word_id: u32,
) -> bool {
    let answer = word_array::<L>(words, word_id);
    let stride = L + C::BYTES;
    for entry in history.chunks_exact(stride) {
        let mut guess = [0u8; L];
        guess.copy_from_slice(&entry[..L]);
        if pattern_code::<L, C>(&guess, &answer) != C::from_le_bytes(&entry[L..]) {
            return false;
        }
    }
    true
}

#[inline]
fn mask_bit(mask: &[u8], word_id: u32) -> bool {
    (mask[word_id as usize / 8] & (1u8 << (word_id as usize % 8))) != 0
}

fn filter_candidates<const L: usize, C: PatternCode>(
    words: &[u8],
    history: &[u8],
    word_count: usize,
    answers: Option<&[u8]>,
) -> Vec<u32> {
    let mut out = Vec::new();
    for word_id in 0..word_count as u32 {
        let in_set = match answers {
            Some(mask) => mask_bit(mask, word_id),
            None => true,
        };
        if in_set && history_matches::<L, C>(words, history, word_id) {
            out.push(word_id);
        }
    }
    out
}

fn build_pattern_table<const L: usize, C: PatternCode>(
    words: &[u8],
    candidates: &[u32],
    guess_pool: &[u32],
) -> Vec<C> {
    let a = candidates.len();
    let g = guess_pool.len();
    let mut table = vec![C::from_usize(0); a * g];
    for (g_index, &guess_id) in guess_pool.iter().enumerate() {
        let guess = word_array::<L>(words, guess_id);
        let base = g_index * a;
        for (c_index, &candidate_id) in candidates.iter().enumerate() {
            let answer = word_array::<L>(words, candidate_id);
            table[base + c_index] = pattern_code::<L, C>(&guess, &answer);
        }
    }
    table
}

fn build_dense_table<const L: usize, C: PatternCode>(
    words: &[u8],
    candidates: &[u32],
    guess_pool: &[u32],
) -> DenseTable<C> {
    DenseTable {
        data: build_pattern_table::<L, C>(words, candidates, guess_pool),
        candidates: candidates.len(),
    }
}

/// Six-letter bucket IDs need only 9 bits after sparsification: on the shipped
/// data a row has at most 475 distinct bucket ids, counting the shared id for
/// singleton responses.
const PACKED_SIX_BITS: usize = 9;
const PACKED_SIX_SINGLETON: u16 = (1 << PACKED_SIX_BITS) - 1;

/// A 9-bit-per-entry replacement for the dense u16 six-letter pattern table.
struct PackedTable {
    words: Vec<u64>,
    candidates: usize,
}

impl PatternTable for PackedTable {
    #[inline(always)]
    fn get(&self, guess_index: usize, candidate_index: usize) -> usize {
        let index = guess_index * self.candidates + candidate_index;
        let bit = (index as u64) * (PACKED_SIX_BITS as u64);
        let word = (bit >> 6) as usize;
        let shift = (bit & 63) as u32;
        let mut value = self.words[word] >> shift;
        if shift as usize + PACKED_SIX_BITS > 64 {
            value |= self.words[word + 1] << (64 - shift);
        }
        let value = (value & ((1u64 << PACKED_SIX_BITS) - 1)) as u16;
        if value == PACKED_SIX_SINGLETON {
            SINGLETON
        } else {
            value as usize
        }
    }
}

#[inline]
fn push_packed_six(words: &mut Vec<u64>, bit_pos: &mut usize, value: u16) {
    let word = *bit_pos >> 6;
    let shift = *bit_pos & 63;
    if word == words.len() {
        words.push(0);
    }
    words[word] |= u64::from(value) << shift;
    if shift + PACKED_SIX_BITS > 64 {
        if word + 1 == words.len() {
            words.push(0);
        }
        words[word + 1] |= u64::from(value) >> (64 - shift);
    }
    *bit_pos += PACKED_SIX_BITS;
}

/// Build the six-letter table in two sparse alphabets.  Each row's raw pattern
/// codes are remapped to dense bucket ids, with bucket 0 reserved for the
/// all-green response.  Response patterns that occur for exactly one candidate
/// share one sentinel id: they are all terminal one-candidate branches and the
/// solver only needs their count, not their identity.  The resulting alphabet
/// fits in 9 bits instead of the dense table's 16, and the bitstream is packed
/// at exactly 9 bits per entry.
fn build_packed_six(words: &[u8], candidates: &[u32], guess_pool: &[u32]) -> PackedTable {
    let a = candidates.len();
    let g = guess_pool.len();
    let total_bits = a * g * PACKED_SIX_BITS;
    let mut packed = Vec::with_capacity((total_bits + 63) / 64);
    let mut bit_pos = 0usize;

    let mut codes = vec![0u16; a];
    let mut freq = vec![0u16; pattern_count::<6>()];
    let mut remap = vec![0u16; pattern_count::<6>()];

    for &guess_id in guess_pool {
        let guess = word_array::<6>(words, guess_id);
        freq.fill(0);
        for (c_index, &candidate_id) in candidates.iter().enumerate() {
            let answer = word_array::<6>(words, candidate_id);
            let code = pattern_code::<6, u16>(&guess, &answer);
            codes[c_index] = code;
            freq[code as usize] += 1;
        }

        remap.fill(0);
        let mut next = 1u16;
        for code in 1..pattern_count::<6>() {
            if freq[code] > 1 {
                remap[code] = next;
                next += 1;
            }
        }
        assert!(next <= PACKED_SIX_SINGLETON);

        for &code in &codes {
            let id = if code == 0 {
                0
            } else if freq[code as usize] == 1 {
                PACKED_SIX_SINGLETON
            } else {
                remap[code as usize]
            };
            push_packed_six(&mut packed, &mut bit_pos, id);
        }
    }

    debug_assert_eq!(bit_pos, total_bits);
    debug_assert_eq!(packed.len(), (total_bits + 63) / 64);
    PackedTable {
        words: packed,
        candidates: a,
    }
}

#[inline]
fn endgame_two(state: &[u16], candidate_globals: &[u32], guess_rank: &[u16]) -> (f64, u32) {
    let mut best = state[0];
    for &row in state {
        if guess_rank[candidate_globals[row as usize] as usize]
            < guess_rank[candidate_globals[best as usize] as usize]
        {
            best = row;
        }
    }
    (1.5, candidate_globals[best as usize])
}

#[inline]
fn endgame_three<T: PatternTable>(
    state: &[u16],
    candidate_globals: &[u32],
    guess_rank: &[u16],
    table: &T,
) -> (f64, u32) {
    let mut best: Option<u16> = None;
    let mut best_rank = NONE;

    for i in 0..3 {
        let row = state[i];
        let candidate_global = candidate_globals[row as usize];
        let column = guess_rank[candidate_global as usize] as usize;
        let (other1, other2) = match i {
            0 => (state[1], state[2]),
            1 => (state[0], state[2]),
            _ => (state[0], state[1]),
        };
        let p1 = table.get(column, other1 as usize);
        let p2 = table.get(column, other2 as usize);
        // Two different candidates cannot share a globally singleton pattern,
        // so two SINGLETON values here still mean the guess distinguishes them.
        if p1 != p2 || p1 == SINGLETON {
            let rank = guess_rank[candidate_global as usize];
            if rank < best_rank {
                best_rank = rank;
                best = Some(row);
            }
        }
    }

    if let Some(row) = best {
        (5.0 / 3.0, candidate_globals[row as usize])
    } else {
        let mut fallback = state[0];
        for &row in state {
            if guess_rank[candidate_globals[row as usize] as usize]
                < guess_rank[candidate_globals[fallback as usize] as usize]
            {
                fallback = row;
            }
        }
        (2.0, candidate_globals[fallback as usize])
    }
}

fn fast_opt<const L: usize, T: PatternTable>(
    state: Vec<u16>,
    pool: &[u16],
    table: &T,
    a: usize,
    candidate_globals: &[u32],
    guess_globals: &[u32],
    guess_rank: &[u16],
    all_candidates_in_pool: bool,
    memo: &mut Memo,
) -> (f64, u32) {
    if let Some(&cached) = memo.get(&state) {
        return cached;
    }

    let n = state.len();
    let nf = n as f64;

    if n == 0 {
        let value = (0.0, 0);
        memo.insert(state, value);
        return value;
    }
    if n == 1 {
        let value = (1.0, candidate_globals[state[0] as usize]);
        memo.insert(state, value);
        return value;
    }
    if all_candidates_in_pool && n == 2 {
        let value = endgame_two(&state, candidate_globals, guess_rank);
        memo.insert(state, value);
        return value;
    }
    if all_candidates_in_pool && n == 3 {
        let value = endgame_three(&state, candidate_globals, guess_rank, table);
        memo.insert(state, value);
        return value;
    }

    let m = pool.len();
    if m == 0 {
        let value = (1.0, candidate_globals[state[0] as usize]);
        memo.insert(state, value);
        return value;
    }

    let mut sumsqs = vec![0u32; m];
    let mut bucket_count = vec![0u16; m];
    let mut has_green = vec![false; m];
    let mut singleton_counts = vec![0u16; m];
    let mut counts = vec![0u16; pattern_count::<L>()];

    let mut informative: Vec<usize> = Vec::with_capacity(m);
    let mut min_al = f64::INFINITY;

    for (j, &column) in pool.iter().enumerate() {
        counts.fill(0);
        let mut buckets = 0u16;
        let mut sumsq = 0u32;
        let mut singletons = 0u16;

        for &row in &state {
            let code = table.get(column as usize, row as usize);
            if code == SINGLETON {
                singletons += 1;
                buckets += 1;
                sumsq += 1;
                continue;
            }
            let previous = counts[code];
            if previous == 0 {
                buckets += 1;
            }
            sumsq += u32::from(previous) * 2 + 1;
            counts[code] = previous + 1;
        }

        sumsqs[j] = sumsq;
        bucket_count[j] = buckets;
        singleton_counts[j] = singletons;
        has_green[j] = counts[0] > 0;

        if buckets > 1 {
            informative.push(j);
            let al = f64::from(sumsq) / nf;
            if al < min_al {
                min_al = al;
            }
        }
    }

    if informative.is_empty() {
        let value = (1.0, candidate_globals[state[0] as usize]);
        memo.insert(state, value);
        return value;
    }

    let filtered_pool: Vec<u16> = informative.iter().map(|&j| pool[j]).collect();

    let mut kept: Vec<usize> = informative
        .iter()
        .copied()
        .filter(|&j| {
            let al = f64::from(sumsqs[j]) / nf;
            !(min_al < al * RATIO)
        })
        .collect();

    if kept.is_empty() {
        let value = (1.0, candidate_globals[state[0] as usize]);
        memo.insert(state, value);
        return value;
    }

    let mut lower_bounds = vec![0.0f64; m];
    for &j in &kept {
        let delta = if has_green[j] { 1 } else { 0 };
        lower_bounds[j] = 1.0 + (2.0 * nf - f64::from(bucket_count[j]) - f64::from(delta)) / nf;
    }

    kept.sort_unstable_by(|&left, &right| {
        lower_bounds[left]
            .partial_cmp(&lower_bounds[right])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(left.cmp(&right))
    });

    let mut buckets: Vec<Vec<u16>> = (0..pattern_count::<L>()).map(|_| Vec::new()).collect();
    let mut used: Vec<u16> = Vec::new();
    let mut best_cost = f64::INFINITY;
    let mut best_guess: Option<u32> = None;
    let mut best_orig = NONE;

    for &j in &kept {
        if lower_bounds[j] > best_cost + EPS {
            continue;
        }

        let column = pool[j];
        used.clear();

        for &row in &state {
            let code = table.get(column as usize, row as usize);
            if code == SINGLETON {
                continue;
            }
            if buckets[code].is_empty() {
                used.push(code as u16);
            }
            buckets[code].push(row);
        }

        let all_green = buckets[0].len();
        let non_green_count = n - all_green;
        let non_green_buckets = bucket_count[j] as usize - if all_green > 0 { 1 } else { 0 };
        let mut remaining_lb = (2.0 * non_green_count as f64 - non_green_buckets as f64) / nf;
        let singleton_cost = f64::from(singleton_counts[j]) / nf;
        let mut partial = 1.0;
        let mut aborted = false;

        used.sort_unstable_by(|&left, &right| {
            buckets[right as usize]
                .len()
                .cmp(&buckets[left as usize].len())
                .then(left.cmp(&right))
        });

        for &code in &used {
            if code == 0 {
                continue;
            }
            if partial + remaining_lb > best_cost + EPS {
                aborted = true;
                break;
            }

            let bucket = &buckets[code as usize];
            let k = bucket.len();
            let kf = k as f64;
            let bucket_lb = (kf / nf) * (2.0 - 1.0 / kf);

            let sub: Vec<u16> = bucket.clone();
            let (sub_cost, _) = fast_opt::<L, T>(
                sub,
                &filtered_pool,
                table,
                a,
                candidate_globals,
                guess_globals,
                guess_rank,
                all_candidates_in_pool,
                memo,
            );

            partial += (kf / nf) * sub_cost;
            remaining_lb -= bucket_lb;

            if partial + remaining_lb > best_cost + EPS {
                aborted = true;
                break;
            }
        }

        if !aborted {
            partial += singleton_cost;
        }

        for &code in &used {
            buckets[code as usize].clear();
        }

        if !aborted && (partial < best_cost || (partial == best_cost && column < best_orig)) {
            best_cost = partial;
            best_guess = Some(guess_globals[column as usize]);
            best_orig = column;
        }
    }

    let value = match best_guess {
        Some(guess) if best_orig != NONE => (best_cost, guess),
        _ => (1.0, candidate_globals[state[0] as usize]),
    };
    memo.insert(state, value);
    value
}

const TOP_GUESSES: usize = 5;

#[inline]
fn compare_rank(
    left_cost: f64,
    left_id: u32,
    right_cost: f64,
    right_id: u32,
    familiarity: &[u16],
    levels: &[u8],
) -> std::cmp::Ordering {
    left_cost
        .partial_cmp(&right_cost)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| familiarity[left_id as usize].cmp(&familiarity[right_id as usize]))
        .then_with(|| levels[left_id as usize].cmp(&levels[right_id as usize]))
        .then(left_id.cmp(&right_id))
}

/// Like `fast_opt`, but returns up to `top_k` root guesses ordered by expected
/// cost, then word familiarity rank, then SCOWL source level, then word id.
/// Recursive subproblems still use the single-best solver.
fn fast_opt_top<const L: usize, T: PatternTable>(
    state: Vec<u16>,
    pool: &[u16],
    table: &T,
    a: usize,
    candidate_globals: &[u32],
    guess_globals: &[u32],
    guess_rank: &[u16],
    all_candidates_in_pool: bool,
    top_k: usize,
    familiarity: &[u16],
    levels: &[u8],
    root_mask: Option<&[u8]>,
    no_al_prune: bool,
    memo: &mut Memo,
) -> Vec<(f64, u32)> {
    let n = state.len();
    if n == 0 || top_k == 0 {
        return Vec::new();
    }
    if n == 1 {
        let candidate = candidate_globals[state[0] as usize];
        if let Some(mask) = root_mask {
            if mask_bit(mask, candidate) {
                return vec![(1.0, candidate)];
            }
            for &column in pool {
                let guess_id = guess_globals[column as usize];
                if mask_bit(mask, guess_id) {
                    return vec![(2.0, guess_id)];
                }
            }
            return Vec::new();
        }
        return vec![(1.0, candidate)];
    }

    let nf = n as f64;
    let m = pool.len();
    if m == 0 {
        return vec![(1.0, candidate_globals[state[0] as usize])];
    }

    let mut sumsqs = vec![0u32; m];
    let mut bucket_count = vec![0u16; m];
    let mut has_green = vec![false; m];
    let mut singleton_counts = vec![0u16; m];
    let mut counts = vec![0u16; pattern_count::<L>()];

    let mut informative: Vec<usize> = Vec::with_capacity(m);
    let mut min_al = f64::INFINITY;

    for (j, &column) in pool.iter().enumerate() {
        counts.fill(0);
        let mut buckets = 0u16;
        let mut sumsq = 0u32;
        let mut singletons = 0u16;

        for &row in &state {
            let code = table.get(column as usize, row as usize);
            if code == SINGLETON {
                singletons += 1;
                buckets += 1;
                sumsq += 1;
                continue;
            }
            let previous = counts[code];
            if previous == 0 {
                buckets += 1;
            }
            sumsq += u32::from(previous) * 2 + 1;
            counts[code] = previous + 1;
        }

        sumsqs[j] = sumsq;
        bucket_count[j] = buckets;
        singleton_counts[j] = singletons;
        has_green[j] = counts[0] > 0;

        if buckets > 1 {
            informative.push(j);
            let al = f64::from(sumsq) / nf;
            if al < min_al {
                min_al = al;
            }
        }
    }

    if informative.is_empty() {
        return vec![(1.0, candidate_globals[state[0] as usize])];
    }

    let filtered_pool: Vec<u16> = informative.iter().map(|&j| pool[j]).collect();

    let mut kept: Vec<usize> = informative
        .iter()
        .copied()
        .filter(|&j| {
            if no_al_prune {
                return true;
            }
            let al = f64::from(sumsqs[j]) / nf;
            !(min_al < al * RATIO)
        })
        .collect();

    if kept.is_empty() {
        return vec![(1.0, candidate_globals[state[0] as usize])];
    }

    let mut lower_bounds = vec![0.0f64; m];
    for &j in &kept {
        let delta = if has_green[j] { 1 } else { 0 };
        lower_bounds[j] = 1.0 + (2.0 * nf - f64::from(bucket_count[j]) - f64::from(delta)) / nf;
    }

    kept.sort_unstable_by(|&left, &right| {
        lower_bounds[left]
            .partial_cmp(&lower_bounds[right])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(left.cmp(&right))
    });

    let mut buckets: Vec<Vec<u16>> = (0..pattern_count::<L>()).map(|_| Vec::new()).collect();
    let mut used: Vec<u16> = Vec::new();
    let mut top: Vec<(f64, u32, u16)> = Vec::new();

    for &j in &kept {
        let column = pool[j];
        if let Some(mask) = root_mask {
            if !mask_bit(mask, guess_globals[column as usize]) {
                continue;
            }
        }

        let threshold = if top.len() < top_k {
            f64::INFINITY
        } else {
            top[top_k - 1].0
        };
        if lower_bounds[j] > threshold + EPS {
            continue;
        }

        used.clear();

        for &row in &state {
            let code = table.get(column as usize, row as usize);
            if code == SINGLETON {
                continue;
            }
            if buckets[code].is_empty() {
                used.push(code as u16);
            }
            buckets[code].push(row);
        }

        let all_green = buckets[0].len();
        let non_green_count = n - all_green;
        let non_green_buckets = bucket_count[j] as usize - if all_green > 0 { 1 } else { 0 };
        let mut remaining_lb = (2.0 * non_green_count as f64 - non_green_buckets as f64) / nf;
        let singleton_cost = f64::from(singleton_counts[j]) / nf;
        let mut partial = 1.0;
        let mut aborted = false;

        used.sort_unstable_by(|&left, &right| {
            buckets[right as usize]
                .len()
                .cmp(&buckets[left as usize].len())
                .then(left.cmp(&right))
        });

        for &code in &used {
            if code == 0 {
                continue;
            }
            if partial + remaining_lb > threshold + EPS {
                aborted = true;
                break;
            }

            let bucket = &buckets[code as usize];
            let k = bucket.len();
            let kf = k as f64;
            let bucket_lb = (kf / nf) * (2.0 - 1.0 / kf);

            let sub: Vec<u16> = bucket.clone();
            let (sub_cost, _) = fast_opt::<L, T>(
                sub,
                &filtered_pool,
                table,
                a,
                candidate_globals,
                guess_globals,
                guess_rank,
                all_candidates_in_pool,
                memo,
            );

            partial += (kf / nf) * sub_cost;
            remaining_lb -= bucket_lb;

            if partial + remaining_lb > threshold + EPS {
                aborted = true;
                break;
            }
        }

        if !aborted {
            partial += singleton_cost;
        }

        for &code in &used {
            buckets[code as usize].clear();
        }

        if !aborted && (top.len() < top_k || partial <= threshold + EPS) {
            top.push((partial, guess_globals[column as usize], column));
            top.sort_unstable_by(|left, right| {
                compare_rank(left.0, left.1, right.0, right.1, familiarity, levels)
            });
            top.truncate(top_k);
        }
    }

    if top.is_empty() {
        if root_mask.is_some() {
            return Vec::new();
        }
        return vec![(1.0, candidate_globals[state[0] as usize])];
    }

    top.into_iter()
        .map(|(cost, guess, _)| (cost, guess))
        .collect()
}

fn pack_result(status: i32, stage: u8, count: usize) -> i32 {
    let mut packed = status & 0x0f;
    packed |= ((stage & 0x03) as i32) << 4;
    packed |= ((count & 0xff) as i32) << 8;
    packed
}

/// Allocate a buffer for the JS worker.  Released with `free_bytes`.
#[unsafe(no_mangle)]
pub extern "C" fn alloc_bytes(len: usize) -> *mut u8 {
    let size = len.max(1);
    match Layout::from_size_align(size, 4) {
        Ok(layout) => unsafe { raw_alloc(layout) },
        Err(_) => null_mut(),
    }
}

/// # Safety
/// `ptr` and `len` must have been returned by `alloc_bytes` and not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_bytes(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    let size = len.max(1);
    if let Ok(layout) = Layout::from_size_align(size, 4) {
        unsafe { raw_dealloc(ptr, layout) };
    }
}

/// Cost of the most recent successful solve, for local verification.
#[unsafe(no_mangle)]
pub extern "C" fn last_cost() -> f64 {
    f64::from_bits(LAST_COST_BITS.load(Ordering::Relaxed))
}

/// Solve one five-letter Wordle state and write up to five guesses to
/// `out_ptr`.  This is the original ten-argument export; `solve6` is the same
/// pipeline for six-letter words.
///
/// * `words_ptr`: `word_count * 5` bytes, sorted lowercase words (SCOWL 80).
/// * `tier40_ptr` / `tier70_ptr`: bitsets of `ceil(word_count / 8)` bytes
///   marking the SCOWL size-40 and size-70 words.  The size-80 tier is the
///   entire word table.
/// * `levels_ptr`: `word_count` bytes giving each word's smallest SCOWL source
///   size.  Lower values are more common.  Used as the tie-break after
///   familiarity.
/// * `familiarity_ptr`: `word_count` little-endian u16 values giving each
///   word's familiarity rank; lower values are more familiar and 65535 marks a
///   word absent from the frequency data.  Used to break expected-cost ties.
/// * `history_ptr` / `history_len`: 6-byte entries: five ASCII letters and
///   the base-3 pattern code (green = 0, yellow = 1, grey = 2), one byte.
/// * `out_ptr` / `out_capacity`: destination for global word ids, up to
///   `TOP_GUESSES`.
///
/// Candidates start in SCOWL 40, widen to SCOWL 70, then widen to SCOWL 80.
/// Allowed guesses are SCOWL 70 for the first two stages and SCOWL 80 for the
/// final stage.
///
/// Equal-cost guesses are ordered by familiarity rank, then SCOWL source level,
/// then word id.
///
/// Returns a packed status/count value as documented at the top of this file.
///
/// # Safety
/// The pointers must be valid for the stated lengths for the duration of the
/// call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn solve(
    words_ptr: *const u8,
    word_count: u32,
    tier40_ptr: *const u8,
    tier70_ptr: *const u8,
    levels_ptr: *const u8,
    familiarity_ptr: *const u16,
    history_ptr: *const u8,
    history_len: u32,
    out_ptr: *mut u32,
    out_capacity: u32,
) -> i32 {
    unsafe {
        solve_impl::<5, u8, DenseTable<u8>>(
            words_ptr,
            word_count,
            tier40_ptr,
            tier70_ptr,
            levels_ptr,
            familiarity_ptr,
            history_ptr,
            history_len,
            out_ptr,
            out_capacity,
            build_dense_table::<5, u8>,
        )
    }
}

/// The six-letter twin of [`solve`].
///
/// `words_ptr` is `word_count * 6` bytes, words are six lowercase letters,
/// and history entries are 8 bytes: six ASCII letters followed by the
/// little-endian u16 base-3 pattern code (3^6 = 729 values).  Every other
/// argument and the tier, tie-break, and result conventions match `solve`.
///
/// # Safety
/// The pointers must be valid for the stated lengths for the duration of the
/// call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn solve6(
    words_ptr: *const u8,
    word_count: u32,
    tier40_ptr: *const u8,
    tier70_ptr: *const u8,
    levels_ptr: *const u8,
    familiarity_ptr: *const u16,
    history_ptr: *const u8,
    history_len: u32,
    out_ptr: *mut u32,
    out_capacity: u32,
) -> i32 {
    unsafe {
        solve_impl::<6, u16, PackedTable>(
            words_ptr,
            word_count,
            tier40_ptr,
            tier70_ptr,
            levels_ptr,
            familiarity_ptr,
            history_ptr,
            history_len,
            out_ptr,
            out_capacity,
            build_packed_six,
        )
    }
}

unsafe fn solve_impl<const L: usize, C: PatternCode, T: PatternTable>(
    words_ptr: *const u8,
    word_count: u32,
    tier40_ptr: *const u8,
    tier70_ptr: *const u8,
    levels_ptr: *const u8,
    familiarity_ptr: *const u16,
    history_ptr: *const u8,
    history_len: u32,
    out_ptr: *mut u32,
    out_capacity: u32,
    build_table: fn(&[u8], &[u32], &[u32]) -> T,
) -> i32 {
    let stride = L + C::BYTES;
    if words_ptr.is_null()
        || tier40_ptr.is_null()
        || tier70_ptr.is_null()
        || levels_ptr.is_null()
        || familiarity_ptr.is_null()
        || out_ptr.is_null()
        || out_capacity == 0
        || word_count == 0
        || word_count > 65535
    {
        return pack_result(STATUS_INVALID, 0, 0);
    }
    if history_len as usize % stride != 0 || (history_len > 0 && history_ptr.is_null()) {
        return pack_result(STATUS_INVALID, 0, 0);
    }

    let n = word_count as usize;
    let mask_bytes = (n + 7) / 8;
    let words = unsafe { std::slice::from_raw_parts(words_ptr, n * L) };
    let tier40 = unsafe { std::slice::from_raw_parts(tier40_ptr, mask_bytes) };
    let tier70 = unsafe { std::slice::from_raw_parts(tier70_ptr, mask_bytes) };
    let levels = unsafe { std::slice::from_raw_parts(levels_ptr, n) };
    let familiarity = unsafe { std::slice::from_raw_parts(familiarity_ptr, n) };
    let history = if history_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(history_ptr, history_len as usize) }
    };
    let top_k = (out_capacity as usize).min(TOP_GUESSES);

    for entry in history.chunks_exact(stride) {
        if C::from_le_bytes(&entry[L..]).as_usize() >= pattern_count::<L>()
            || entry[..L]
                .iter()
                .any(|&byte| !(b'a'..=b'z').contains(&byte))
        {
            return pack_result(STATUS_INVALID, 0, 0);
        }
    }

    let mut stage = 0u8;
    let mut candidates = filter_candidates::<L, C>(words, history, n, Some(tier40));
    if candidates.is_empty() {
        stage = 1;
        candidates = filter_candidates::<L, C>(words, history, n, Some(tier70));
        if candidates.is_empty() {
            stage = 2;
            candidates = filter_candidates::<L, C>(words, history, n, None);
            if candidates.is_empty() {
                LAST_COST_BITS.store(f64::NAN.to_bits(), Ordering::Relaxed);
                return pack_result(STATUS_NO_MATCH, stage, 0);
            }
        }
    }

    let guess_pool: Vec<u32> = if stage == 2 {
        (0..n as u32).collect()
    } else {
        (0..n as u32)
            .filter(|&guess_id| mask_bit(tier70, guess_id))
            .collect()
    };

    let a = candidates.len();
    let g = guess_pool.len();
    if a == 0 || g == 0 || a > 65535 || g > 65535 {
        return pack_result(STATUS_INVALID, stage, 0);
    }

    let table = build_table(words, &candidates, &guess_pool);

    let mut guess_rank = vec![NONE; n];
    for (index, &guess_id) in guess_pool.iter().enumerate() {
        guess_rank[guess_id as usize] = index as u16;
    }
    let all_candidates_in_pool = candidates
        .iter()
        .all(|&candidate_id| guess_rank[candidate_id as usize] != NONE);

    let root_state: Vec<u16> = (0..a as u16).collect();
    let root_pool: Vec<u16> = (0..g as u16).collect();
    let mut memo: Memo = HashMap::default();

    let mut candidate_mask = vec![0u8; mask_bytes];
    for &candidate in &candidates {
        candidate_mask[(candidate / 8) as usize] |= 1u8 << (candidate % 8);
    }

    let mut results = fast_opt_top::<L, T>(
        root_state.clone(),
        &root_pool,
        &table,
        a,
        &candidates,
        &guess_pool,
        &guess_rank,
        all_candidates_in_pool,
        top_k,
        familiarity,
        levels,
        None,
        false,
        &mut memo,
    );

    // Keep candidate answers and probes whose expected cost is strictly
    // better than the best candidate answer.  Do not pad with worse probes.
    if results
        .iter()
        .any(|(_, guess_id)| mask_bit(&candidate_mask, *guess_id))
    {
        let best_candidate_cost = results
            .iter()
            .filter(|(_, guess_id)| mask_bit(&candidate_mask, *guess_id))
            .map(|(cost, _)| *cost)
            .fold(f64::INFINITY, f64::min);
        results.retain(|(cost, guess_id)| {
            mask_bit(&candidate_mask, *guess_id) || *cost < best_candidate_cost - EPS
        });
    } else {
        let candidate_results = fast_opt_top::<L, T>(
            root_state,
            &root_pool,
            &table,
            a,
            &candidates,
            &guess_pool,
            &guess_rank,
            all_candidates_in_pool,
            top_k,
            familiarity,
            levels,
            Some(&candidate_mask),
            true,
            &mut memo,
        );
        let best_candidate = candidate_results.first().copied().or_else(|| {
            candidates
                .first()
                .copied()
                .map(|guess_id| (f64::INFINITY, guess_id))
        });
        let best_candidate_cost = best_candidate
            .map(|(cost, _)| cost)
            .unwrap_or(f64::INFINITY);

        let mut merged: Vec<(f64, u32)> = results
            .into_iter()
            .filter(|(cost, guess_id)| {
                !mask_bit(&candidate_mask, *guess_id) && *cost < best_candidate_cost - EPS
            })
            .collect();
        merged.extend(candidate_results);
        merged.sort_unstable_by(|left, right| {
            compare_rank(left.0, left.1, right.0, right.1, familiarity, levels)
        });
        merged.truncate(top_k);

        if !merged
            .iter()
            .any(|(_, guess_id)| mask_bit(&candidate_mask, *guess_id))
        {
            if let Some(best) = best_candidate {
                if top_k > 0 {
                    if merged.len() < top_k {
                        merged.push(best);
                    } else {
                        merged[top_k - 1] = best;
                    }
                }
            }
        }
        results = merged;
    }

    let count = results.len().min(top_k);
    for (index, (_, guess_id)) in results.iter().take(count).enumerate() {
        unsafe {
            out_ptr.add(index).write(*guess_id);
        }
    }

    if let Some((cost, _)) = results.first() {
        LAST_COST_BITS.store(cost.to_bits(), Ordering::Relaxed);
    }

    pack_result(STATUS_OK, stage, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The original O(L^2) scorer, kept here as an independent oracle.
    fn reference_pattern<const L: usize>(guess: &[u8; L], answer: &[u8; L]) -> usize {
        let mut yellow_mask = 0u32;
        let mut code = 0usize;
        let mut place = 1usize;
        for i in 0..L {
            let gi = guess[i];
            let digit = if gi == answer[i] {
                0
            } else {
                let mut total = 0usize;
                let mut greens = 0usize;
                for j in 0..L {
                    if answer[j] == gi {
                        total += 1;
                        if guess[j] == gi {
                            greens += 1;
                        }
                    }
                }
                let mut yellows = 0usize;
                for j in 0..i {
                    if yellow_mask & (1 << j) != 0 && guess[j] == gi {
                        yellows += 1;
                    }
                }
                if total - greens - yellows > 0 {
                    yellow_mask |= 1 << i;
                    1
                } else {
                    2
                }
            };
            code += digit * place;
            place *= 3;
        }
        code
    }

    fn check_words<const L: usize>(words: &[&str]) {
        for guess in words {
            let guess: [u8; L] = guess.as_bytes().try_into().unwrap();
            for answer in words {
                let answer: [u8; L] = answer.as_bytes().try_into().unwrap();
                let expected = reference_pattern::<L>(&guess, &answer);
                if L == 5 {
                    assert_eq!(
                        pattern_code::<L, u8>(&guess, &answer) as usize,
                        expected,
                        "u8 scoring {:?} / {:?}",
                        String::from_utf8_lossy(&guess),
                        String::from_utf8_lossy(&answer)
                    );
                }
                assert_eq!(
                    pattern_code::<L, u16>(&guess, &answer) as usize,
                    expected,
                    "u16 scoring {:?} / {:?}",
                    String::from_utf8_lossy(&guess),
                    String::from_utf8_lossy(&answer)
                );
                assert!(expected < pattern_count::<L>());
            }
        }
    }

    #[test]
    fn patterns_match_the_reference_scorer() {
        check_words::<5>(&["crane", "eerie", "geese", "array", "abbey", "admin"]);
        check_words::<6>(&["salter", "eeriee", "geesee", "banana", "ananas", "decode"]);
        assert_eq!(pattern_count::<5>(), 243);
        assert_eq!(pattern_count::<6>(), 729);
    }

    #[test]
    fn packed_six_preserves_pattern_partitions() {
        let words: &[&str] = &[
            "salter", "alerts", "alters", "caries", "tiroes", "paries", "lories", "aahing",
            "achene", "aphony", "banana", "ananas", "decode", "eeriee", "geesee", "abates",
            "acutes", "abuser",
        ];
        let flat: Vec<u8> = words.iter().flat_map(|word| word.bytes()).collect();
        let ids: Vec<u32> = (0..words.len() as u32).collect();
        let packed = build_packed_six(&flat, &ids, &ids);

        for g in 0..words.len() {
            let guess = word_array::<6>(&flat, g as u32);
            let mut freq = vec![0u16; pattern_count::<6>()];
            let mut raw = Vec::with_capacity(words.len());
            for c in 0..words.len() {
                let code = pattern_code::<6, u16>(&guess, &word_array::<6>(&flat, c as u32));
                raw.push(code as usize);
                freq[code as usize] += 1;
            }
            for c in 0..words.len() {
                let id = packed.get(g, c);
                if raw[c] == 0 {
                    assert_eq!(id, 0);
                } else if freq[raw[c]] == 1 {
                    assert_eq!(id, SINGLETON);
                } else {
                    assert_ne!(id, SINGLETON);
                    assert_ne!(id, 0);
                }
            }
            for c1 in 0..words.len() {
                for c2 in c1 + 1..words.len() {
                    let equal_raw = raw[c1] == raw[c2];
                    let equal_packed = packed.get(g, c1) == packed.get(g, c2);
                    if equal_raw {
                        assert!(equal_packed);
                        assert_ne!(packed.get(g, c1), SINGLETON);
                    } else if equal_packed {
                        assert_eq!(packed.get(g, c1), SINGLETON);
                    }
                }
            }
        }
    }
}
