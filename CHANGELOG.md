# Changelog

## 0.7.6

- Added cgroup-aware indexing budgets, configurable reader and indexer
  concurrency, and estimated byte-based backpressure for parsing and indexing.
  Indexing uses available CPUs by default and runs at lower priority on Unix.
- Limited decompressed book sizes and cover decoding allocations, while
  preserving retry eligibility for archives containing failed books.
- Reduced EPUB processing allocations and optimized format filtering, random
  ordering and search counting. Limited search pagination and concurrent
  expensive requests; overloaded requests receive HTTP 503.
- Fixed stemming for ordinary terms, phrases and fuzzy searches in the default
  query parser. Existing indexes with compatible stemmed fields do not need
  to be rebuilt for this fix.
- Added the project website and a stable `linux/amd64` GHCR image built from
  `main`, separate from the development image.
- Documented resource-limit measurements and operational guidance.
- Expanded CLI, indexing, memory-budget and HTTP regression tests.

### Upgrade notes

- Books larger than 256 MiB uncompressed are rejected by default for indexing,
  downloads and reading; configure `--max-book-size` or
  `PORCULA_MAX_BOOK_SIZE_MB` if needed. Cover decoding limits are configurable.
- Search pagination and concurrent expensive requests are now limited by
  default. Requests outside the search limits return HTTP 400; excess requests
  return HTTP 503. See the README for limits and configuration.
- Known issue: resuming an interrupted archive containing books in subdirectories
  can add duplicate entries. Back up the index before a full reindex; a full
  reindex clears the selected index.

## 0.7.5

- Redesigned the web interface and improved search results, navigation, index
  management and the browser reader.
- Added English, Ukrainian and Russian interface translations, with English as
  the default and a language switcher in the interface.
- Updated the loading indicator, application icons and page footers; added
  links to the repository and license.
- Added EPUB 2/3 indexing, search, download, browser reading and OPDS support,
  alongside FB2. Encrypted EPUBs and unsupported spine formats are excluded.
- Added the book format to search result details and independent FB2 and EPUB
  filters, applied before sorting and pagination.
- Changed the default language filter for new indexes to `any`; existing indexes
  retain their saved settings.
- Archives indexed before EPUB support may require a full reindex to include
  previously skipped EPUBs. A full reindex clears the selected index.
- **Upgrade from 0.7.3 or earlier:** `/porcula/*` URLs are no longer supported;
  update clients and reverse-proxy rules to use root URLs as described in 0.7.4.

## 0.7.4

- Moved the web interface to `/` and changed the author, genre, keyword and
  index-management pages to extensionless URLs.
- Moved OPDS, OpenSearch, book and cover URLs to the root. **Breaking change:**
  `/porcula/*` URLs are no longer supported; update clients and proxy rules.
- Added `POST /indexupdate/start` and `GET /indexupdate/status` for incremental
  indexing and status reporting with the last 10 log lines.
- Moved the remaining index information and management endpoints from `/index/*`
  to `/indexupdate/*`; old paths are no longer supported.
- Prevented concurrent indexing starts and fixed log-tail handling for files
  without a final newline.

## 0.7.3

- Replaced Rouille with Axum and removed unmaintained HTTP dependencies.
- Replaced `chrono` and `atom_syndication` with `time` and `quick-xml` for OPDS feeds.
- Fixed OPDS and web interface links to books in nested ZIP directories.
- Added indexed cover images and thumbnails to OPDS feeds, including KOReader
  compatibility, without requiring reindexing when covers are already indexed.
- Added RustSec auditing and expanded HTTP and OPDS compatibility tests.

## 0.7.2

- Security hardening: обновлены зависимости, контейнер запускается без root,
  сертификаты и ключи исключены из Docker build context.
- OPDS compatibility: исправлены типы лент, метаданные записей и обнаружение
  поиска; добавлены проверки совместимости с OPDS 1.2.
- Добавлено SemVer-версионирование dev-сборок и `/VERSIONS.md` в Docker-образе.
