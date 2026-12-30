"""Serves a folder over HTTP on 127.0.0.1, for opening the viewer locally.

Usage: serve.py [root] [port] [--rate BYTES_PER_SECOND]   (root defaults to this folder, port to 8765)

A plain file server: modules, workers and WebAssembly don't load from file://. It exists only
because Python's own server takes content types from the Windows registry, which here sends .mjs as
text/plain, and a browser refuses to run that as a module.

--rate slows every response down, to watch a recording play while it downloads.
"""

import argparse
import functools
import http.server
import time
from pathlib import Path
from typing import ClassVar

parser = argparse.ArgumentParser()
parser.add_argument("root", nargs="?", default=str(Path(__file__).parent))
parser.add_argument("port", nargs="?", type=int, default=8765)
parser.add_argument("--rate", type=int, default=0)
args = parser.parse_args()

TICK_SECONDS = 0.05


class Handler(http.server.SimpleHTTPRequestHandler):
	extensions_map: ClassVar[dict[str, str]] = {
		**http.server.SimpleHTTPRequestHandler.extensions_map,
		".mjs": "text/javascript",
		".js": "text/javascript",
		".wasm": "application/wasm",
	}

	def end_headers(self):
		self.send_header("Cross-Origin-Opener-Policy", "same-origin")
		self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
		super().end_headers()

	def copyfile(self, source, outputfile):
		if not args.rate:
			return super().copyfile(source, outputfile)
		piece = max(1, int(args.rate * TICK_SECONDS))
		while data := source.read(piece):
			outputfile.write(data)
			outputfile.flush()
			time.sleep(TICK_SECONDS)


handler = functools.partial(Handler, directory=args.root)
print(f"http://127.0.0.1:{args.port}/", flush=True)
http.server.ThreadingHTTPServer(("127.0.0.1", args.port), handler).serve_forever()
