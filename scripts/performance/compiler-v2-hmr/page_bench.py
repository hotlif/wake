"""Run Wake's watcher, dev server, HTTP patch and self-accepted HMR in Chromium."""
from contextlib import contextmanager
from hashlib import sha256
import argparse
import json
import os
from pathlib import Path
from queue import Queue
import random
import subprocess
import tempfile
import threading
import time
from urllib.parse import urljoin, urlsplit

from playwright.sync_api import sync_playwright

# Observe the application DOM. Never replace the HMR client or mock the transport.
# Proving the new event handler works also rules out a label-only update.
ARM = """version => {
  const button = document.getElementById('status');
  window.probeCompletion = new Promise(resolve => {
    const observer = new MutationObserver(() => {
      if (button.textContent !== version) return;
      clearTimeout(timer);
      observer.disconnect();
      button.click();
      resolve([button.dataset.clicked, window.probeNonce, window.fixtureLeaves]);
    });
    const timer = setTimeout(() => {observer.disconnect(); resolve(['timeout']);}, 10000);
    observer.observe(button, {subtree: true, childList: true, characterData: true});
  });
}"""


def source(version):
    return f"""module.hot.accept();
const button = document.getElementById('status');
button.textContent = '{version}';
button.onclick = () => {{ button.dataset.clicked = '{version}'; }};
"""


def fixture(root, leaves):
    src = root / 'src'
    src.mkdir()
    (root / 'index.html').write_text(
        '<!doctype html><html><head><link rel="icon" href="data:,"></head>'
        '<body><button id="status"></button></body></html>')
    entry = []
    for i in range(leaves):
        path = f'm{i:06d}.js'
        entry.append(f"import './{path}';")
        (src / path).write_text(
            f"window.fixtureLeaves = (window.fixtureLeaves || 0) + 1; /*{i}*/")
    entry.append("import './view.js';")
    (src / 'index.js').write_text('\n'.join(entry))
    view = src / 'view.js'
    view.write_text(source('v000000'))
    return view


@contextmanager
def server(binary, root):
    env = dict(os.environ, WAKE_DEV_MODULE_HOT='1')
    env.pop('WAKE_TIMING', None)
    with tempfile.TemporaryFile(mode='w+t') as stderr:
        proc = subprocess.Popen([binary, root], stdout=subprocess.PIPE, stderr=stderr,
                                stdin=subprocess.PIPE, text=True, env=env)
        messages = Queue()

        def pump():
            for line in proc.stdout:
                messages.put(line.split())
            messages.put(None)

        threading.Thread(target=pump, daemon=True).start()
        try:
            initial = url = None
            while initial is None or url is None:
                parts = messages.get(timeout=25)
                if not parts:
                    raise RuntimeError('server exited during startup')
                if parts[0] == 'listen':
                    url = parts[1]
                if parts[:2] == ['built', 'true']:
                    initial = int(parts[2])
            yield url, initial, messages
        except BaseException:
            stderr.seek(0)
            print(stderr.read()[-1200:], flush=True)
            raise
        finally:
            if proc.poll() is None:
                proc.stdin.close()
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
            if proc.returncode:
                raise RuntimeError(f'server exit {proc.returncode}')


