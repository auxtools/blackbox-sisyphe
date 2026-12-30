"""Checks that stepping to a tick draws the same picture as opening on it, in Edge.

Usage: step_check.py <recording.replay> <tick> [steps]

Run with `uv run -q --no-project --with playwright==1.62.0 --with pillow python -I step_check.py ...`.

The worker sends each frame answer with only what the page does not hold yet (mirror.mjs). One
page opens `steps` ticks early (20 by default) and presses `.` until it reaches `tick`, so all but
its first answer carry only changes. The other opens on `tick`, from a whole answer. Both are
paused, so their clocks match, and the map is compared pixel by pixel with diff_pictures.py; any
difference exits 1. A glide slower than the 4 ticks a page plays before the one it opens on can
still differ, so pick a tick where nothing has been gliding for long.
"""

import os
import socket
import subprocess
import sys
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

HERE = Path(__file__).parent
LONG = 600_000

recording = sys.argv[1]
tick = int(sys.argv[2])
steps = int(sys.argv[3]) if len(sys.argv) > 3 else 20

served = HERE / "out" / Path(recording).name
served.parent.mkdir(exist_ok=True)
if not served.exists():
	os.link(recording, served)

with socket.socket() as s:
	s.bind(("127.0.0.1", 0))
	port = s.getsockname()[1]
server = subprocess.Popen([sys.executable, "-I", str(HERE / "serve.py"), str(HERE), str(port)], stdout=subprocess.PIPE)
server.stdout.readline()

try:
	with sync_playwright() as playwright:
		browser = playwright.chromium.launch(
			channel="msedge", args=["--use-angle=swiftshader", "--enable-unsafe-swiftshader"]
		)

		def opened(at):
			page = browser.new_page(viewport={"width": 640, "height": 480})
			page.goto(f"http://127.0.0.1:{port}/?paused&replay=out/{served.name}&tick={at}")
			settle(page)
			return page

		# drawn, on the tick the clock is on, with every sheet in
		def settle(page):
			for _ in range(LONG // 100):
				if page.title().startswith("failed"):
					sys.exit(f"the page says {page.title()}")
				s = page.evaluate("window.replayStats ? window.replayStats() : null")
				if s and s["shown"] == s["index"] and page.title() == "ready":
					return
				time.sleep(0.1)
			sys.exit("the page never settled")

		stepped = opened(tick - steps)
		for _ in range(steps):
			stepped.keyboard.press("Period")
			settle(stepped)
		jumped = opened(tick)
		pictures = {}
		for name, page in (("stepped", stepped), ("jumped", jumped)):
			pictures[name] = HERE / "out" / f"step_check_{name}.png"
			page.locator("#map").screenshot(path=pictures[name])
		browser.close()
finally:
	server.terminate()

diff = subprocess.run(
	[
		sys.executable,
		"-I",
		str(HERE / "diff_pictures.py"),
		str(pictures["jumped"]),
		str(pictures["stepped"]),
		str(HERE / "out" / "step_check_compare.png"),
	]
)
sys.exit(diff.returncode)
