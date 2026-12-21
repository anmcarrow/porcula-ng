![](./static/logo.png)
# Porcula-NG

[![Stable build](https://github.com/anmcarrow/porcula-ng/actions/workflows/stable-image.yml/badge.svg?branch=main)](https://github.com/anmcarrow/porcula-ng/actions/workflows/stable-image.yml)
[![Dev build](https://github.com/anmcarrow/porcula-ng/actions/workflows/dev-image.yml/badge.svg?branch=dev)](https://github.com/anmcarrow/porcula-ng/actions/workflows/dev-image.yml)
[![RustSec audit](https://github.com/anmcarrow/porcula-ng/actions/workflows/security.yml/badge.svg?branch=main)](https://github.com/anmcarrow/porcula-ng/actions/workflows/security.yml?query=branch%3Amain)
[![Container: GHCR](https://img.shields.io/badge/container-GHCR-blue?logo=docker)](https://github.com/anmcarrow/porcula-ng/pkgs/container/porcula-ng)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](LICENSE)

[Get started](https://anmcarrow.github.io/porcula-ng/guide/) ·
[Stable container image](https://github.com/anmcarrow/porcula-ng/pkgs/container/porcula-ng) ·
[Documentation](#index-a-library) ·
[Project website](https://anmcarrow.github.io/porcula-ng/)

The local Compose indexer runs a full reindex and clears the selected index
volume; use a separate test project. For network access, protect the backend
with an external reverse proxy providing authentication and HTTPS.

Porcula-NG is a Rust server application for indexing, searching and loading e-books from your local collection of FictionBook
(FB2) and EPUB files stored in ZIP archives (like [Better Gutenberg](https://bettergutenberg.org/) archive, for example). It provides full-text search, an OPDS API, a minimal web interface and in-browser book viewer.  It created and developing as a small, memory-limited and fast alternative for a more complex and resource-consuming "home e-library" selfhosted services.

**Search inside books, not just their catalogue metadata.** Unlike a
metadata-only cataloguing programs (see [here](https://github.com/topics/inpx)), Porcula can build its own full-text index of ebooks' content, alongside titles, authors and annotations. So you can search not only in metadata but also in books' content itself. 

Porcula-NG is also an updated fork of seemingly-abandoned [porcula-rs](https://github.com/porcula/porcula-rs).

This version is regularly updated and tested on Docker/Podman on Linux and MacOS hosts. The current
GitHub Actions workflow runs on Linux; it does not yet test macOS.

## Who Porcula Is For
- Tiny rack / mini rack homelab owners who prefer to run an hi-efficiency low-mem services on their small boxes.
- Self-hosters with a huge (like, in TBs) private e-book catalogs.
- Humble readers with OPDS-abled devices/apps like [CrossPoint](https://crosspointreader.com/) or [KOReader](https://koreader.rocks/).
- People that prefer to have a big, fast and self-sufficient sources of knowledge somewhere around.

## Features

![](./docs/images/screenshot.png)

- Index FB2 and EPUB books in ZIP archives, including titles, authors, annotations and
  book text.
- Search book text and metadata using a partially Lucene-compatible syntax,
  with optional stemming.
- Browse authors and genres through the web UI or an OPDS client.
- Read indexed books in the browser or download them to another application.
- Run locally as a native executable or in a container.

See [TODO.md](TODO.md) for planned improvements.

## Requirements

- A Rust toolchain supporting edition 2024 to build from source.
- A 64-bit OS is required for large libraries. Other Rust-supported platforms
  may work, but are not covered by the current Linux CI.
- Disk space for the index varies considerably with the collection and enabled
  fields; allow additional space for temporary indexing files.
- For large collections, indexing benefits from at least four CPU cores, 16 GB
  of RAM and an SSD. Serving searches requires fewer resources.

## Resource limits

The measurements below used the EPUB archive from
[Better Gutenberg](http://bettergutenberg.org): 6,728 books in a 1.78 GiB ZIP.
Tests ran a local development worktree in a Linux ARM64 Podman VM with four
CPUs available to the container, cgroup v2 and container swap disabled.
Annotations and covers were enabled. These results are not universal minimums:
book sizes, covers, concurrency, indexing settings, filesystem cache and other
host workloads can significantly change memory use.

**The tested performance changes and tuning options are not yet included in
the published `dev` and `main` branches.** The measurements and settings below
describe that development worktree, not the current published images.

| Index settings | Observed results | Starting point for a similar collection |
| --- | --- | --- |
| `body=off`, `xbody=off` | 60 MiB: 3/3 successful runs for both isolated indexing and indexing alongside the server. At 58 MiB, 2/3 combined runs were OOM-killed. | 256 MiB with the reduced budgets below is an **untested estimate**, not a guarantee. A single combined run at 128 MiB succeeded with four concurrent large-page searches. |
| `body=on`, `xbody=on` | 368 MiB: 3/3 successful runs for both isolated indexing and indexing alongside the server. At 360 MiB, 2/3 isolated runs were OOM-killed. | 2 GiB with one reader is an **untested conservative estimate**, not a guarantee. |

These low-limit tests explicitly used one reader and one indexing worker,
with reduced indexing, batch, queue, parsing and pipeline budgets:

```text
PORCULA_INDEX_THREADS=1
PORCULA_INDEX_READ_THREADS=1
PORCULA_INDEX_READ_QUEUE=1
PORCULA_INDEX_MEMORY_MB=16
PORCULA_INDEX_BATCH_MB=8
PORCULA_INDEX_QUEUE_MB=1
PORCULA_INDEX_PARSE_MB=1
PORCULA_INDEX_PIPELINE_MB=1
```

These settings are supported by the tested development worktree, not by the
currently published builds. They are internal budgets, not a hard cap on
process memory; an oversized book, cover decoding, index merges and other
allocations can exceed them. Container limits also include file cache. Set a
memory limit appropriate for the deployed version, monitor OOM kills and peak
usage, and leave separate headroom for the OS, reverse proxy and other services.
The low-limit server tests were short and used warm, potentially shared cache;
the combined tests are not evidence of capacity under sustained heavy traffic.

On this collection, the metadata-only index occupied about 12.2 MiB, while the
`body+xbody` index occupied about 2.22–2.23 GiB. This is not a general ratio:
allow for the final index and temporary files, and measure larger collections
separately. In particular, these EPUB results do not establish requirements
for large FB2 collections.

## Build

```sh
cargo build --release --locked
```

The executable is `target/release/porcula`. Release builds are recommended:
debug builds can be substantially slower. Building on Windows requires
MinGW64.

## Index a library

Point Porcula at a directory containing ZIP archives:

```sh
porcula --books-dir /path/to/books index
```

By default, a new index includes books in all languages (`--lang=any`) and
their full text. Restrict indexing with `--lang` and one or more
comma-separated language codes, such as `--lang=ru,en`. Books without a
declared language are included even when a language filter is set.
Indexing a large collection can take hours. The index is stored in `./index`
unless `--index-dir` is specified.

Examples:

```sh
# Enable Russian stemming for full-text search.
porcula --books-dir /path/to/books index --lang=ru --stemmer=ru --xbody=on

# Save time and disk space by omitting book text.
porcula --books-dir /path/to/books index --body=off --xbody=off

# Also omit annotations and covers.
porcula --books-dir /path/to/books index --body=off --xbody=off --annotation=off --cover=off

# Restrict indexing to Russian and English books.
porcula --books-dir /path/to/books index --lang=ru,en
```

Indexing can be interrupted with Ctrl+C and resumed with `porcula index`.
The same command adds new archives using the saved index settings. To change
index settings, use `porcula index full` with the new options. **A full
reindex clears the selected index**; check the index path before running it.
Existing indexes retain their saved language filters. For example, use
`porcula index full --lang=any` to rebuild an existing index for all languages.

EPUB 2 and 3 books with UTF-8 XML/XHTML and an XHTML reading order are
supported. Encrypted EPUBs (including those with `META-INF/encryption.xml`),
other spine formats and malformed files are not supported. EPUB files are
limited to 128 MiB, individual uncompressed resources to 32 MiB, and total
resources read per book to 128 MiB. The browser reader removes scripts,
styles, external resources and links; local raster images are displayed.
Original EPUB files remain available for download.

Archives indexed before EPUB support may already be marked complete. Rebuild
the index with `porcula index full` to include previously ignored EPUBs, after
checking the selected index path; this clears the existing index.

## Run

After indexing, start the server:

```sh
porcula
```

Open [http://127.0.0.1:8083/](http://127.0.0.1:8083/). Index management is available at `/indexupdate`.
For OPDS clients, use `http://127.0.0.1:8083/opds`, replacing the
address as appropriate when accessing the server through a proxy.

To listen on another address:

```sh
porcula server --listen=0.0.0.0:5678
```

Read [Security](#security) before exposing the service to other devices.

The web UI supports title and text search, author and genre browsing, and
reading books in a new browser tab. An unqualified query searches indexed book
text as well as metadata; use **in book's text** or a query such as `body:compass`
to search only the book text. Text must have been included when the index was
created; stemming is off by default and can be enabled when indexing.
Search results provide **Read**, **Download**
and **Details** actions. The FB2 and EPUB buttons filter results by format;
when neither is selected, all formats are shown. The `/search` endpoint also
accepts `formats=fb2`, `formats=epub` or `formats=fb2,epub`; an empty or
omitted parameter includes all formats. The reader offers text-size and theme settings, and
stores them and reading progress locally in the browser. Substring,
regular-expression and fuzzy searches are available but can be slow.

The OPDS implementation includes compatibility checks for OPDS 1.2; this is
not a claim of complete compatibility with every OPDS client or version.
Indexed cover images and thumbnails are available in OPDS clients, including
KOReader. Covers are unavailable when indexing was performed with `--cover=off`.

For all options:

```sh
porcula --help
porcula index --help
porcula server --help
```

## Index update HTTP API

The index must already exist. These endpoints manage the same incremental
indexer as the `/indexupdate` page:

```sh
# Start an update; no request body is required.
curl -X POST http://127.0.0.1:8083/indexupdate/start

# Read the current status.
curl http://127.0.0.1:8083/indexupdate/status

# Read the log, index information or stop the update.
curl 'http://127.0.0.1:8083/indexupdate/log?page=-1&page_size=30'
curl http://127.0.0.1:8083/indexupdate/info
curl -X POST http://127.0.0.1:8083/indexupdate/stop
```

The start and stop responses contain `id` and `code`. Start returns HTTP 409
if an update is already running. The status response is JSON, for example:

```json
{"running":false,"pid":null,"exit_code":0,"log":["Indexing completed"]}
```

`pid` and `exit_code` are `null` when unavailable. `log` contains up to the
last 10 lines, or an empty array if the log does not exist. A log read error
returns HTTP 500.

**Protect access through an external reverse proxy.** At minimum require a
login and password for `/indexupdate` and all its subpaths. The main page also
requests `/indexupdate/info`, so its access depends on the same proxy policy.
Use HTTPS, prevent direct backend access, and preferably protect the entire
service. For password-protected endpoints, `curl --user username` prompts for
the password. Authentication is not provided by Porcula itself.

## Containers and local testing

The stable image is built from `main` for `linux/amd64` and published as
[`ghcr.io/anmcarrow/porcula-ng:latest`](https://github.com/anmcarrow/porcula-ng/pkgs/container/porcula-ng)
and `:stable`. Each build also has a `main-sha-<full commit SHA>` tag.

```sh
docker pull ghcr.io/anmcarrow/porcula-ng:latest
```

The separate development image is published at
[`ghcr.io/anmcarrow/porcula-ng:dev`](https://github.com/anmcarrow/porcula-ng/pkgs/container/porcula-ng).
Each published dev build also has a `sha-<full commit SHA>` tag.

The included Compose configuration is intended for local testing, not as a
production deployment. It uses named volumes for test books and the index.
Place test ZIP archives in `./testing_data/`, then run:

```sh
docker compose build app
docker compose create test-data-loader
docker compose cp testing_data/. test-data-loader:/books
docker compose run --rm --no-deps test-data-loader
docker compose rm -f test-data-loader
docker compose run --rm indexer
docker compose up -d app
```

The service is published on `127.0.0.1:8083` by default; set `PORCULA_PORT` to
change the host port. Copying archives into the volume does not remove files
that were previously loaded. The indexer runs a full reindex and clears the
selected Compose project's index volume: use a separate Compose project for
testing and do not point it at a real index.

Compose builds use a cached dependency layer and a faster test profile (LTO
disabled, three compiler jobs). Override `PORCULA_BUILD_JOBS`,
`PORCULA_RELEASE_LTO`, or `PORCULA_RELEASE_CODEGEN_UNITS` if needed. Direct
`docker build` retains the image's release settings.

For local Podman testing, `./scripts/test-podman.sh` automates the build, data
loading, indexing and startup. It removes containers and volumes belonging to
the `porcula-podman-test` project on each run. Use `--stop` to stop the service
without deleting its volumes, or `--clean` to remove that test project's
resources.

## Security

Porcula does not provide application-level authentication, authorization or
TLS. Keep the backend inaccessible to untrusted networks and put an external
reverse proxy in front of it for authentication, authorization and HTTPS.
Protect all routes, including operational endpoints, not just the web UI.
Treat imported archives and books as untrusted input.

The dev workflow runs formatting, Rust tests and Clippy before building and
publishing the container image. A separate RustSec workflow audits the locked
Rust dependencies on pushes and pull requests to `dev` and `main`, and weekly
on the default branch. The audit fails for reported vulnerabilities; other
advisories, including unmaintained dependencies, are reported as warnings.
The RustSec badge shows the workflow status for `main`, not a guarantee that
the application is secure.

## Versioning

The base version in `Cargo.toml` follows [Semantic Versioning 2.0.0](https://semver.org/).
Before `1.0.0`, breaking changes are reflected in the minor version. Release
versions update `Cargo.lock` and use a `vMAJOR.MINOR.PATCH` Git tag.

Set `PORCULA_DEV_REVISION` to an identifier containing ASCII letters, digits
and hyphens to build a prerelease, for example `0.7.5-dev.gabc123`. The base
version must not itself contain a prerelease or build suffix. GitHub Actions
uses the full commit SHA; local Compose defaults to `local`. Without this
variable, the base version is used.

In the container, `/VERSIONS.md` records the same application version reported
by `porcula --version` and `/about`. See [CHANGELOG.md](CHANGELOG.md)
for release notes.

## License and name

Porcula is licensed under [Apache License 2.0](LICENSE). The name refers to the
[pygmy hog](https://en.wikipedia.org/wiki/Pygmy_hog): a clumsy tiny entity that
can make a lot of grunting on your book-filled HDDs.

## Changelog

### 0.7.5

- Redesigned the web interface and reader, and added multilang support.
- Added EPUB indexing, search, downloads, browser reading and OPDS acquisition,
  plus FB2 and EPUB search filters.
- New indexes include all languages by default. Archives previously indexed
  without EPUB support may require a full reindex, which clears the index.
- Upgrading from 0.7.3 or earlier: `/porcula/*` URLs are no longer supported;
  update clients and reverse-proxy rules to use root URLs.

### 0.7.4

- Moved the web interface and APIs to root URLs; `/porcula/*` is no longer supported.
- Added HTTP endpoints to start indexing and check its status and recent log.

### 0.7.3

- Replaced Rouille with Axum and removed `chrono` and `atom_syndication`.
- Fixed links to books in nested ZIP directories in OPDS and the web interface.
- Added indexed OPDS cover images and thumbnails for clients such as KOReader.
- Added RustSec auditing and expanded HTTP and OPDS compatibility tests.

### 0.7.2

- Updated dependencies and hardened the container: it runs without root, and
  certificates and keys are excluded from the build context.
- Improved OPDS 1.2 compatibility, including feed media types, entry metadata
  and search discovery, with additional compatibility tests.
- Added Docker and Compose support, a local Podman test script, and GitHub
  Actions checks and dev-image publication to GHCR.
- Added Semantic Versioning, revision-specific dev versions and `/VERSIONS.md`
  in container images.

See [CHANGELOG.md](CHANGELOG.md) for the full release notes.
