#!/usr/bin/env python3
"""Check built site links and anchors under the GitHub Pages project path."""

import argparse
import posixpath
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit

BASE = "https://pages.invalid/porcula-ng/"
PUBLIC_BASE = "https://anmcarrow.github.io/porcula-ng/"


class Page(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.ids = set()
        self.links = []
        self.canonicals = []
        self.errors = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            if attrs["id"] in self.ids:
                self.errors.append(f"duplicate id {attrs['id']!r}")
            self.ids.add(attrs["id"])
        if tag == "img" and "alt" not in attrs:
            self.errors.append("image is missing alt text")
        if tag == "link" and "canonical" in attrs.get("rel", "").lower().split():
            self.canonicals.append(attrs.get("href", ""))
            return
        for attribute in ("href", "src"):
            if attribute in attrs:
                self.links.append((tag, attribute, attrs[attribute]))


def check(root):
    errors = []
    pages = {}
    for path in sorted(root.rglob("*.html")):
        page = Page()
        page.feed(path.read_text(encoding="utf-8"))
        pages[path.resolve()] = page
        errors.extend(f"{path.relative_to(root)}: {error}" for error in page.errors)
    if (root / "index.html").resolve() not in pages:
        errors.append("missing index.html")
    for path, page in pages.items():
        relative = path.relative_to(root)
        page_url = urljoin(BASE, relative.as_posix())
        public_url = urljoin(PUBLIC_BASE, relative.as_posix())
        if relative.name == "index.html":
            page_url = urljoin(page_url, "./")
            public_url = urljoin(public_url, "./")
        if page.canonicals != [public_url]:
            errors.append(f"{relative}: canonical must be {public_url!r}")
        for tag, attribute, link in page.links:
            url = urlsplit(urljoin(page_url, link))
            if url.netloc != "pages.invalid":
                if attribute == "src" or tag == "link":
                    errors.append(f"{relative}: external resource {link!r}")
                continue
            if not url.path.startswith("/porcula-ng/"):
                errors.append(f"{relative}: link outside project base path: {link!r}")
                continue
            target_path = unquote(url.path[len("/porcula-ng/"):])
            normalized = posixpath.normpath(target_path)
            target = (root / normalized).resolve()
            if url.path.endswith("/"):
                target = target / "index.html"
            if not target.is_relative_to(root) or not target.is_file():
                errors.append(f"{relative}: missing or unsafe target {link!r}")
            elif url.fragment and (target not in pages or unquote(url.fragment) not in pages[target].ids):
                errors.append(f"{relative}: missing anchor {link!r}")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    root = parser.parse_args().root.resolve()
    errors = check(root)
    if errors:
        parser.exit(1, "\n".join(errors) + "\n")
    print("Site links and anchors are valid under /porcula-ng/")


if __name__ == "__main__":
    main()
