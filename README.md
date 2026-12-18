# wordlestrategy

## Data source

The word lists are derived from the [SCOWL / English Speller Database](https://wordlist.aspell.net/) ([repository](https://github.com/en-wl/wordlist)), release **2020.12.07** ([source tarball](https://downloads.sourceforge.net/project/wordlist/SCOWL/2020.12.07/scowl-2020.12.07.tar.gz)), by Kevin Atkinson.

The three files are five-letter lowercase ASCII words from the SCOWL word categories only (no proper names, abbreviations, contractions, or upper-case entries), with American spelling and variant level 1. They were generated with `mk-list -v1 american <size>` for sizes 40, 70, and 80 and then filtered to exactly five letters:

- `scowl_40.txt` — 3,706 words
- `scowl_70.txt` — 6,475 words
- `scowl_80.txt` — 11,142 words

`scowl_80_levels.txt` has one line per `scowl_80.txt` word. Each line is that word's smallest SCOWL source level (10, 20, 35, 40, 50, 55, 60, 70, or 80); lower levels are more common. It is used only as a secondary tie-breaker when expected costs are equal.

The online solver starts with size 40 candidate answers and size 70 allowed guesses. If no size 40 candidate matches the clues, it widens the candidates to size 70; if no size 70 candidate matches, it widens both candidates and guesses to size 80.

SCOWL's licence permits use, modification, and distribution with the accompanying copyright and permission notice; see [SCOWL-COPYRIGHT.txt](SCOWL-COPYRIGHT.txt) (a copy is also served with the site). The lists are included without any warranty.
