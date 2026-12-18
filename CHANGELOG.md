# Changelog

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
