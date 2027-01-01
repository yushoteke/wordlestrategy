# Six-letter pattern-table sparsity

The six-letter solver's dense pattern table is a `candidates × guesses` matrix of
16-bit response codes. At the SCOWL-80 stage that is 19,709 × 19,709 entries,
or about 741 MiB. This branch replaces only that table with a 9-bit packed
bucket-alphabet representation; the five-letter table, scoring, tiers and
tie-breaking are unchanged.

## The table is not sparse by occupation

Measurements on the shipped SCOWL-80 six-letter data:

- At the root, all 19,709 guesses are informative and all 388,444,681 table
  cells are read to compute the AL pruning statistic. The root keeps only 8
  guesses after pruning, but the pruning measurement itself needs every row.
- Across the full stage-80 solve, 131,843 evaluated states touch about
  15,015,054,370 cells — roughly 38.6× the number of entries.

So most cells are not unused. The opportunity is in the **bucket alphabet**:
the 3^6 = 729 possible response codes per guess are mostly rare or redundant.

- Average distinct response patterns per guess: 315.8 of 729.
- 1,195,347 of the 6,223,184 per-guess patterns (19.2%) occur for exactly one
  candidate.
- After combining those singleton patterns, the largest bucket alphabet is 475
  (stage 40: 340, stage 70: 421, stage 80: 475), which fits in 9 bits.

## Encoding

`build_packed_six` in `wasm-solver/src/lib.rs` builds the table in three steps.

1. **Per-row bucket ids.** Every raw response code in a row is remapped to a
   dense bucket id. Id 0 is reserved for the all-green response. Non-singleton
   responses get ids 1.. in ascending raw-code order.
2. **Singleton coalescing.** A pattern that occurs for exactly one candidate in
   the whole table is terminal in every state that contains it: it contributes
   one branch of probability 1/n and expected cost 1, but never needs a distinct
   identity. All such non-all-green patterns share sentinel id 511.
3. **9-bit bit packing.** The ids are written as a 9-bit little-endian bitstream
   in `Vec<u64>`, so the stage-80 table is `388,444,681 × 9 / 8` bytes
   (about 417 MiB) instead of `× 16 / 8` (741 MiB). There is no per-row offset
   table because every entry has the same width.

`PackedTable::get` decodes one 9-bit id and maps 511 to `SINGLETON`. Dense
five-letter tables use a separate `DenseTable` implementation of the same
`PatternTable` trait.

## Solver changes for the sentinel

- In the two bucket-histogram scans, a sentinel counts as one separate size-1
  bucket: `buckets += 1` and `sumsq += 1`, but it is not pushed into a bucket
  list and is never recursed on. `bucket_count` is used for the lower bound
  instead of `used.len()`.
- Its total expected-cost contribution, `singleton_count / n`, is added after
  the non-singleton bucket sums. That ordering keeps floating-point sums close
  to the dense solver's arithmetic and avoids most spurious near-tie flips.
- `endgame_three` needs true pattern equality. Two *different* candidates that
  both return `SINGLETON` cannot actually share a pattern (by definition), so a
  guess distinguishes them when `p1 != p2 || p1 == SINGLETON`.

## Results

Measured with Node 26 and a release wasm32 build:

| stage-80 metric | dense u16 | packed 9-bit | change |
| --- | ---: | ---: | ---: |
| peak WASM memory | 761 MiB | 437 MiB | −42.6% |
| solver time | 323.3 s | 340.8 s | +5.4% |
| stage-40 peak memory | 122 MiB | 70 MiB | −42.6% |
| stage-40 solver time | 20.8 s | 22.1 s | +6.4% |

Both results use the same top guess and expected cost (the cost differs only by
floating-point rounding). `node tools/verify_solver.mjs` passes all four
scenarios; the Rust unit tests include a partition-equivalence test comparing
the packed table with direct scoring. A differential run over 18 additional
six-letter states produced the same best guess and expected cost in every
case; one state's 4th/5th-ranked near-tied guesses swapped order because their
mathematical costs differ only beyond f64 rounding.

## Possible next steps

- Per-row alphabet widths: after singleton coalescing the sample average is
  about 8.5 bits, so 8/9-bit variable rows could save another ~5–10% at the cost
  of more complex random access.
- Coalesce globally size-2 (or size-3) buckets with a small partner structure,
  which could shrink the alphabet further; this needs state-dependent costs for
  the merged branches.
- The stage-80 solve is still 437 MiB and several minutes in the worst case.
  The compression is a size/time tradeoff, not a small-memory solution by itself.
