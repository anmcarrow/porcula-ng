# Upcoming features

- [ ] Modernize and polish the web UI.
- [ ] Improve the search engine.
- [ ] Improve the mobile interface and device compatibility.
- [ ] Improve the in-browser reading experience and supported file handling.
- [ ] Add dark and light UI themes.
- [ ] Share files locally through the system's native "Send file" or share dialog.

## Performance and memory optimization

- [x] Skip unsupported ZIP entries before decompression.
- [x] Bound individual decompressed book sizes and handle errors and resume
      markers; apply the same book limit to indexing, downloads and reading.
- [ ] Evaluate limits on archive entry count and total decompression, and
      further reduce or bound temporary parsing buffers.
- [x] Apply estimated byte-based backpressure to concurrent parsing and
      documents awaiting or undergoing Tantivy indexing.
- [ ] Further reduce peak memory and validate low-memory behavior on more
      collections; the current estimates are not a hard process limit.
- [x] Make automatic indexing budgets cgroup-aware and bound the parsed-book
      queue by bytes; expose settings to the CLI and indexer environment.
- [x] Bound search pagination and expensive request concurrency, and reduce
      response allocations while preserving UI, API and OPDS compatibility.
- [x] Avoid loading unselected documents when ordering results randomly.
- [x] Bound the format-filter cache and count search matches in one pass
      without requiring existing indexes to be rebuilt.
- [x] Avoid unused EPUB text/HTML output and unnecessary normalization copies.
- [x] Bound cover decoding.
- [ ] Evaluate a dedicated format field and reuse of ZIP metadata for large
      archives, including compatibility with existing indexes.
- [x] Exercise Linux cgroup v2 limits, multiple readers, concurrent indexing
      and search, HTTP overload, disconnects, and indexing cancellation.
- [ ] Test real cgroup v1 and additional representative books and workloads.
- [ ] Fix duplicate entries when incremental indexing resumes an interrupted
      archive containing books in subdirectories; add a regression test.

## Archive source improvements

### Recursive archive discovery

- [ ] Define recursive traversal behavior, including the default, inaccessible
      directories, symbolic links and cycle prevention.
- [ ] Identify archives by a stable, root-relative identity rather than only
      their basename; handle duplicate names in different subdirectories.
- [ ] Update incremental indexing and resume markers to use the new identity
      without skipping or confusing archives; define migration of existing
      indexes and whether a full reindex is required.
- [ ] Update archive resolution, book and cover access, search results and
      OPDS links while preserving existing links where possible. Prevent path
      traversal and access outside configured roots.
- [ ] Test nested directories, duplicate names, unusual paths, symbolic
      links, unreadable directories, incremental runs and existing indexes.

### Multiple archive directories

- [ ] Design configuration and CLI support for multiple source directories,
      retaining compatibility with the current single-directory setting.
- [ ] Assign stable source identities and combine them with relative archive
      identities so identical paths in different sources remain distinct.
      Define handling of overlapping roots, duplicates and moved sources.
- [ ] Propagate sources consistently through the server, indexer subprocess,
      stored settings, status and logs; update Docker configuration and
      documentation for multiple mounts.
- [ ] Update archive retrieval and links without exposing host paths or allowing
      access outside configured roots. Define compatibility and migration for
      existing indexes and URLs.
- [ ] Test multiple sources, collisions, overlapping roots, missing or
      inaccessible sources, incremental indexing, retrieval and migration.

## Multilingual stemming

- [ ] Design `--stemmer=any` to support multiple language-specific stemmers,
      independently of the `--lang` indexing filter. Define supported languages
      and behavior for missing, mixed or unsupported language metadata.
- [ ] Design query-language handling and index layout so word forms match
      consistently across languages without silently treating `any` as an
      unstemmed tokenizer. Evaluate relevance, false matches and resource cost.
- [ ] Apply stemming consistently to titles, annotations and book text in
      both query parsers, the web interface, CLI and OPDS; preserve exact
      search and explicit single-language or `off` settings.
- [ ] Make `any` the default for new indexes once implemented. Preserve saved
      settings for existing indexes and document compatibility, migration and
      any required full reindex before enabling it.
- [ ] Update settings validation, UI and documentation; test multilingual and
      mixed-language books and queries, fallback behavior, existing indexes
      and search quality and performance.

## MOBI support

- [ ] Research MOBI variants and suitable libraries; define supported
      versions and explicit handling of DRM-protected or unsupported files.
- [ ] Implement and register format handlers for books inside ZIP archives,
      extracting available metadata, language, annotations, covers and body
      text for indexing and search.
- [ ] Support original-file downloads and OPDS acquisition with appropriate
      media types; integrate safe rendering into the browser reader.
- [ ] Bound resource use when parsing nested archives and malformed files;
      sanitize rendered content and control embedded and external resources.
- [ ] Preserve FB2 behavior and existing indexes. Ensure archives previously
      marked complete with ignored MOBI files can be reprocessed;
      document the required reindexing and language-filter settings.
- [ ] Add format, indexing and end-to-end tests for nested paths, mixed-format
      archives, metadata, search, downloads, reader rendering, malformed and
      unsupported files, and incremental reprocessing. Update documentation.
