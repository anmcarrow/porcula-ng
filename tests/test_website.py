import functools
import http.server
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.request
import xml.etree.ElementTree as ET
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUILD = ROOT / "scripts/build-website.py"
CHECK = ROOT / "scripts/check-website.py"
PUBLIC = "https://anmcarrow.github.io/porcula-ng/"


class Metadata(HTMLParser):
    def __init__(self):
        super().__init__()
        self.values = {}

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "meta" and "content" in attrs:
            self.values[attrs.get("property", attrs.get("name"))] = attrs["content"]


class WebsiteTests(unittest.TestCase):
    def test_build_links_and_project_path(self):
        with tempfile.TemporaryDirectory() as directory:
            site = Path(directory) / "porcula-ng"
            subprocess.run([sys.executable, BUILD, site], check=True)
            subprocess.run([sys.executable, CHECK, site], check=True)
            self.assertEqual(
                {p.relative_to(site).as_posix() for p in site.rglob("*") if p.is_file()},
                {"index.html", "guide/index.html", "assets/site.css", "assets/logo.png",
                 "assets/screenshot.png", "assets/social-card.png", "sitemap.xml"},
            )
            locations = ET.parse(site / "sitemap.xml").getroot().findall(
                "{http://www.sitemaps.org/schemas/sitemap/0.9}url/"
                "{http://www.sitemaps.org/schemas/sitemap/0.9}loc"
            )
            self.assertEqual({element.text for element in locations}, {PUBLIC, PUBLIC + "guide/"})
            image = (site / "assets/social-card.png").read_bytes()
            self.assertEqual(image[:8], b"\x89PNG\r\n\x1a\n")
            self.assertEqual(struct.unpack(">II", image[16:24]), (1200, 630))
            for path, url in (("index.html", PUBLIC), ("guide/index.html", PUBLIC + "guide/")):
                page = Metadata()
                page.feed((site / path).read_text(encoding="utf-8"))
                self.assertEqual(page.values["og:url"], url)
                self.assertEqual(page.values["og:image"], PUBLIC + "assets/social-card.png")
                self.assertEqual(page.values["twitter:image"], page.values["og:image"])
                self.assertEqual(page.values["twitter:card"], "summary_large_image")
                self.assertTrue(page.values["og:image:alt"])
                self.assertTrue(page.values["description"])
            handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=directory)
            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
                thread = threading.Thread(target=server.serve_forever)
                thread.start()
                try:
                    base = f"http://127.0.0.1:{server.server_port}/porcula-ng/"
                    for path in ("", "guide/", "assets/site.css", "assets/logo.png", "assets/screenshot.png",
                                 "assets/social-card.png", "sitemap.xml"):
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
            home = site / "index.html"
            original = home.read_text(encoding="utf-8")
            home.write_text(original.replace(f'href="{PUBLIC}"', 'href="https://example.com/"', 1), encoding="utf-8")
            result = subprocess.run([sys.executable, CHECK, site], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("canonical", result.stderr)
            home.write_text(original, encoding="utf-8")
            (site / "guide/index.html").write_text('<a href="../missing.html">broken</a>', encoding="utf-8")
            result = subprocess.run([sys.executable, CHECK, site], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing", result.stderr)


if __name__ == "__main__":
    unittest.main()
