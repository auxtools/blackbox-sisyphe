"""Compares two pictures of the demo map pixel by pixel and exits 1 on any difference.

Usage: diff_pictures.py <expected.png> <actual.png> [side_by_side.png] [--tolerance N]

The optional third picture is the two pictures and their difference, scaled up. With
--tolerance, a pixel counts as different only when some channel is off by more than N of 255,
seeker's own rule for comparing two renderers.
"""

import sys

from PIL import Image, ImageChops

TILE = 32

args = sys.argv[1:]
tolerance = 0
if "--tolerance" in args:
	at = args.index("--tolerance")
	tolerance = int(args[at + 1])
	del args[at : at + 2]

expected = Image.open(args[0]).convert("RGB")
actual = Image.open(args[1]).convert("RGB")
if expected.size != actual.size:
	sys.exit(f"the pictures are {expected.size} and {actual.size}")

diff = ImageChops.difference(expected, actual)
width, height = diff.size
bad = []
for y in range(height):
	for x in range(width):
		worst = max(diff.getpixel((x, y)))
		if worst > tolerance:
			bad.append((x, y, worst))
print(f"{len(bad)} of {width * height} pixels differ")
print(f"largest channel difference {max((d for *_, d in bad), default=0)}")

# BYOND counts tiles from the bottom left, a picture from the top left
tiles = {}
for x, y, d in bad:
	tile = (x // TILE + 1, (height - 1 - y) // TILE + 1)
	count, worst = tiles.get(tile, (0, 0))
	tiles[tile] = (count + 1, max(worst, d))
for tile, (count, worst) in sorted(tiles.items()):
	print(f"tile {tile}: {count} pixels, worst {worst}")

if len(args) > 2:
	loud = diff.point(lambda value: 255 if value > tolerance else 0)
	sheet = Image.new("RGB", (width * 3, height))
	for index, picture in enumerate((expected, actual, loud)):
		sheet.paste(picture, (index * width, 0))
	scale = 3 if width * height < 1_000_000 else 1
	sheet.resize((sheet.width * scale, sheet.height * scale), Image.NEAREST).save(args[2])

sys.exit(1 if bad else 0)
