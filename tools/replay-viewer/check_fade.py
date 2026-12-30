"""Checks pictures of a linear animate() fade against the color DM's numbers say it has.

Usage: check_fade.py <before.png> <after.png> <fade_ms> <elapsed_ms>=<shot.png>...

before is the fading thing at full alpha and after is the ground once it is gone, so nothing
about the icon has to be known. Each shot was taken elapsed_ms after the fade started, which
the caller works out from the recording's tick times and DM's world.time, never from what the
viewer exported. The canvas has no alpha, so a shot shows the thing composited over the
ground: after + (before - after) * alpha / 255, with alpha = 255 - trunc(255 * f) as seeker
blends it. Exits non-zero on any shot off by more than one alpha level.
"""

import sys

from PIL import Image


def pixels(path):
	with Image.open(path) as image:
		return list(image.convert("RGB").get_flattened_data())


before_path, after_path, fade_ms = sys.argv[1], sys.argv[2], float(sys.argv[3])
before, after = pixels(before_path), pixels(after_path)
# the pixel and channel where the thing and the ground differ most
spread, at, channel = max(
	(abs(b[c] - a[c]), i, c) for i, (b, a) in enumerate(zip(before, after, strict=True)) for c in range(3)
)
if spread < 64:
	sys.exit(f"the thing and the ground differ by {spread} at most, too little to see a fade")
level = spread / 255
failed = 0
for arg in sys.argv[4:]:
	elapsed, path = arg.split("=", 1)
	f = float(elapsed) / fade_ms
	# a moment outside the fade shows the ground or the unfaded thing whether the
	# animation drew or not, so it would test nothing
	if not 0 < f < 1:
		sys.exit(f"{elapsed} ms is outside the {fade_ms} ms fade; the ticks came too far apart")
	alpha = 255 - int(255 * f)
	wanted = after[at][channel] + (before[at][channel] - after[at][channel]) * alpha / 255
	got = pixels(path)[at][channel]
	ok = abs(got - wanted) <= level + 1
	failed |= not ok
	print(f"{'ok ' if ok else 'BAD'} {elapsed:>6} ms  alpha {alpha:3}  wanted {wanted:6.1f}  got {got:3}  {path}")
sys.exit(failed)
