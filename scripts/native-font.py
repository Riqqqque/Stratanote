"""Regenerate native/fonts/Inter.ttf with fonttools 4.69.1 and brotli 1.2.1.

Run after npm ci. Normal desktop builds use the checked-in TTF and need no Python.
"""
from hashlib import sha256
from io import BytesIO
from pathlib import Path

from fontTools.ttLib import TTFont


root = Path(__file__).resolve().parents[1]
source = root / "node_modules/@fontsource-variable/inter/files/inter-latin-wght-normal.woff2"
destination = root / "native/fonts/Inter.ttf"

# Rewrap the shipped TrueType outlines without modifying the character set,
# weights, original timestamps, family names or license information.
with TTFont(source, recalcTimestamp=False) as font:
    font.flavor = None
    output = BytesIO()
    font.save(output)
    output.seek(0)
    with TTFont(output, checkChecksums=2) as converted:
        if converted.getBestCmap() != font.getBestCmap():
            raise ValueError("Inter character set changed")
        if converted["name"].getDebugName(1) != "Inter" or not any(
            (axis.axisTag, axis.minValue, axis.maxValue) == ("wght", 100, 900)
            for axis in converted["fvar"].axes
        ):
            raise ValueError("Expected Inter Variable with weights 100–900")
    data = output.getvalue()

destination.parent.mkdir(parents=True, exist_ok=True)
if not destination.exists() or destination.read_bytes() != data:
    destination.write_bytes(data)
print("Inter.ttf SHA-256", sha256(data).hexdigest())
