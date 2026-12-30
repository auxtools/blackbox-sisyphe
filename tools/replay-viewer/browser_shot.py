"""Takes a picture of a viewer page once the page says it is ready, in Edge or Firefox.

Usage: browser_shot.py <edge|firefox> <url> <out.png> [width] [height]

Run with `uv run -q --no-project --with playwright==1.62.0 python -I browser_shot.py ...`:
1.62.0 is the version whose Firefox build is already downloaded on this machine. Edge is the
installed one. Edge's own --screenshot can't be used: its --virtual-time-budget does not wait for
the worker that reads the recording, so it photographed a page that had not opened it yet.
"""

import sys

from playwright.sync_api import sync_playwright

browser_name, url, out = sys.argv[1:4]
width = int(sys.argv[4]) if len(sys.argv) > 4 else 224
height = int(sys.argv[5]) if len(sys.argv) > 5 else 224

with sync_playwright() as playwright:
	match browser_name:
		case "edge":
			# swiftshader is the software renderer, so this needs no graphics card
			browser = playwright.chromium.launch(
				channel="msedge", args=["--use-angle=swiftshader", "--enable-unsafe-swiftshader"]
			)
		case "firefox":
			browser = playwright.firefox.launch()
		case _:
			sys.exit(f"unknown browser {browser_name}")
	page = browser.new_page(viewport={"width": width, "height": height})
	page.goto(url)
	# main.mjs sets the title to 'ready' once every sheet is drawn, or 'failed: why'
	# a whole round takes Edge about 40 s to read in
	page.wait_for_function("document.title === 'ready' || document.title.startsWith('failed')", timeout=300_000)
	if page.title() != "ready":
		sys.exit(f"the page says {page.title()}")
	page.screenshot(path=out)
	# a shader the driver rejects is drawn as a copy of its input, so the picture shows no filter
	# and still looks fine; with filters on, a picture made that way is not one to compare against
	if "filters=0" not in url:
		drawn = page.evaluate("window.replayStats().then((s) => s.renderer)")
		# the filters the page chose not to draw (a mask that is not in view) are not failures;
		# compare.ps1 checks the native viewer skips the same ones
		for note in drawn["notes"]:
			print(f"note: {note}")
		if drawn["passFailed"] or drawn["passFallbacks"] or drawn["glFailN"]:
			print(f"failed shader programs: {drawn['passFailed']}, {drawn['glFail']}", file=sys.stderr)
			browser.close()
			sys.exit(3)
	browser.close()