def trial(browser, binary, leaves, edits, warmups):
    with tempfile.TemporaryDirectory(prefix='wake-page-') as project:
        root = Path(project)
        view = fixture(root, leaves)
        with server(binary, root) as (url, modules, built):
            if modules != leaves + 2:
                raise ValueError(f'expected {leaves+2} modules, got {modules}')
            page = browser.new_page()
            errors, frames, patches, navigations = [], [], [], []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.on("framenavigated", lambda frame: navigations.append(frame.url))

            def observe(socket):
                socket.on("framereceived", lambda data: frames.append(
                    (time.monotonic_ns(), json.loads(data))))

            def receive(response):
                if '/__wake/patch-' in response.url:
                    patches.append((time.monotonic_ns(), response.url, response.status))

            page.on("websocket", observe)
            page.on("response", receive)
            rows = []
            try:
                page.goto(url, wait_until='load', timeout=10000)
                page.wait_for_function(
                    "() => document.getElementById('status')?.textContent === 'v000000'",
                    timeout=5000)
                expiry = time.monotonic() + 5
                while not frames and time.monotonic() < expiry:
                    page.wait_for_timeout(10)
                if [r['type'] for _, r in frames] != ['ready']:
                    raise ValueError(f'expected a ready frame {frames}')
                frames.clear()
                nonce = page.evaluate("() => (window.probeNonce = crypto.randomUUID())")
                token = None
                for step in range(edits + warmups):
                    version = f'v{step+1:06d}'
                    contents = source(version)
                    page.evaluate(ARM, version)
                    t0 = time.monotonic_ns()
                    view.write_text(contents)
                    written = time.monotonic_ns()
                    result = page.evaluate('() => window.probeCompletion')
                    done = time.monotonic_ns()
                    if result != [version, nonce, leaves] or errors or len(navigations) != 1:
                        raise ValueError((result, errors, navigations, frames, patches))
                    row = built.get(timeout=5)
                    if not row or row[:3] != ['built', 'false', str(modules)]:
                        raise ValueError(f'expected a single rebuild, got {row}')
                    if len(frames) != 1 or len(patches) != 1:
                        raise ValueError((frames, patches))
                    ws, frame = frames.pop()
                    http, path, status = patches.pop()
                    if (frame['type'] != 'module' or status != 200 or
                            path != urljoin(url, frame['url']) or
                            urlsplit(path).netloc != urlsplit(url).netloc or
                            (token is not None and token != frame['from']) or
                            frame['to'] == frame['from']):
                        raise ValueError((frame, path, status))
                    token = frame['to']
                    rows.append(dict(step=step, warmup=step < warmups,
                                     write_ns=written-t0, ws_ns=ws-t0,
                                     http_ns=http-t0, usable_ns=done-t0,
                                     server_ms=float(row[4]), updated=int(row[3]),
                                     modules=modules, module_id=frame['id'], status=status,
                                     version=version, patch=urlsplit(path).path))
                return rows
            except BaseException:
                print('observed events', errors, frames, patches, navigations, flush=True)
                raise
            finally:
                page.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', action='append', required=True, help='label=path')
    parser.add_argument('--chromium', default='/usr/bin/chromium')
    parser.add_argument('--pairs', type=int, default=8)
    parser.add_argument('--edits', type=int, default=12)
    parser.add_argument('--warmups', type=int, default=3)
    parser.add_argument('--leaves', type=int, default=128)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    programs = {name: Path(path).resolve() for name, path in
                (item.split('=', 1) for item in args.bin)}
    if len(programs) != len(args.bin) or min(args.leaves,args.pairs,args.edits) < 1:
        parser.error('unique labels and positive counts required')
    hashes = {label: sha256(path.read_bytes()).hexdigest() for label,path in programs.items()}
    with args.out.open('x') as out, sync_playwright() as engine:
        browser = engine.chromium.launch(executable_path=args.chromium, headless=True,
                                         args=['--disable-background-networking'])
        try:
            for pair in range(args.pairs):
                order = list(programs)
                random.Random(f'wake/page/{pair//2}').shuffle(order)
                if pair % 2:
                    order.reverse()
                for label in order:
                    data = trial(browser, programs[label], args.leaves, args.edits, args.warmups)
                    record = dict(stage=label, pair=pair, chromium=browser.version,
                                  binary=hashes[label], leaves=args.leaves, data=data)
                    print(json.dumps(record, separators=(',', ':')), file=out, flush=True)
                    print(pair, label, len(data), 'DOM changes verified', flush=True)
        finally:
            browser.close()


if __name__ == '__main__':
    main()
