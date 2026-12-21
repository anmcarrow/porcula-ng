#!/usr/bin/env python3
"""Build the public site from an explicit list of repository files."""

import argparse
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FILES = {
    "website/index.html": "index.html",
    "website/guide/index.html": "guide/index.html",
    "website/assets/site.css": "assets/site.css",
    "website/assets/social-card.png": "assets/social-card.png",
    "website/sitemap.xml": "sitemap.xml",
    "static/logo.png": "assets/logo.png",
    "docs/images/screenshot.png": "assets/screenshot.png",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="empty output directory")
    output = parser.parse_args().output
    if output.is_symlink() or (output.exists() and (not output.is_dir() or any(output.iterdir()))):
        parser.error("output must be an empty directory or a new path")
    output.mkdir(parents=True, exist_ok=True)
    for source, destination in FILES.items():
        target = output / destination
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / source, target)
    print(f"Built {len(FILES)} files in {output}")


if __name__ == "__main__":
    main()
