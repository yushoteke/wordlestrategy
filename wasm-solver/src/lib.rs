//! Browser-side Wordle next-guess kernel.
//!
//! This is a port of the AL-pruned expected-guesses search in
//! `wordle_fast.jl`, with a tighter data layout for WebAssembly.  All word
//! data and history are supplied through linear memory by the JS worker.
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
const PATTERN_COUNT: usize = 243;
const EPS: f64 = 1e-12;
const RATIO: f64 = 0.85;

const STATUS_OK: i32 = 0;
const STATUS_NO_MATCH: i32 = 1;
const STATUS_INVALID: i32 = 2;

static LAST_COST_BITS: AtomicU64 = AtomicU64::new(0);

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
fn word_array(words: &[u8], word_id: u32) -> [u8; 5] {
    let start = word_id as usize * 5;
    [
        words[start],
        words[start + 1],
        words[start + 2],
        words[start + 3],
        words[start + 4],
    ]
}

/// Wordle scoring encoded in base 3 (green = 0, yellow = 1, grey = 2).
/// This matches `fast_pattern_code` in `wordle_fast.jl`.
#[inline(always)]
fn pattern_code(guess: &[u8; 5], answer: &[u8; 5]) -> u8 {
    let mut yellow_mask: u8 = 0;
    let mut code: u16 = 0;
    let mut place: u16 = 1;

    for i in 0..5 {
        let gi = guess[i];
        let digit: u16 = if gi == answer[i] {
            0
        } else {
            let mut total = 0u16;
            let mut greens = 0u16;
            for j in 0..5 {
                if answer[j] == gi {
                    total += 1;
                    if guess[j] == gi {
                        greens += 1;
                    }
                }
            }

            let mut yellows = 0u16;
            for j in 0..i {
                if (yellow_mask & (1u8 << j)) != 0 && guess[j] == gi {
                    yellows += 1;
                }
            }

            if total - greens - yellows > 0 {
                yellow_mask |= 1u8 << i;
                1
            } else {
                2
            }
        };

        code += digit * place;
        place *= 3;
    }

    code as u8
}

#[inline]
fn history_matches(words: &[u8], history: &[u8], word_id: u32) -> bool {
    let answer = word_array(words, word_id);
    for entry in history.chunks_exact(6) {
        let guess = [entry[0], entry[1], entry[2], entry[3], entry[4]];
        if pattern_code(&guess, &answer) != entry[5] {
            return false;
        }
    }
    true
}

#[inline]
fn mask_bit(mask: &[u8], word_id: u32) -> bool {
    (mask[word_id as usize / 8] & (1u8 << (word_id as usize % 8))) != 0
}

fn filter_candidates(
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
        if in_set && history_matches(words, history, word_id) {
            out.push(word_id);
        }
    }
    out
}

