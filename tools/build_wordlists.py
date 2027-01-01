#!/usr/bin/env python3
"""Regenerate the SCOWL word tiers for five- and six-letter Wordle from a
SCOWL 2020.12.07 source tree.

The tiers are built from the SCOWL *-words lists only, for the English,
American, and variant-1 spelling categories.  Proper names, abbreviations,
contractions, upper-case entries, and Roman numerals are deliberately omitted.

SCOWL files a few ordinary English words outside the *-words lists.  Those
words are restored by SUPPLEMENT below, using the SCOWL source level at which
the abbreviation list has them.  Keeping the supplement here makes the word
lists reproducible instead of depending on hand edits.  The supplement applies
to the five-letter lists only; the six-letter lists use the filtered SCOWL
words exactly as they stand.

Usage:
    python3 tools/build_wordlists.py --scowl-dir /path/to/scowl-2020.12.07
    python3 tools/build_wordlists.py --scowl-dir /path/to/scowl-2020.12.07/final
    python3 tools/build_wordlists.py --scowl-dir /path/to/scowl-2020.12.07 --length 6

A SCOWL release tarball extracts to a directory such as scowl-2020.12.07/;
its lists live in that directory's final/ subdirectory.
"""

from __future__ import annotations

import argparse
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TIERS = (40, 70, 80)
LENGTHS = (5, 6)
SPELLING_CATEGORIES = {"english", "american", "variant_1"}
LIST_NAME = re.compile(r"^(\w+)-([^.]+)\.(\d\d)$")

# Ordinary English words that SCOWL only lists under abbreviations (and, for
# admin and intro, special-hacker jargon).  Each value is the word's SCOWL
# source level from its abbreviation entry.
# admin, intro, and morph are official Wordle answers, so leaving them out can
# make the solver reject valid clue histories.
SUPPLEMENT: dict[int, dict[str, int]] = {
    5: {
        "admin": 55,
        "intro": 50,
        "morph": 55,
    },
    6: {},
}


def wordlist_stem(length: int, tier: int = 80) -> str:
    """The five-letter files keep their original names; six adds a 6."""
    suffix = "" if length == 5 else str(length)
    return f"scowl{suffix}_{tier}"


def load_source_words(scowl_dir: Path) -> dict[int, dict[int, set[str]]]:
    """Return lowercase words grouped by length, then SCOWL size."""
    words_by_size: dict[int, dict[int, set[str]]] = {length: {} for length in LENGTHS}
    for path in sorted(scowl_dir.iterdir()):
        match = LIST_NAME.match(path.name)
        if match is None:
            continue
        category, kind, size_text = match.groups()
        if category not in SPELLING_CATEGORIES or kind != "words":
            continue
        size = int(size_text)
        for raw in path.read_text(encoding="latin-1").splitlines():
            word = raw.strip()
            length = len(word)
            if length in words_by_size and word.isascii() and word.isalpha() and word.islower():
                words_by_size[length].setdefault(size, set()).add(word)
    for length in LENGTHS:
        if not words_by_size[length]:
            raise ValueError(f"no {length}-letter SCOWL *-words lists found in {scowl_dir}")
    return words_by_size


def source_levels(words_by_size: dict[int, set[str]], length: int) -> dict[str, int]:
    levels: dict[str, int] = {}
    for size, words in words_by_size.items():
        for word in words:
            if word not in levels or size < levels[word]:
                levels[word] = size
    for word, level in SUPPLEMENT[length].items():
        if word in levels:
            raise ValueError(f"supplement word {word} already has a source level")
        levels[word] = level
    return levels


def words_for_tier(levels: dict[str, int], tier: int) -> list[str]:
    return sorted(word for word, level in levels.items() if level <= tier)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--scowl-dir",
        type=Path,
        required=True,
        help="SCOWL release directory (the one containing final/) or its final/ directory",
    )
    parser.add_argument("--out-dir", type=Path, default=ROOT)
    parser.add_argument(
        "--length",
        choices=("5", "6", "both"),
        default="both",
        help="word length to generate (default: both)",
    )
    args = parser.parse_args()

    scowl_dir: Path = args.scowl_dir
    if (scowl_dir / "final").is_dir():
        scowl_dir = scowl_dir / "final"
    if not scowl_dir.is_dir():
        raise ValueError(f"{scowl_dir} is not a directory")

    words_by_size = load_source_words(scowl_dir)
    lengths = LENGTHS if args.length == "both" else (int(args.length),)
    out_dir: Path = args.out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    for length in lengths:
        levels = source_levels(words_by_size[length], length)
        for tier in TIERS:
            path = out_dir / f"{wordlist_stem(length, tier)}.txt"
            words = words_for_tier(levels, tier)
            path.write_text("".join(f"{word}\n" for word in words))
            print(f"wrote {path}: {len(words)} words")

        level_path = out_dir / f"{wordlist_stem(length)}_levels.txt"
        tier_words = words_for_tier(levels, 80)
        level_path.write_text("".join(f"{levels[word]}\n" for word in tier_words))
        print(f"wrote {level_path}: {len(tier_words)} levels")


if __name__ == "__main__":
    main()
