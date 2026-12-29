"""Collect JS/CSS requests from the built docs site with Python Playwright."""
import json
import os
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import sync_playwright

root = Path("docs-dist").resolve()
origin = "http://localhost/"
pages = sorted(f.relative_to(root).as_posix() for f in root.rglob("index.html"))
assert pages
requests = []
trace = {}


def serve(route):
    if not route.request.url.startswith(origin):
        return route.abort()
    file = (root / urlsplit(route.request.url).path.lstrip("/")).resolve()
    if file.is_dir():
        file = file / "index.html"
    if not file.is_relative_to(root) or not file.is_file():
        return route.fulfill(status=404, body="missing")
    if file.suffix in (".js", ".css"):
        requests.append([str(file.relative_to(root)), file.stat().st_size])
    route.fulfill(path=file)


with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.getenv("WAKE_SYSTEM_BROWSER_PATH", "/usr/bin/chromium"))
    page = browser.new_page(service_workers="block")
    page.route("**/*", serve)
    for path in pages:
        requests = []
        page.goto(origin + path.removesuffix("index.html"))
        page.wait_for_function("document.querySelector('#root')?.innerText.length > 50", timeout=8000)
        page.wait_for_load_state("load")
        assert requests, path
        trace[path] = requests
    browser.close()
print(json.dumps(trace, separators=(",", ":")))
