#!/usr/bin/env python3
"""Build the compact word table and tier masks for the static site.

The site uses SCOWL size 40 candidates first, widens to size 70, and finally
widens to size 80.  Size 70 supplies the allowed guesses while candidates are
still in 40 or 70; size 80 supplies both candidates and guesses at the last
stage.

Format (no headers):

    words.bin    all SCOWL size-80 words, five lowercase ASCII bytes each
    tier40.bin   one bitset, ceil(N / 8) bytes; bit i marks a size-40 word
    tier70.bin   one bitset, ceil(N / 8) bytes; bit i marks a size-70 word

Bit i lives in byte i // 8 at bit position i % 8.
"""

from __future__ import annotations

import argparse
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = ROOT / "site" / "data"

TIER40_WORDS = "scowl_40.txt"
TIER70_WORDS = "scowl_70.txt"
TIER80_WORDS = "scowl_80.txt"
SOURCE_FILES = (TIER40_WORDS, TIER70_WORDS, TIER80_WORDS)


def read_words(path: Path) -> list[str]:
    words: list[str] = []
    for line_number, raw in enumerate(path.read_text().splitlines(), 1):
        word = raw.strip()
        if not word:
            continue
        if len(word) != 5 or not word.isascii() or not word.isalpha() or word != word.lower():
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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--source-dir", type=Path, default=ROOT)
    args = parser.parse_args()

    tiers = {
        tier: set(read_words(args.source_dir / filename))
        for tier, filename in zip((40, 70, 80), SOURCE_FILES)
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

    words_blob = "".join(all_words).encode("ascii")
    assert len(words_blob) == len(all_words) * 5

    out_dir: Path = args.out_dir
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "words.bin").write_bytes(words_blob)
    (out_dir / "tier40.bin").write_bytes(tier40)
    (out_dir / "tier70.bin").write_bytes(tier70)

    print(f"wrote {out_dir / 'words.bin'}: {len(all_words)} words, {len(words_blob)} bytes")
    print(f"wrote {out_dir / 'tier40.bin'}: {len(tiers[40])} words, {len(tier40)} bytes")
    print(f"wrote {out_dir / 'tier70.bin'}: {len(tiers[70])} words, {len(tier70)} bytes")
    for tier in (40, 70, 80):
        print(f"  SCOWL size {tier}: {len(tiers[tier])} words")


if __name__ == "__main__":
    main()
