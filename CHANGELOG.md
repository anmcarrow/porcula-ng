# Changelog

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
