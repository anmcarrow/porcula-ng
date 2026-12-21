import functools
import http.server
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUILD = ROOT / "scripts/build-website.py"
CHECK = ROOT / "scripts/check-website.py"


class WebsiteTests(unittest.TestCase):
    def test_build_links_and_project_path(self):
        with tempfile.TemporaryDirectory() as directory:
            site = Path(directory) / "porcula-ng"
            subprocess.run([sys.executable, BUILD, site], check=True)
            subprocess.run([sys.executable, CHECK, site], check=True)
            self.assertEqual(
                {p.relative_to(site).as_posix() for p in site.rglob("*") if p.is_file()},
                {"index.html", "guide/index.html", "assets/site.css", "assets/logo.png", "assets/screenshot.png"},
            )
            handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=directory)
            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
                thread = threading.Thread(target=server.serve_forever)
                thread.start()
                try:
                    base = f"http://127.0.0.1:{server.server_port}/porcula-ng/"
                    for path in ("", "guide/", "assets/site.css", "assets/logo.png", "assets/screenshot.png"):
                        with urllib.request.urlopen(base + path) as response:
                            self.assertEqual(response.status, 200, path)
                            self.assertTrue(response.read(), path)
                finally:
                    server.shutdown()
                    thread.join()

    def test_checks_reject_broken_links_and_nonempty_output(self):
        with tempfile.TemporaryDirectory() as directory:
            site = Path(directory) / "site"
            subprocess.run([sys.executable, BUILD, site], check=True)
            self.assertNotEqual(subprocess.run([sys.executable, BUILD, site], capture_output=True).returncode, 0)
            (site / "guide/index.html").write_text('<a href="../missing.html">broken</a>', encoding="utf-8")
            result = subprocess.run([sys.executable, CHECK, site], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing", result.stderr)


if __name__ == "__main__":
    unittest.main()
