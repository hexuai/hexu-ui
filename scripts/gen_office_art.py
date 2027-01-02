"""Pack three registered studio plates and three RGBA character sheets.

Run with uv run scripts/gen_office_art.py path/to/masters. Input sheets in
reading order contain walk (4), type (2), point (2), wave (2), cheer (2),
rest, sip, consider and sleep. The build only reads the committed WebP files.
"""

# /// script
# requires-python = ">=3.12"
# dependencies = ["pillow==13.0.0"]
# ///

import argparse
from pathlib import Path

from PIL import Image

OUT = Path(__file__).resolve().parents[1] / "assets/office"
CELL = 144
SHEETS = ["crew", "scout", "sage"]


def generate(masters: Path) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for name in ["day", "studio", "night"]:
        plate = Image.open(masters / f"{name}.png")
        assert plate.height == 941 and abs(plate.width - 1672) <= 1
        plate.resize((1672, 941), Image.Resampling.LANCZOS).save(
            OUT / f"{name}.webp", quality=94, method=6
        )

    atlas = Image.new("RGBA", (4 * CELL, 4 * CELL * len(SHEETS)))
    for role, name in enumerate(SHEETS):
        sheet = Image.open(masters / f"{name}.png")
        assert sheet.mode == "RGBA" and sheet.width == 1216
        # Suppress faint matte noise without cutting off small pose accents.
        sheet.putalpha(sheet.getchannel("A").point([max(0, (a - 64) * 255 // 191) for a in range(256)]))
        for n in range(16):
            row, col = divmod(n, 4)
            x, y = col * 304, row * 324
            frame = sheet.crop((x, y, x + 304, y + 324))
            bounds = frame.getchannel("A").point([255 * (a > 96) for a in range(256)]).getbbox()
            assert bounds and min(bounds[:2]) > 0 and bounds[2] < 304 and bounds[3] < 324
            # Align the ground line per row, preserving the jump in frame 11.
            ground = ([284, 616, 939, 1266] if role == 0 else [295, 632, 957, 1283])[row]
            frame = frame.resize((128, 136), Image.Resampling.LANCZOS)
            atlas.paste(frame, (col * CELL + 8, (role * 4 + row) * CELL + 138 - round((ground-y)*136/324)))
    atlas.save(OUT / "agents.webp", lossless=True, method=6)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("masters", type=Path)
    generate(parser.parse_args().masters)
