"""Run the packaged Vellum web studio in an isolated headless browser."""

import functools
import http.server
import os
import re
import shutil
import subprocess
import sys
import threading
from pathlib import Path


def main():
    site = Path(sys.argv[1])
    browser = shutil.which("google-chrome") or shutil.which("chromium")
    if browser is None:
        sys.exit("Install Google Chrome or Chromium to smoke-test the web studio.")
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=site)
    env = dict(os.environ)
    for name in ("WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "XDG_SESSION_TYPE", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(name, None)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            page = subprocess.run(
                [
                    browser, "--headless", "--ozone-platform=x11", "--disable-gpu",
                    "--disable-dev-shm-usage", "--disable-background-networking",
                    "--disable-component-update", "--no-first-run",
                    f"--user-data-dir={site.parent / 'chrome'}", "--dump-dom",
                    "--virtual-time-budget=10000",
                    f"http://127.0.0.1:{server.server_port}/studio/?template=bin",
                ],
                env=env, capture_output=True, text=True, timeout=120, check=False,
            )
        except subprocess.TimeoutExpired as error:
            print((error.stderr or b"").decode(errors="replace"), file=sys.stderr)
            sys.exit("The browser timed out while opening the packaged web studio.")
        finally:
            server.shutdown()
    if page.returncode or not re.search(r'data-testid="label-svg"[^>]*>\s*<svg\b', page.stdout):
        print(page.stderr, file=sys.stderr)
        sys.exit("The packaged web studio did not render its label preview.")
    print("Packaged web studio rendered its label preview.")


if __name__ == "__main__":
    main()
