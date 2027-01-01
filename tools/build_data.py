#!/usr/bin/env python3
"""Build the compact word tables, tier masks, and source levels for the site.

The site uses SCOWL size 40 candidates first, widens to size 70, and finally
widens to size 80.  Size 70 supplies the allowed guesses while candidates are
still in 40 or 70; size 80 supplies both candidates and guesses at the last
stage.

Both word lengths use the same files, written under ``site/data/5`` and
``site/data/6``.  Format (no headers):

    words.bin        all SCOWL size-80 words, L lowercase ASCII bytes each
    tier40.bin       one bitset, ceil(N / 8) bytes; bit i marks a size-40 word
    tier70.bin       one bitset, ceil(N / 8) bytes; bit i marks a size-70 word
    level.bin        one byte per word: its SCOWL source level
    familiarity.bin  two bytes per word, little-endian u16 familiarity rank

The source levels come from scowl_80_levels.txt (five letters) or
scowl6_80_levels.txt (six letters), one integer per line in the same order as
the tier-80 word list.  The familiarity ranks come from the matching
*_familiarity.txt file in the same order; lower ranks are more familiar and
65535 marks a word absent from the frequency data.  Both are used only to break
expected-cost ties, after which word id decides.

Bit i lives in byte i // 8 at bit position i % 8.
"""

from __future__ import annotations

import argparse
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = ROOT / "site" / "data"

LENGTHS = (5, 6)
VALID_LEVELS = (10, 20, 35, 40, 50, 55, 60, 70, 80)
MAX_FAMILIARITY_RANK = 0xFFFF


def wordlist_stem(length: int, tier: int = 80) -> str:
    suffix = "" if length == 5 else str(length)
    return f"scowl{suffix}_{tier}"


def read_words(path: Path, length: int) -> list[str]:
    words: list[str] = []
    for line_number, raw in enumerate(path.read_text().splitlines(), 1):
        word = raw.strip()
        if not word:
            continue
        if len(word) != length or not word.isascii() or not word.isalpha() or word != word.lower():
            raise ValueError(f"{path}:{line_number}: invalid word {word!r}")
        words.append(word)

    duplicates = sorted(word for word, count in Counter(words).items() if count > 1)
    if duplicates:
        raise ValueError(f"{path}: duplicate words: {duplicates[:10]}")
    return words


def build_mask(word_ids: dict[str, int], words: set[str], mask_bytes: int) -> bytes:
    missing = words.difference(word_ids)
    if missing:
        raise ValueError(f"tier words missing from the word table: {sorted(missing)[:5]}")

    result = bytearray(mask_bytes)
    for word in words:
        word_id = word_ids[word]
        result[word_id // 8] |= 1 << (word_id % 8)
    return bytes(result)


def read_levels(path: Path, expected_count: int) -> list[int]:
    levels: list[int] = []
    for line_number, raw in enumerate(path.read_text().splitlines(), 1):
        text = raw.strip()
        if not text:
            raise ValueError(f"{path}:{line_number}: missing source level")
        try:
            level = int(text)
        except ValueError as error:
            raise ValueError(f"{path}:{line_number}: invalid source level {text!r}") from error
        if level not in VALID_LEVELS:
            raise ValueError(f"{path}:{line_number}: invalid source level {level}")
        levels.append(level)

    if len(levels) != expected_count:
        raise ValueError(
            f"{path}: expected {expected_count} levels, found {len(levels)}"
        )
    return levels


def read_familiarity(path: Path, expected_count: int) -> list[int]:
    ranks: list[int] = []
    for line_number, raw in enumerate(path.read_text().splitlines(), 1):
        text = raw.strip()
        if not text:
            raise ValueError(f"{path}:{line_number}: missing familiarity rank")
        try:
            rank = int(text)
        except ValueError as error:
            raise ValueError(f"{path}:{line_number}: invalid familiarity rank {text!r}") from error
        if not 0 <= rank <= MAX_FAMILIARITY_RANK:
            raise ValueError(f"{path}:{line_number}: familiarity rank {rank} is out of range")
        ranks.append(rank)

    if len(ranks) != expected_count:
        raise ValueError(
            f"{path}: expected {expected_count} ranks, found {len(ranks)}"
        )
    return ranks


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--source-dir", type=Path, default=ROOT)
    parser.add_argument("--length", choices=("5", "6", "both"), default="both")
    args = parser.parse_args()

    lengths = LENGTHS if args.length == "both" else (int(args.length),)
    for length in lengths:
        build_length(args.source_dir, args.out_dir / str(length), length)


def build_length(source_dir: Path, out_dir: Path, length: int) -> None:
    tiers = {
        tier: set(read_words(source_dir / f"{wordlist_stem(length, tier)}.txt", length))
        for tier in (40, 70, 80)
    }

    if not tiers[40].issubset(tiers[70]) or not tiers[70].issubset(tiers[80]):
        raise ValueError("SCOWL tiers are not nested: expected 40 <= 70 <= 80")

    all_words = sorted(tiers[80])
    word_ids = {word: i for i, word in enumerate(all_words)}
    if len(all_words) >= 1 << 16:
        raise ValueError("more than 65,535 words; uint16 IDs are not sufficient")

    mask_bytes = (len(all_words) + 7) // 8
    tier40 = build_mask(word_ids, tiers[40], mask_bytes)
    tier70 = build_mask(word_ids, tiers[70], mask_bytes)
    levels = read_levels(source_dir / f"{wordlist_stem(length)}_levels.txt", len(all_words))
    familiarity = read_familiarity(
        source_dir / f"{wordlist_stem(length)}_familiarity.txt", len(all_words)
    )

    # The source level must be consistent with the three solver tiers.
    for word_id, word in enumerate(all_words):
        level = levels[word_id]
        if word in tiers[40]:
            minimum, maximum = 10, 40
        elif word in tiers[70]:
            minimum, maximum = 41, 70
        else:
            minimum, maximum = 71, 80
        if not minimum <= level <= maximum:
            raise ValueError(f"{word}: source level {level} is inconsistent with its tier")

    words_blob = "".join(all_words).encode("ascii")
    assert len(words_blob) == len(all_words) * length

    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "words.bin").write_bytes(words_blob)
    (out_dir / "tier40.bin").write_bytes(tier40)
    (out_dir / "tier70.bin").write_bytes(tier70)
    (out_dir / "level.bin").write_bytes(bytes(levels))
    (out_dir / "familiarity.bin").write_bytes(
        b"".join(rank.to_bytes(2, "little") for rank in familiarity)
    )

    print(f"wrote {out_dir / 'words.bin'}: {len(all_words)} words, {len(words_blob)} bytes")
    print(f"wrote {out_dir / 'tier40.bin'}: {len(tiers[40])} words, {len(tier40)} bytes")
    print(f"wrote {out_dir / 'tier70.bin'}: {len(tiers[70])} words, {len(tier70)} bytes")
    print(f"wrote {out_dir / 'level.bin'}: {len(levels)} bytes")
    print(f"wrote {out_dir / 'familiarity.bin'}: {len(familiarity) * 2} bytes")
    for tier in (40, 70, 80):
        print(f"  SCOWL size {tier}: {len(tiers[tier])} words")


if __name__ == "__main__":
    main()
