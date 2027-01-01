# wordlestrategy

A static Wordle solver for both five-letter and six-letter games, using SCOWL word tiers. The site has a word-length selector for 5 and 6 letters.

## Data source

The word lists are derived from the [SCOWL / English Speller Database](https://wordlist.aspell.net/) ([repository](https://github.com/en-wl/wordlist)), release **2020.12.07** ([source tarball](https://downloads.sourceforge.net/project/wordlist/SCOWL/2020.12.07/scowl-2020.12.07.tar.gz)), by Kevin Atkinson.

The five-letter lists are `scowl_*.txt` and the six-letter lists are `scowl6_*.txt`. Both contain lowercase ASCII words from SCOWL's `*-words` lists for the English, American, and variant-1 spelling categories. They are a strict subset of the lowercase output of `mk-list -v1 american <size>` of the matching length: entries from SCOWL's other subcategories (proper names, abbreviations, contractions, upper-case entries, and Roman numerals) are omitted, apart from the small five-letter supplement below. `tools/build_wordlists.py --scowl-dir /path/to/scowl-2020.12.07` regenerates both lengths; pass `--length 5` or `--length 6` to build only one.

SCOWL classifies a few ordinary English words as abbreviations (and `admin` and `intro` also as hacker jargon) rather than as normal words. Leaving them out makes the five-letter solver reject valid clue histories, so a small supplement adds them back at the source level of their abbreviation entry:

- `admin` — level 55
- `intro` — level 50
- `morph` — level 55

The supplement is recorded in `tools/build_wordlists.py` and applied to the five-letter lists below. These three are the only excluded SCOWL words that are official Wordle answers; the rest of the excluded set consists of true abbreviations, Roman numerals, and hacker-only terms. The six-letter lists use the same filters and have no supplement.

Five-letter lists:

- `scowl_40.txt` — 3,706 words
- `scowl_70.txt` — 6,478 words
- `scowl_80.txt` — 11,145 words

Six-letter lists:

- `scowl6_40.txt` — 5,666 words
- `scowl6_70.txt` — 10,815 words
- `scowl6_80.txt` — 19,709 words

`scowl_80_levels.txt` and `scowl6_80_levels.txt` have one line per word of the matching tier-80 list. Each line is that word's smallest SCOWL source level (10, 20, 35, 40, 50, 55, 60, 70, or 80) among the word lists that make up the tiers; supplement words use the level of their abbreviation entry. Lower levels are more common.

`scowl_80_familiarity.txt` and `scowl6_80_familiarity.txt` each have one line per word of the matching tier-80 list: its familiarity rank from the [FrequencyWords](https://github.com/hermitdave/FrequencyWords) English 2018 OpenSubtitles list (`content/2018/en/en_full.txt`, commit `525f9b5`), whose content is licensed CC BY-SA 4.0 (see [FREQUENCY-COPYRIGHT.txt](FREQUENCY-COPYRIGHT.txt)). Ranks are dense over distinct frequency counts among the tier-80 words of that length, so 0 is the most familiar word and 65535 marks a word absent from the frequency list. For five-letter words 9,077 are known and 2,068 unknown; for six-letter words 13,643 are known and 6,066 unknown. `tools/build_familiarity.py --frequency-file /path/to/en_full.txt` regenerates both files. `tools/build_data.py` turns both lengths' word lists, levels, and familiarity ranks into the site's binary tables under `site/data/5/` and `site/data/6/`.

Equal expected-cost guesses are ordered by familiarity rank, then SCOWL source level, then word id for both lengths. For example, `bough` and `dough` share SCOWL level 35, but `dough` is far more frequent in the OpenSubtitles list, so `dough` is listed first. The frequency list is derived from film and television subtitles and is used only as a heuristic tie-break, not as a probability model; words absent from it are treated as least familiar and fall back to SCOWL level and word id.

For the selected word length, the online solver starts with size 40 candidate answers and size 70 allowed guesses. If no size 40 candidate matches the clues, it widens the candidates to size 70; if no size 70 candidate matches, it widens both candidates and guesses to size 80. The site's word-length selector switches between the five- and six-letter datasets and resets the board. `tools/verify_solver.mjs` checks the data and WASM solver for both lengths.

The six-letter pattern table is stored as a 9-bit packed bucket alphabet rather than a dense 16-bit matrix; see [SPARSITY.md](SPARSITY.md) for the encoding and measurements.

These are SCOWL-derived lists, not the official Wordle dictionary. Other official Wordle answers are still absent because SCOWL records them only with accents (for example `melee`, `saute`), only as variant-2, variant-3, or British spellings (for example `donut`, `leant`, `fibre`), or not at all (`cyber`), and many official allowed guesses are likewise absent.

SCOWL's licence permits use, modification, and distribution with the accompanying copyright and permission notice; see [SCOWL-COPYRIGHT.txt](SCOWL-COPYRIGHT.txt) (a copy is also served with the site). The FrequencyWords-derived rank data is distributed under CC BY-SA 4.0; see [FREQUENCY-COPYRIGHT.txt](FREQUENCY-COPYRIGHT.txt) (a copy is also served with the site). The lists and ranks are included without any warranty.