fn build_pattern_table(words: &[u8], candidates: &[u32], guess_pool: &[u32]) -> Vec<u8> {
    let a = candidates.len();
    let g = guess_pool.len();
    let mut table = vec![0u8; a * g];
    for (g_index, &guess_id) in guess_pool.iter().enumerate() {
        let guess = word_array(words, guess_id);
        let base = g_index * a;
        for (c_index, &candidate_id) in candidates.iter().enumerate() {
            let answer = word_array(words, candidate_id);
            table[base + c_index] = pattern_code(&guess, &answer);
        }
    }
    table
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
fn endgame_three(
    state: &[u16],
    candidate_globals: &[u32],
    guess_rank: &[u16],
    table: &[u8],
    a: usize,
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
        let p1 = table[column * a + other1 as usize];
        let p2 = table[column * a + other2 as usize];
        if p1 != p2 {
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

fn fast_opt(
    state: Vec<u16>,
    pool: &[u16],
    table: &[u8],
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
        let value = endgame_three(&state, candidate_globals, guess_rank, table, a);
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
    let mut counts = [0u16; PATTERN_COUNT];

    let mut informative: Vec<usize> = Vec::with_capacity(m);
    let mut min_al = f64::INFINITY;

    for (j, &column) in pool.iter().enumerate() {
        counts.fill(0);
        let mut buckets = 0u16;
        let mut sumsq = 0u32;
        let base = column as usize * a;

        for &row in &state {
            let code = table[base + row as usize] as usize;
            let previous = counts[code];
            if previous == 0 {
                buckets += 1;
            }
            sumsq += u32::from(previous) * 2 + 1;
            counts[code] = previous + 1;
        }

        sumsqs[j] = sumsq;
        bucket_count[j] = buckets;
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

    let mut buckets: Vec<Vec<u16>> = (0..PATTERN_COUNT).map(|_| Vec::new()).collect();
    let mut used: Vec<u16> = Vec::new();
    let mut best_cost = f64::INFINITY;
    let mut best_guess: Option<u32> = None;
    let mut best_orig = NONE;

    for &j in &kept {
        if lower_bounds[j] > best_cost + EPS {
            continue;
        }

        let column = pool[j];
        let base = column as usize * a;
        used.clear();

        for &row in &state {
            let code = table[base + row as usize] as usize;
            if buckets[code].is_empty() {
                used.push(code as u16);
            }
            buckets[code].push(row);
        }

        let all_green = buckets[0].len();
        let non_green_count = n - all_green;
        let non_green_buckets = used.len() - if all_green > 0 { 1 } else { 0 };
        let mut remaining_lb = (2.0 * non_green_count as f64 - non_green_buckets as f64) / nf;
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
            let (sub_cost, _) = fast_opt(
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
fn fast_opt_top(
    state: Vec<u16>,
    pool: &[u16],
    table: &[u8],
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
    let mut counts = [0u16; PATTERN_COUNT];

    let mut informative: Vec<usize> = Vec::with_capacity(m);
    let mut min_al = f64::INFINITY;

    for (j, &column) in pool.iter().enumerate() {
        counts.fill(0);
        let mut buckets = 0u16;
        let mut sumsq = 0u32;
        let base = column as usize * a;

        for &row in &state {
            let code = table[base + row as usize] as usize;
            let previous = counts[code];
            if previous == 0 {
                buckets += 1;
            }
            sumsq += u32::from(previous) * 2 + 1;
            counts[code] = previous + 1;
        }

        sumsqs[j] = sumsq;
        bucket_count[j] = buckets;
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

    let mut buckets: Vec<Vec<u16>> = (0..PATTERN_COUNT).map(|_| Vec::new()).collect();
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

        let base = column as usize * a;
        used.clear();

        for &row in &state {
            let code = table[base + row as usize] as usize;
            if buckets[code].is_empty() {
                used.push(code as u16);
            }
            buckets[code].push(row);
        }

        let all_green = buckets[0].len();
        let non_green_count = n - all_green;
        let non_green_buckets = used.len() - if all_green > 0 { 1 } else { 0 };
        let mut remaining_lb = (2.0 * non_green_count as f64 - non_green_buckets as f64) / nf;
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
            let (sub_cost, _) = fast_opt(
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

/// Solve one Wordle state and write up to five guesses to `out_ptr`.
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
///   the base-3 pattern code (green = 0, yellow = 1, grey = 2).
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
    if history_len % 6 != 0 || (history_len > 0 && history_ptr.is_null()) {
        return pack_result(STATUS_INVALID, 0, 0);
    }

    let n = word_count as usize;
    let mask_bytes = (n + 7) / 8;
    let words = unsafe { std::slice::from_raw_parts(words_ptr, n * 5) };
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

    for entry in history.chunks_exact(6) {
        if entry[5] >= PATTERN_COUNT as u8
            || entry[..5]
                .iter()
                .any(|&byte| !(b'a'..=b'z').contains(&byte))
        {
            return pack_result(STATUS_INVALID, 0, 0);
        }
    }

    let mut stage = 0u8;
    let mut candidates = filter_candidates(words, history, n, Some(tier40));
    if candidates.is_empty() {
        stage = 1;
        candidates = filter_candidates(words, history, n, Some(tier70));
        if candidates.is_empty() {
            stage = 2;
            candidates = filter_candidates(words, history, n, None);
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

    let table = build_pattern_table(words, &candidates, &guess_pool);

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

    let mut results = fast_opt_top(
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
        let candidate_results = fast_opt_top(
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
