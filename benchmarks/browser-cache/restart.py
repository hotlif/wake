"""Replay docs payloads as Wake versioned preloads through a real Chromium worker."""
import hashlib
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from playwright.sync_api import sync_playwright

trace = json.loads(Path(sys.argv[1]).read_text())
source = Path(sys.argv[2] if len(sys.argv) > 2 else "crates/wake_app/src/asset_delivery")
budget = 512 * 1024
worker = (f"const MAX_CACHE_BYTES = {budget};\n".encode()
          + (source / "worker.js").read_bytes() + b"\n" + (source / "cache.js").read_bytes())
assets = {}
pages = []
for requests in trace.values():
    links = []
    for name, size in requests:
        assert Path(name).name == name and name.endswith((".css", ".js"))
        body = (Path("docs-dist") / name).read_bytes()
        assert len(body) == size
        url = "/assets/startup/" + name + "?wake=" + hashlib.sha256(body).hexdigest()[:32]
        kind = "style" if name.endswith(".css") else "script"
        assets[url] = ("text/css" if kind == "style" else "text/javascript", body)
        links.append([kind, url])
    pages.append(links)

downloads = []


class Server(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/":
            mime, body = "text/html", b"<!DOCTYPE html><body>"
        elif self.path == "/wake-sw.js":
            mime, body = "text/javascript", worker
        elif self.path in assets:
            mime, body = assets[self.path]
            downloads.append(len(body))
        else:
            return self.send_error(404)
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


server = ThreadingHTTPServer(("127.0.0.1", 0), Server)
Thread(target=server.serve_forever, daemon=True).start()
origin = f"http://127.0.0.1:{server.server_port}/"
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.getenv("WAKE_SYSTEM_BROWSER_PATH", "/usr/bin/chromium"))
    page = browser.new_page()
    client = page.context.new_cdp_session(page)
    client.send("ServiceWorker.enable")
    page.goto(origin)
    page.evaluate("async () => { await navigator.serviceWorker.register('/wake-sw.js'); await navigator.serviceWorker.ready }")
    for i, links in enumerate(pages):
        if i and i % 12 == 0:
            page.wait_for_timeout(150)
            client.send("ServiceWorker.stopAllWorkers")
        page.goto(origin)
        assert page.evaluate("!!navigator.serviceWorker.controller")
        page.evaluate("""links => Promise.all(links.map(([kind, url]) => new Promise((ok, fail) => {
          const link = document.createElement('link')
          link.rel = 'preload'
          link.as = kind
          link.href = url
          link.onload = () => ok()
          link.onerror = () => fail(new Error(url))
          document.head.append(link)
        })))""", links)
    page.wait_for_timeout(300)
    used = page.evaluate("""async () => {
      const cache = await caches.open('wake-v84:' + location.href)
      return (await cache.keys()).reduce((n, r) => n + Number(r.headers.get('x-wake-decoded-bytes')), 0)
    }""")
    assert 0 < used <= budget
    print(dict(pages=len(pages), requests=sum(map(len, pages)), downloads=len(downloads),
               decoded_bytes=sum(downloads), cached_bytes=used))
    browser.close()
server.shutdown()
