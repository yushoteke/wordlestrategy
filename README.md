# wordlestrategy

## Data source

The word lists are derived from the [SCOWL / English Speller Database](https://wordlist.aspell.net/) ([repository](https://github.com/en-wl/wordlist)), release **2020.12.07** ([source tarball](https://downloads.sourceforge.net/project/wordlist/SCOWL/2020.12.07/scowl-2020.12.07.tar.gz)), by Kevin Atkinson.

The three files contain the five-letter lowercase ASCII words from SCOWL's `*-words` lists for the English, American, and variant-1 spelling categories. They are a strict subset of the five-letter lowercase output of `mk-list -v1 american <size>`: entries from SCOWL's other subcategories (proper names, abbreviations, contractions, upper-case entries, and Roman numerals) are omitted, apart from the small supplement below. `tools/build_wordlists.py --scowl-dir /path/to/scowl-2020.12.07` regenerates the lists and their source levels from a SCOWL source tree.

SCOWL classifies a few ordinary English words as abbreviations (and `admin` and `intro` also as hacker jargon) rather than as normal words. Leaving them out makes the solver reject valid clue histories, so a small supplement adds them back at the source level of their abbreviation entry:

- `admin` — level 55
- `intro` — level 50
- `morph` — level 55

The supplement is recorded in `tools/build_wordlists.py` and applied to the lists below. These three are the only excluded SCOWL words that are official Wordle answers; the rest of the excluded set consists of true abbreviations, Roman numerals, and hacker-only terms.

- `scowl_40.txt` — 3,706 words
- `scowl_70.txt` — 6,478 words
- `scowl_80.txt` — 11,145 words

`scowl_80_levels.txt` has one line per `scowl_80.txt` word. Each line is that word's smallest SCOWL source level (10, 20, 35, 40, 50, 55, 60, 70, or 80) among the word lists that make up the tiers; supplement words use the level of their abbreviation entry. Lower levels are more common.

`scowl_80_familiarity.txt` has one line per `scowl_80.txt` word: its familiarity rank from the [FrequencyWords](https://github.com/hermitdave/FrequencyWords) English 2018 OpenSubtitles list (`content/2018/en/en_full.txt`, commit `525f9b5`), whose content is licensed CC BY-SA 4.0 (see [FREQUENCY-COPYRIGHT.txt](FREQUENCY-COPYRIGHT.txt)). Ranks are dense over distinct frequency counts among the `scowl_80.txt` words, so 0 is the most familiar word and 65535 marks a word absent from the frequency list. `tools/build_familiarity.py --frequency-file /path/to/en_full.txt` regenerates the file. `tools/build_data.py` turns the word lists, levels, and familiarity ranks into the site's binary tables.

Equal expected-cost guesses are ordered by familiarity rank, then SCOWL source level, then word id. For example, `bough` and `dough` share SCOWL level 35, but `dough` is far more frequent in the OpenSubtitles list, so `dough` is listed first. The frequency list is derived from film and television subtitles and is used only as a heuristic tie-break, not as a probability model; words absent from it are treated as least familiar and fall back to SCOWL level and word id.

The online solver starts with size 40 candidate answers and size 70 allowed guesses. If no size 40 candidate matches the clues, it widens the candidates to size 70; if no size 70 candidate matches, it widens both candidates and guesses to size 80.

These are SCOWL-derived lists, not the official Wordle dictionary. Other official Wordle answers are still absent because SCOWL records them only with accents (for example `melee`, `saute`), only as variant-2, variant-3, or British spellings (for example `donut`, `leant`, `fibre`), or not at all (`cyber`), and many official allowed guesses are likewise absent.

SCOWL's licence permits use, modification, and distribution with the accompanying copyright and permission notice; see [SCOWL-COPYRIGHT.txt](SCOWL-COPYRIGHT.txt) (a copy is also served with the site). The FrequencyWords-derived rank data is distributed under CC BY-SA 4.0; see [FREQUENCY-COPYRIGHT.txt](FREQUENCY-COPYRIGHT.txt) (a copy is also served with the site). The lists and ranks are included without any warranty.
