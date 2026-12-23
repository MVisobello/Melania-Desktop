#!/usr/bin/env python3
"""Locate one explicit temporary LightDM session label in a QMP screenshot."""
from __future__ import annotations

import csv
import io
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Word:
    text: str
    x: int
    y: int
    w: int
    h: int

    @property
    def middle(self) -> float:
        return self.y + self.h / 2


def candidates(tsv: str, mode: str, region: tuple[int, int, int, int]) -> list[tuple[int, int]]:
    if mode not in {"native", "labwc"}:
        raise ValueError("unapproved session")
    x0, y0, x1, y1 = region
    if not (0 <= x0 < x1 <= 1280 and 0 <= y0 < y1 <= 800):
        raise ValueError("menu region outside supported viewport")
    words: list[Word] = []
    for row in csv.DictReader(io.StringIO(tsv), delimiter="\t"):
        if row.get("level") != "5" or not row.get("text", "").strip():
            continue
        w = Word(re.sub(r"[^a-z]", "", row["text"].casefold()),
                 *(int(row[k]) for k in ("left", "top", "width", "height")))
        if w.text and x0 <= w.x < w.x + w.w <= x1 and y0 <= w.y < w.y + w.h <= y1:
            words.append(w)
    result: set[tuple[int, int]] = set()
    for a in words:
        if a.text != "melania":
            continue
        # The labwc terminal 'c' is consistently recognized as 'e'
        # on Mint's real menu. Accept that one known alternate only
        # when the full test-only suffix is also present on its row.
        row = sorted((b for b in words if b.x >= a.x + a.w
                      and abs(a.middle - b.middle) <= min(a.h,b.h) * .55),
                     key=lambda w: w.x)
        row = row[:3]
        if len(row) != 3:
            continue
        label, vm, purpose = row
        allowed = {"native"} if mode == "native" else {"labwc", "labwe"}
        expected = "acceptance" if mode == "native" else "fallback"
        if label.text not in allowed or vm.text != "vm" or purpose.text != expected:
            continue
        if not all(0 <= right.x - (left.x + left.w) <= 35
                   for left, right in zip([a, label, vm], [label, vm, purpose])):
            continue
        result.add(((a.x + purpose.x + purpose.w) // 2, int((a.middle + label.middle) / 2)))
    return sorted(result)


def locate(frame: Path, mode: str, region: tuple[int, int, int, int]) -> tuple[int, int]:
    with frame.open("rb") as f:
        if f.readline().strip() != b"P6" or f.readline().split() != [b"1280", b"800"]:
            raise ValueError("frame is not the expected QMP display")
    options = candidates(subprocess.check_output(
        ["tesseract", str(frame), "stdout", "--psm", "11", "tsv"],
        text=True, stderr=subprocess.DEVNULL, timeout=20), mode, region)
    # Mint highlights the selected row blue. Tesseract can miss its white
    # lettering in the original screenshot; recover contrast using the red
    # channel, without changing geometry or weakening the candidate checks.
    # Never use the alternate OCR to resolve an already ambiguous result.
    if not options:
        contrast = subprocess.check_output(
            ["convert", str(frame), "-channel", "R", "-separate", "+channel",
             "-threshold", "50%", "-negate", "png:-"], timeout=20)
        # Sparse-text OCR can still discard a highlighted row when a menu
        # mixes dark and light backgrounds. Try automatic page segmentation
        # only if the contrast pass has no candidate; never resolve ambiguity.
        for psm in ("11", "3"):
            options = candidates(subprocess.check_output(
                ["tesseract", "stdin", "stdout", "--psm", psm, "tsv"],
                input=contrast, stderr=subprocess.DEVNULL, timeout=20).decode("utf-8"), mode, region)
            if options:
                break
    if len(options) != 1:
        raise ValueError("session label absent or ambiguous")
    return options[0]


if __name__ == "__main__":
    if len(sys.argv) != 7:
        raise SystemExit("usage: greeter-choice.py FRAME MODE X0 Y0 X1 Y1")
    print(*locate(Path(sys.argv[1]), sys.argv[2], tuple(map(int, sys.argv[3:]))))
