# Porcula-NG website

The site is static and uses only the files listed in `scripts/build-website.py`.
The project README on `main` is the authoritative reference for installation,
configuration and version-specific behaviour. Keep the introductory guide in
sync with it; the `dev` image is not a stable release. When adding a page,
include it in the build allowlist and `sitemap.xml`, and give it its own
canonical URL and social metadata. Canonical and social URLs use the public
GitHub Pages address, even during local preview.

To preview the site locally at the same path used by GitHub Pages:

```sh
tmp="$(mktemp -d)"
python3 scripts/build-website.py "$tmp/porcula-ng"
python3 scripts/check-website.py "$tmp/porcula-ng"
python3 -m http.server 8000 --bind 127.0.0.1 --directory "$tmp"
```

Open `http://127.0.0.1:8000/porcula-ng/`. Stop the server with Ctrl+C and
remove the temporary directory when finished. Run the automated checks with
`python3 -B -m unittest discover -s tests -p test_website.py`.

The Website workflow checks pushes and pull requests to `dev` and `main`.
Only a successful push to `main` uploads and deploys a Pages artifact. In the
repository's **Settings → Pages**, select **GitHub Actions** as the source.
Check the `github-pages` environment's deployment restrictions if deployment
is blocked. Inspect the Website workflow's build and deploy logs and the Pages
settings if the site is unavailable; the environment URL points to the
published deployment after it succeeds.

The build deliberately copies only public site files and the existing logo and
screenshot; local documentation, collections, indexes and secrets are excluded.
Review the screenshot before publishing updates.
