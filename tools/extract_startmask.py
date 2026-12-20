"""Convert AssetStudio's exported RandomStart texture to the atlas overlay.
Usage: python3 tools/extract_startmask.py /path/to/RandomStart.png
Requires Pillow. AssetStudio exports with flip=true, so row 0 is north (+Z).
The game's RandomStart.IsStartPointValid accepts green > 0.5.
"""

# This exported texture uses north-first rows; preserve its orientation when producing the spawn mask.
from pathlib import Path
from game_layout import game_root, bundle_dir, find_bundle, dotnet
import sys
from PIL import Image

image = Image.open(sys.argv[1]).convert("RGBA")
if not (image.size == (512, 512)):
    raise ValueError('Unexpected game data: image.size == (512, 512)')
mask = bytes(1 if p[1] > 127 else 0 for p in image.getdata())
out = Path(__file__).resolve().parents[1] / "data/lifepod-start-mask.bin"
out.write_bytes(mask)
print(sum(mask), "valid 8 x 8 metre pixels")
