"""Times the viewer on a real recording, in Edge or Firefox: reading it in, a seek, and playback.

Usage: profile.py [--check] [--params QUERY] <edge|firefox> <recording.replay> [out.json]

--params adds QUERY to the page's URL, `maptext=0` to time what the native viewer draws
(crates/replay-native's --profile runs the same phases).

--check opens the page with ?check, which builds every draw list a second time from nothing and
counts the ones that differ from the kept one, and adds two phases: the free camera, and a pan on a
paused tick. It exits non-zero on any difference. The timings of a --check run mean nothing.

Run with `uv run -q --no-project --with playwright==1.62.0 python -I profile.py ...`, like
browser_shot.py. Serves this folder with serve.py and plays the recording through `?replay=`,
the way the deployed page gets one, so the recording is hard-linked into out/ first (same drive).

Phases:
- open: until the page first says ready, then until the whole file is read
- seek: the slider to the middle, until that tick is drawn and ready
- play: 20 s at 1x, then 20 s at 8x

For each phase it prints what main.mjs and worker.mjs noted (stats.mjs): count, total and max ms
per name. The page draws with software WebGL in Edge (no graphics card), so `draw` is slower than
on a real machine.
"""

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

HERE = Path(__file__).parent
PLAY_SECONDS = 20
LONG = 1_800_000

check = "--check" in sys.argv
args = [arg for arg in sys.argv[1:] if arg != "--check"]
params = ""
if "--params" in args:
	at = args.index("--params")
	params = "&" + args[at + 1]
	del args[at : at + 2]
browser_name, recording = args[:2]
out = Path(args[2]) if len(args) > 2 else HERE / "out" / f"profile-{browser_name}.json"

served = HERE / "out" / Path(recording).name
served.parent.mkdir(exist_ok=True)
if not served.exists():
	os.link(recording, served)

with socket.socket() as s:
	s.bind(("127.0.0.1", 0))
	port = s.getsockname()[1]
server = subprocess.Popen([sys.executable, "-I", str(HERE / "serve.py"), str(HERE), str(port)], stdout=subprocess.PIPE)
server.stdout.readline()


def diff(before, after):
	"""What each side noted between two replayStats() answers."""
	out = {}
	for side in ("page", "worker"):
		for name, (count, total, most) in after[side].items():
			c0, t0, _ = before[side].get(name, (0, 0, 0))
			if count > c0:
				out[f"{side} {name}"] = {"count": count - c0, "ms": round(total - t0), "max": round(most)}
	return out


def show(phase, seconds, noted):
	print(f"== {phase}: {seconds:.1f} s")
	for name, n in sorted(noted.items(), key=lambda kv: -kv[1]["ms"]):
		print(f"  {name:<22} {n['count']:>7} x {n['ms']:>9} ms  (max {n['max']} ms)")


report = {"browser": browser_name, "recording": str(recording), "phases": {}}
try:
	with sync_playwright() as playwright:
		match browser_name:
			case "edge":
				browser = playwright.chromium.launch(
					channel="msedge", args=["--use-angle=swiftshader", "--enable-unsafe-swiftshader"]
				)
			case "firefox":
				browser = playwright.firefox.launch()
			case _:
				sys.exit(f"unknown browser {browser_name}")
		page = browser.new_page(viewport={"width": 1280, "height": 800})
		page.on("pageerror", lambda err: print(f"page error: {err}", file=sys.stderr))
		ready = "document.title === 'ready' || document.title.startsWith('failed')"

		def stats():
			return page.evaluate("window.replayStats()")

		# (wait_for_function takes a returned Promise as true, so these poll from here instead)
		def wait_until(check, every):
			while not check(stats()):
				if page.title().startswith("failed"):
					sys.exit(f"the page says {page.title()}")
				time.sleep(every)

		def phase(name, began, before):
			after = stats()
			seconds = time.monotonic() - began
			noted = diff(before, after)
			report["phases"][name] = {"seconds": seconds, "noted": noted}
			show(name, seconds, noted)
			if check:
				was = before.get("check", {"lists": 0, "mismatched": 0})
				report["phases"][name]["check"] = {
					"lists": after["check"]["lists"] - was["lists"],
					"mismatched": after["check"]["mismatched"] - was["mismatched"],
				}
				print(f"  check: {report['phases'][name]['check']}")
			return after

		began = time.monotonic()
		page.goto(f"http://127.0.0.1:{port}/?paused&replay=out/{served.name}{'&check' if check else ''}{params}")
		page.wait_for_function(ready, timeout=LONG)
		# (only a failure counts: the title can be back on loading already, for the next tick)
		if page.title().startswith("failed"):
			sys.exit(f"the page says {page.title()}")
		first = time.monotonic() - began
		wait_until(lambda s: s["state"] == "done", 0.5)
		after = phase("open", began, {"page": {}, "worker": {}})
		report["phases"]["open"]["first_ready"] = first
		print(f"  (first ready after {first:.1f} s, {after['ticks']} ticks)")

		began = time.monotonic()
		page.evaluate("""() => {
			const seek = document.getElementById('seek');
			seek.value = seek.max / 2;
			seek.dispatchEvent(new Event('input'));
		}""")
		wait_until(lambda s: s["shown"] == s["index"] and page.title() == "ready", 0.1)
		after = phase("seek", began, after)

		for speed in (1, 8):
			page.select_option("#speed", str(speed))
			began = time.monotonic()
			before = after
			page.click("#play")
			page.wait_for_timeout(PLAY_SECONDS * 1000)
			page.click("#play")
			after = phase(f"play {speed}x", began, before)
			draws = report["phases"][f"play {speed}x"]["noted"].get("page draw", {}).get("count", 0)
			shows = report["phases"][f"play {speed}x"]["noted"].get("page show", {}).get("count", 0)
			print(f"  {draws / PLAY_SECONDS:.1f} draws/s, {shows / PLAY_SECONDS:.1f} ticks fetched/s")

		if check:
			# the free camera: the rect stays put, and the tick under it keeps changing
			page.select_option("#follow", "")
			page.select_option("#speed", "1")
			began = time.monotonic()
			before = after
			page.click("#play")
			page.wait_for_timeout(PLAY_SECONDS * 1000)
			page.click("#play")
			after = phase("free camera 1x", began, before)

			# a pan on a paused tick: new tiles come in and the tick stays
			began = time.monotonic()
			before = after
			box = page.locator("#map").bounding_box()
			x, y = box["x"] + box["width"] / 2, box["y"] + box["height"] / 2
			page.mouse.move(x, y)
			page.mouse.down()
			page.mouse.move(x - box["width"] / 3, y - box["height"] / 3, steps=20)
			page.mouse.up()
			wait_until(lambda s: s["shown"] == s["index"] and page.title() == "ready", 0.1)
			after = phase("paused pan", began, before)
		browser.close()
finally:
	server.terminate()

out.write_text(json.dumps(report, indent="\t"))
print(f"wrote {out}")
if check:
	bad = {name: p["check"] for name, p in report["phases"].items() if p.get("check", {}).get("mismatched")}
	checked = sum(p.get("check", {}).get("lists", 0) for p in report["phases"].values())
	print(f"check: {checked} lists compared")
	if bad:
		print(f"check FAILED: {bad}")
		print(json.dumps(after["check"]["first"], indent="\t"))
		sys.exit(1)
