#!/usr/bin/env python3
"""Regenerate the SCOWL word tiers from a SCOWL 2020.12.07 source tree.

The tiers are built from the SCOWL *-words lists only, for the English,
American, and variant-1 spelling categories.  Proper names, abbreviations,
contractions, upper-case entries, and Roman numerals are deliberately omitted.

SCOWL files a few ordinary English words outside the *-words lists.  Those
words are restored by SUPPLEMENT below, using the SCOWL source level at which
the abbreviation list has them.  Keeping the supplement here makes the word
lists reproducible instead of depending on hand edits.

Usage:
    python3 tools/build_wordlists.py --scowl-dir /path/to/scowl-2020.12.07
    python3 tools/build_wordlists.py --scowl-dir /path/to/scowl-2020.12.07/final

A SCOWL release tarball extracts to a directory such as scowl-2020.12.07/;
its lists live in that directory's final/ subdirectory.
"""

from __future__ import annotations

import argparse
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TIERS = (40, 70, 80)
SPELLING_CATEGORIES = {"english", "american", "variant_1"}
LIST_NAME = re.compile(r"^(\w+)-([^.]+)\.(\d\d)$")

# Ordinary English words that SCOWL only lists under abbreviations (and, for
# admin and intro, special-hacker jargon).  Each value is the word's SCOWL
# source level from its abbreviation entry.
# admin, intro, and morph are official Wordle answers, so leaving them out can
# make the solver reject valid clue histories.
SUPPLEMENT = {
    "admin": 55,
    "intro": 50,
    "morph": 55,
}


def load_source_words(scowl_dir: Path) -> dict[int, set[str]]:
    """Return five-letter lowercase words grouped by SCOWL size."""
    words_by_size: dict[int, set[str]] = {}
    for path in sorted(scowl_dir.iterdir()):
        match = LIST_NAME.match(path.name)
        if match is None:
            continue
        category, kind, size_text = match.groups()
        if category not in SPELLING_CATEGORIES or kind != "words":
            continue
        size = int(size_text)
        words_by_size.setdefault(size, set())
        for raw in path.read_text(encoding="latin-1").splitlines():
            word = raw.strip()
            if len(word) == 5 and word.isascii() and word.isalpha() and word.islower():
                words_by_size[size].add(word)
    if not words_by_size:
        raise ValueError(f"no SCOWL *-words lists found in {scowl_dir}")
    return words_by_size


def source_levels(words_by_size: dict[int, set[str]]) -> dict[str, int]:
    levels: dict[str, int] = {}
    for size, words in words_by_size.items():
        for word in words:
            if word not in levels or size < levels[word]:
                levels[word] = size
    for word, level in SUPPLEMENT.items():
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
    args = parser.parse_args()

    scowl_dir: Path = args.scowl_dir
    if (scowl_dir / "final").is_dir():
        scowl_dir = scowl_dir / "final"
    if not scowl_dir.is_dir():
        raise ValueError(f"{scowl_dir} is not a directory")

    levels = source_levels(load_source_words(scowl_dir))
    out_dir: Path = args.out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    for tier in TIERS:
        path = out_dir / f"scowl_{tier}.txt"
        path.write_text("".join(f"{word}\n" for word in words_for_tier(levels, tier)))
        print(f"wrote {path}: {len(words_for_tier(levels, tier))} words")

    level_path = out_dir / "scowl_80_levels.txt"
    levels_out = "".join(f"{levels[word]}\n" for word in words_for_tier(levels, 80))
    level_path.write_text(levels_out)
    print(f"wrote {level_path}: {len(words_for_tier(levels, 80))} levels")


if __name__ == "__main__":
    main()
