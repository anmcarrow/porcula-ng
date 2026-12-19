use encoding_rs::Encoding;
use log::{debug, error, info};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashSet};
use std::fs::{DirEntry, File, OpenOptions};
use std::io::Write;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::cmd::*;
use crate::fts::{IndexListDetails, IndexedFiles};
use crate::tr;
use crate::types::Book;

type LangStats = BTreeMap<String, usize>;
type EventLog = Option<Arc<Mutex<File>>>;

fn emit_event(log: &EventLog, code: &str, params: serde_json::Value) {
    if let Some(log) = log
        && let Ok(mut file) = log.lock()
    {
        let event = serde_json::json!({"code": code, "params": params});
        if let Err(error) = writeln!(file, "{event}") {
            log::warn!("Failed to write indexing event: {error}");
        }
    }
}

#[derive(Default, Clone)]
struct ProcessStats {
    error_count: usize,
    warning_count: usize,
    packed_size: usize,
    unpacked_size: usize,
    parsed_size: usize,
    book_total: usize,
    book_skipped: usize,
    book_ignored: usize,
    time_to_unzip: Duration,
    time_to_parse: Duration,
    time_to_image: Duration,
    langs: Option<LangStats>,
}

impl std::ops::Add for ProcessStats {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        let langs = if let Some(src) = other.langs {
            let mut tgt = self.langs.unwrap_or_default();
            for (lang, count) in src {
                *(tgt.entry(lang).or_default()) += count;
            }
            Some(tgt)
        } else {
            None
        };
        Self {
            error_count: self.error_count + other.error_count,
            warning_count: self.warning_count + other.warning_count,
            packed_size: self.packed_size + other.packed_size,
            unpacked_size: self.unpacked_size + other.unpacked_size,
            parsed_size: self.parsed_size + other.parsed_size,
            book_total: self.book_total + other.book_total,
            book_skipped: self.book_skipped + other.book_skipped,
            book_ignored: self.book_ignored + other.book_ignored,
            time_to_unzip: self.time_to_unzip + other.time_to_unzip,
            time_to_parse: self.time_to_parse + other.time_to_parse,
            time_to_image: self.time_to_image + other.time_to_image,
            langs,
        }
    }
}

#[derive(Default)]
enum BookState {
    #[default]
    Ignored,
    Invalid,
    WholeZip,
    Valid(Box<Book>),
}

#[derive(Default)]
struct ParsedBook {
    state: BookState,
    zipfile: String,
    filename: String,
    warning_count: usize,
    parsed_size: usize,
    time_to_parse: Duration,
    time_to_image: Duration,
    lang: String,
}

#[derive(Default)]
struct CommitStats {
    commits_count: usize,
    book_indexed: usize,
    error_count: usize,
    time_to_commit: Duration,
}

#[allow(clippy::cognitive_complexity)]
pub fn run_index(args: &IndexArgs, app: Application) -> ProcessResult {
    let events: EventLog = if std::env::var("PORCULA_INDEX_EVENTS").as_deref() == Ok("1") {
        match OpenOptions::new()
            .create(true)
            .append(true)
            .open(app.index_path.join("index.events.jsonl"))
        {
            Ok(file) => Some(Arc::new(Mutex::new(file))),
            Err(error) => {
                log::warn!("Failed to open indexing events: {error}");
                None
            }
        }
    } else {
        None
    };
    let debug = log::log_enabled!(log::Level::Debug);
    let delta = args.mode == IndexMode::Delta;
    emit_event(&events, "started", serde_json::json!({}));
    let mem = {
        use systemstat::{Platform, System};
        let sys = System::new();
        sys.memory().unwrap()
    };
    emit_event(
        &events,
        "memory",
        serde_json::json!({
            "total": mem.total.to_string(), "free": mem.free.to_string()
        }),
    );
    info!("Memory total: {}, free: {}", mem.total, mem.free);
    let memory_size = match args.memory_size {
        Some(x) => x * 1024 * 1024, //MB->bytes
        None => {
            debug!("using 1/4 of free memory as heap");
            (mem.free.0 as usize) / 4
        }
    };
    let batch_size = match args.batch_size {
        Some(x) => x * 1024 * 1024, //MB->bytes
        None => {
            debug!("using 1/4 of free memory as batch size");
            (mem.free.0 as usize) / 4
        }
    };

    let genre_map = match app.load_genre_map() {
        Ok(x) => x,
        Err(e) => {
            emit_event(&events, "config_error", serde_json::json!({"error": e}));
            return ProcessResult::ConfigError(e);
        }
    };
    let book_formats = &app.book_formats;

    let mut lang_set = HashSet::<String>::new();
    let mut any_lang = false;
    for i in &app.index_settings.langs {
        lang_set.insert(i.to_string());
        if i.to_lowercase() == "any" {
            any_lang = true
        }
    }
    //index books with `undefined` language too
    let lang_filter = |lang: &str| any_lang || lang_set.contains(lang) || lang.is_empty();
    let opts = &app.index_settings.options;
    let mut languages = lang_set.iter().cloned().collect::<Vec<_>>();
    languages.sort();
    let mut formats = app.book_formats.keys().cloned().collect::<Vec<_>>();
    formats.sort();
    emit_event(
        &events,
        "settings",
        serde_json::json!({
            "directory": app.books_path.display().to_string(), "languages": languages.join(", "),
            "stemmer": app.index_settings.stemmer, "delta": delta, "body": opts.body,
            "xbody": opts.xbody, "annotation": opts.annotation, "cover": opts.cover,
            "formats": formats.join(", ")
        }),
    );

    info!(
        "----{}----\ndir={} delta={} lang={:?} stemmer={} body={} xbody={} annotation={} cover={} files={:?}",
        tr!["START INDEXING", "НАЧИНАЕМ ИНДЕКСАЦИЮ"],
        &app.books_path.display(),
        delta,
        &lang_set,
        &app.index_settings.stemmer,
        opts.body,
        opts.xbody,
        opts.annotation,
        opts.cover,
        app.book_formats.keys()
    );
    debug!(
        "read threads={} read queue={} index threads={:?} heap={} batch={}",
        args.read_threads, args.read_queue, args.index_threads, memory_size, batch_size,
    );
    //save settings with index
    debug!("store settings in {}", app.index_path.display());
    match app.index_settings.save(&app.index_path) {
        Ok(_) => (),
        Err(e) => {
            emit_event(&events, "setup_error", serde_json::json!({"error": e}));
            return ProcessResult::IndexError(e);
        }
    }
    //open index
    let mut book_writer = crate::fts::BookWriter::new(
        &app.index_path,
        &app.index_settings.stemmer,
        args.index_threads,
        memory_size,
    )
    .unwrap();
    debug!("merge policy: {}", book_writer.debug_merge_policy());

    //enforce reindex of books inside specified files
    let indexed_books = match args.file.is_empty() && delta {
        true => {
            debug!("loading list of indexed files");
            let book_reader = app.open_book_reader().unwrap();
            Some(
                book_reader
                    .get_indexed_books(IndexListDetails::Compact)
                    .unwrap(),
            ) //read indexed file names as two-level hash: zipfile->{filenames}
        }
        false => None,
    };

    let mut zip_files: Vec<DirEntry> = std::fs::read_dir(&app.books_path)
        .expect("directory not readable")
        .map(|x| x.expect("invalid file"))
        .filter(is_zip_file)
        .filter(|x| {
            args.file.is_empty()
                || args
                    .file
                    .contains(&x.file_name().to_str().unwrap_or_default().to_string())
        })
        .collect();
    zip_files.sort_by_key(|x| get_numeric_sort_key(x.file_name().to_str().unwrap_or_default()));
    let zip_total_count = zip_files.len();
    let zip_total_size = zip_files.iter().fold(0, |acc, entry| {
        acc + std::fs::metadata(entry.path())
            .map(|m| m.len())
            .unwrap_or(0)
    });

    if !delta {
        emit_event(&events, "clearing", serde_json::json!({}));
        info!("{}", tr!["deleting index...", "очищаем индекс..."]);
        book_writer.delete_all_books().unwrap();
    }

    //exit nicely if user press Ctrl+C (*nix and Windows)
    let canceled = Arc::new(AtomicBool::new(false));
    let c = canceled.clone();
    let signal_events = events.clone();
    ctrlc::set_handler(move || {
        emit_event(&signal_events, "cancel_requested", serde_json::json!({}));
        info!("Cancel indexing...");
        c.store(true, Ordering::SeqCst);
    })
    .expect("Error setting Ctrl-C handler");

    let (send_book, recv_book) = crossbeam_channel::bounded::<ParsedBook>(args.read_queue);

    //main commit-thread + auxiliary cancel-thread
    crossbeam_utils::thread::scope(|scope| {
        let tt = Instant::now();

        //exit nicely if got 'STOP' UDP message
        let cancel_thread = scope.spawn(|_| {
            let c = canceled.clone();
            let socket = UdpSocket::bind(CANCEL_LISTEN_ADDR).expect("CancelThread: bind failed");
            socket
                .set_read_timeout(Some(Duration::new(5, 0)))
                .expect("CancelThread: set_read_timeout failed");
            loop {
                let mut buf = [0; 8];
                // assume all errors will be read timeout
                if let Ok((amt, _src)) = socket.recv_from(&mut buf)
                    && amt >= 4
                    && buf[0] == b'S'
                    && buf[1] == b'T'
                    && buf[2] == b'O'
                    && buf[3] == b'P'
                {
                    emit_event(&events, "cancel_requested", serde_json::json!({}));
                    info!("Cancel indexing...");
                    c.store(true, Ordering::SeqCst);
                    break;
                }
                if c.load(Ordering::SeqCst) {
                    break;
                }
            }
        });

        let commit_canceled = canceled.clone();
        let opts_body = opts.body;
        let opts_xbody = opts.xbody;
        let commit_events = events.clone();
        let commit_thread = scope.spawn(move |_| {
            let mut stats = CommitStats::default();
            let mut uncommited_size = 0;
            for entry in recv_book.iter() {
                if commit_canceled.load(Ordering::SeqCst) {
                    break;
                }
                match entry.state {
                    BookState::Valid(book) => {
                        match book_writer.add_book(
                            &entry.zipfile,
                            &entry.filename,
                            *book,
                            &genre_map,
                            opts_body,
                            opts_xbody,
                        ) {
                            Ok(_) => {
                                stats.book_indexed += 1;
                                uncommited_size += entry.parsed_size;
                            }
                            Err(e) => {
                                stats.error_count += 1;
                                emit_event(&commit_events, "index_error", serde_json::json!({
                                    "archive": entry.zipfile, "file": entry.filename, "error": e.to_string()
                                }));
                                error!(
                                    "{}/{} -> {} {}",
                                    entry.zipfile,
                                    entry.filename,
                                    tr!["indexing error", "ошибка индексации"],
                                    e
                                );
                                //and continue
                            }
                        }
                    }
                    BookState::WholeZip => {
                        book_writer
                            .mark_zipfile_as_indexed(&entry.zipfile, entry.parsed_size as u64)
                            .unwrap();
                    }
                    _ => (),
                }
                if uncommited_size > batch_size {
                    uncommited_size = 0;
                    debug!("--------------Commit: start");
                    let ct = Instant::now();
                    book_writer.commit().unwrap();
                    stats.commits_count += 1;
                    stats.time_to_commit += ct.elapsed();
                    debug!("--------------Commit: done");
                }
            }
            //final commit
            debug!("Final commit: start");
            let ct = Instant::now();
            book_writer.commit().unwrap();
            stats.commits_count += 1;
            if !commit_canceled.load(Ordering::SeqCst) {
                debug!("Waiting for merging threads");
                book_writer.wait_merging_threads().unwrap();
            }
            stats.time_to_commit += ct.elapsed();
            debug!("Final commit: done");
            stats
        });

        let mut gstats = ProcessStats::default();
        let mut zip_processed = 0;
        let mut zip_skipped = 0;
        let mut zip_progress_size = 0;
        for (zip_index, entry) in zip_files.iter().enumerate() {
            if canceled.load(Ordering::SeqCst) {
                break;
            }
            let os_filename = &entry.file_name();
            let zip_size = std::fs::metadata(entry.path())
                .map(|m| m.len())
                .unwrap_or(0);
            let zip_progress_pct = if zip_total_size == 0 {
                0
            } else {
                zip_progress_size * 100 / zip_total_size
            };
            let zipfile = os_filename.to_str().expect("invalid filename");
            if let Some(indexed) = &indexed_books
                && let Some(IndexedFiles::Whole) = indexed.get(zipfile)
            {
                emit_event(&events, "archive_skipped", serde_json::json!({
                    "current": zip_index + 1, "total": zip_total_count, "archive": zipfile
                }));
                info!(
                    "[{}/{}] {} {}",
                    zip_index + 1,
                    zip_total_count,
                    tr!["skip archive", "пропускаем архив"],
                    &zipfile
                );
                zip_skipped += 1;
                zip_progress_size += zip_size;
                continue;
            }
            zip_processed += 1;
            zip_progress_size += zip_size;
            emit_event(&events, "archive_read", serde_json::json!({
                "current": zip_index + 1, "total": zip_total_count,
                "percent": zip_progress_pct, "archive": zipfile
            }));
            info!(
                "[{}/{}={}%] {} {}",
                zip_index + 1,
                zip_total_count,
                zip_progress_pct,
                tr!["read archive", "читаем архив"],
                &zipfile
            );
            let reader = std::fs::File::open(entry.path()).unwrap();
            let zip = zip::ZipArchive::new(reader).unwrap();
            let file_count = zip.len();
            let part_size = file_count / args.read_threads;
            let partitions: Vec<(usize, usize)> = (0..args.read_threads)
                .map(|i| {
                    let first = i * part_size;
                    let last = if i == args.read_threads - 1 {
                        file_count
                    } else {
                        first + part_size
                    };
                    (first, last)
                })
                .collect();
            let zip_stats: ProcessStats = partitions
                .into_par_iter()
                .map(|(first, last)| {
                    let reader = std::fs::File::open(entry.path()).unwrap();
                    let mut zip = zip::ZipArchive::new(reader).unwrap();
                    let mut stats = ProcessStats::default();
                    if debug {
                        stats.langs = Some(LangStats::new());
                    }
                    for i in first..last {
                        if canceled.load(Ordering::SeqCst) {
                            break;
                        }
                        let mut file = zip.by_index(i).unwrap();
                        stats.book_total += 1;
                        stats.packed_size += file.compressed_size() as usize;
                        stats.unpacked_size += file.size() as usize;
                        let filename: String = match decode_filename(file.name_raw()) {
                            Some(s) => s,
                            None => {
                                file.name()
                                    .map(|name| name.into_owned())
                                    .unwrap_or_else(|_| {
                                        String::from_utf8_lossy(file.name_raw()).into_owned()
                                    })
                            }
                        };
                        debug!("[{}%] {}/{}", zip_progress_pct, &zipfile, &filename);
                        let mut process_book = true;
                        if let Some(indexed) = &indexed_books
                            && let Some(IndexedFiles::List(files)) = indexed.get(zipfile)
                            && files.contains(&filename)
                        {
                            info!("  {} {}", &filename, tr!["indexed", "индексирован"]);
                            emit_event(&events, "book_skipped", serde_json::json!({
                                "archive": zipfile, "file": filename
                            }));
                            stats.book_skipped += 1;
                            process_book = false;
                        }
                        if process_book {
                            if file_extension(&filename) == ".epub"
                                && file.size() > crate::epub_parser::MAX_EPUB_SIZE
                            {
                                let message = "EPUB file size limit exceeded";
                                emit_event(&events, "parse_error", serde_json::json!({
                                    "archive": zipfile, "file": filename, "error": message
                                }));
                                error!("{}/{} -> {}", zipfile, filename, message);
                                stats.error_count += 1;
                                continue;
                            }
                            let zt = Instant::now();
                            let mut data = Vec::with_capacity(file.size() as usize);
                            file.read_to_end(&mut data).unwrap();
                            stats.time_to_unzip += zt.elapsed();
                            let parsed_book = process_file(
                                zipfile,
                                &filename,
                                data.as_ref(),
                                lang_filter,
                                book_formats,
                                opts,
                                &events,
                            );
                            stats.parsed_size += parsed_book.parsed_size;
                            stats.time_to_parse += parsed_book.time_to_parse;
                            stats.time_to_image += parsed_book.time_to_image;
                            if let Some(ref mut lang_stats) = stats.langs {
                                *(lang_stats.entry(parsed_book.lang.clone()).or_default()) += 1;
                            }
                            match parsed_book.state {
                                BookState::Invalid => stats.error_count += 1,
                                BookState::Ignored => stats.book_ignored += 1,
                                BookState::Valid(_) => {
                                    send_book.send(parsed_book).unwrap_or_else(|e| {
                                        if !canceled.load(Ordering::SeqCst) {
                                            panic!("Error queueing book to index: {}", e);
                                        }
                                    })
                                }
                                _ => (),
                            }
                        }
                    }
                    stats
                })
                .reduce(ProcessStats::default, |a, b| a + b);
            if !canceled.load(Ordering::SeqCst) {
                send_book
                    .send(ParsedBook {
                        state: BookState::WholeZip,
                        zipfile: zipfile.to_string(),
                        parsed_size: zip_stats.book_total,
                        ..Default::default()
                    })
                    .unwrap();
            }
            gstats = gstats + zip_stats;
        }
        drop(send_book);
        let cstats = commit_thread.join().unwrap();

        let total = tt.elapsed().as_millis() + 1;
        let is_canceled = canceled.load(Ordering::SeqCst);
        emit_event(
            &events,
            if is_canceled { "canceled" } else { "finished" },
            serde_json::json!({}),
        );
        emit_event(&events, "sizes", serde_json::json!({
            "archive": zip_total_size / 1024 / 1024, "read": gstats.packed_size / 1024 / 1024,
            "unpacked": gstats.unpacked_size / 1024 / 1024, "indexed": gstats.parsed_size / 1024 / 1024
        }));
        emit_event(&events, "duration", serde_json::json!({
            "duration": format_duration(total),
            "speed": (gstats.unpacked_size as u128) / total * 1000 / 1024 / 1024
        }));
        if is_canceled {
            info!(
                "----{}----",
                tr!["INDEXING CANCELED", "ИНДЕКСАЦИЯ ПРЕРВАНА"]
            );
        } else {
            info!("----{}----", tr!["INDEXING DONE", "ИНДЕКСАЦИЯ ЗАВЕРШЕНА"]);
            canceled.store(true, Ordering::SeqCst);
        }
        cancel_thread.join().unwrap();
        emit_event(&events, "summary", serde_json::json!({
            "archives": zip_total_count, "processed": zip_processed, "archives_skipped": zip_skipped,
            "books": cstats.book_indexed, "books_skipped": gstats.book_skipped,
            "ignored": gstats.book_ignored, "errors": gstats.error_count + cstats.error_count,
            "warnings": gstats.warning_count
        }));

        info!(
            "{}: {} {}, {} {}, {} {}",
            tr!["Archives", "Архивов"],
            zip_total_count,
            tr!["found", "найдено"],
            zip_processed,
            tr!["processed", "обработано"],
            zip_skipped,
            tr!["skipped", "пропущено"],
        );
        info!(
            "{}: {} {}, {} {}, {} {}",
            tr!["Books", "Книг"],
            cstats.book_indexed,
            tr!["added", "добавлено"],
            gstats.book_skipped,
            tr!["skipped", "пропущено"],
            gstats.book_ignored,
            tr!["ignored", "проигнорировано"],
        );
        info!(
            "{}: {} {}, {} {}, {} {}, {} {}",
            tr!["Size", "Размер"],
            zip_total_size / 1024 / 1024,
            tr!["MB archive", "МБ архив"],
            gstats.packed_size / 1024 / 1024,
            tr!["MB readed", "МБ прочитано"],
            gstats.unpacked_size / 1024 / 1024,
            tr!["MB unpacked", "МБ распаковано"],
            gstats.parsed_size / 1024 / 1024,
            tr!["MB indexed", "МБ индексировано"],
        );
        info!(
            "{}: {}, {}: {} MB/s",
            tr!["Duration", "Длительность"],
            format_duration(total),
            tr!["Average speed", "Средняя скорость"],
            (gstats.unpacked_size as u128) / total * 1000 / 1024 / 1024,
        );
        info!(
            "{}: {}, {}: {}",
            tr!["Errors", "Ошибок"],
            gstats.error_count + cstats.error_count,
            tr!["Warnings", "Предупреждений"],
            gstats.warning_count,
        );
        if debug {
            debug!("Commits: {}", cstats.commits_count);
            let ue = gstats.time_to_unzip.as_millis() / args.read_threads as u128;
            let pe = gstats.time_to_parse.as_millis() / args.read_threads as u128;
            let ie = gstats.time_to_image.as_millis() / args.read_threads as u128;
            let ce = cstats.time_to_commit.as_millis();
            debug!(
                "unpacking {}%, parse {}%, image resize {}%, commit {}%",
                ue * 100 / total,
                pe * 100 / total,
                ie * 100 / total,
                ce * 100 / total,
            );
        }
        if let Some(lang_stats) = gstats.langs {
            debug!("Language stats:");
            for (lang, count) in lang_stats {
                debug!("\t{}\t{}", lang, count);
            }
        }
    })
    .unwrap();
    ProcessResult::Ok
}

// extract number from string and left-pad it
fn get_numeric_sort_key(filename: &str) -> String {
    let number_re = regex! { r"[0-9]{2,9}" };
    match number_re.find(filename) {
        Some(n) => format!("{:0>9}", n.as_str()),
        None => filename.to_string(),
    }
}

#[test]
fn test_get_numeric_sort_key() {
    assert_eq!(get_numeric_sort_key("ab123cd45ef"), "000000123");
    let mut a = vec!["b", "a", "c345", "d12345", "x001"];
    a.sort_by_key(|x| get_numeric_sort_key(x));
    assert_eq!(a, vec!["x001", "c345", "d12345", "a", "b"]);
}

fn format_duration(ms: u128) -> String {
    let mut s = ms / 1000;
    let h = s / 60 / 60;
    s -= h * 60 * 60;
    let m = s / 60;
    s -= m * 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn decode_filename(raw_filename: &[u8]) -> Option<String> {
    let (charset, confidence, _language) = chardet::detect(raw_filename);
    if confidence > 0.8 {
        let enc_label = chardet::charset2encoding(&charset);
        if let Some(encoding) = Encoding::for_label(enc_label.as_bytes()) {
            let (utf8, _enc, _malformed) = encoding.decode(raw_filename);
            return Some(utf8.to_string());
        }
    }
    None
}

fn is_zip_file(entry: &DirEntry) -> bool {
    entry.metadata().map(|e| !e.is_dir()).unwrap_or(false)
        && file_extension(entry.file_name().to_str().unwrap_or("")) == ".zip"
}

fn process_file<F>(
    zipfile: &str,
    filename: &str,
    data: &[u8],
    lang_filter: F,
    book_formats: &BookFormats,
    opts: &ParseOpts,
    events: &EventLog,
) -> ParsedBook
where
    F: Fn(&str) -> bool,
{
    let mut res = ParsedBook {
        zipfile: zipfile.to_string(),
        filename: filename.to_string(),
        ..Default::default()
    };
    let ext = file_extension(filename);
    if let Some(book_format) = book_formats.get(&ext.as_ref()) {
        //filter eBook by extension
        let pt = Instant::now();
        let parsed_book =
            book_format.parse(data, opts.body || opts.xbody, opts.annotation, opts.cover);
        res.time_to_parse = pt.elapsed();
        match parsed_book {
            Ok(mut b) => {
                res.warning_count += b.warning.len();
                debug!("  {}/{} -> {}", zipfile, filename, &b);
                let lang = if !b.lang.is_empty() { &b.lang[0] } else { "" };
                res.lang = lang.into();
                if lang_filter(lang) {
                    if let Some(img) = b.cover_image {
                        let it = Instant::now();
                        match crate::img_resizer::resize(
                            img.as_slice(),
                            COVER_IMAGE_WIDTH,
                            COVER_IMAGE_HEIGHT,
                        ) {
                            Ok(resized) => b.cover_image = Some(resized),
                            Err(e) => {
                                emit_event(
                                    events,
                                    "image_error",
                                    serde_json::json!({
                                        "archive": zipfile, "file": filename, "error": e.to_string()
                                    }),
                                );
                                error!(
                                    "{}/{} -> {} {}",
                                    zipfile,
                                    filename,
                                    tr!["image resize error", "ошибка изображения"],
                                    e
                                );
                                res.warning_count += 1;
                                b.cover_image = None;
                            }
                        }
                        res.time_to_image = it.elapsed();
                    }
                    res.parsed_size = b.size_of(); //metadata + plain text + cover image
                    if !opts.body && !opts.xbody {
                        b.length = res.parsed_size as u64;
                    }
                    res.state = BookState::Valid(Box::new(b));
                } else {
                    res.state = BookState::Ignored;
                    debug!(
                        "{}/{} -> {} {}",
                        zipfile,
                        filename,
                        tr!["ignore lang", "игнорируем язык"],
                        lang
                    );
                }
            }
            Err(e) => {
                res.state = BookState::Invalid;
                emit_event(
                    events,
                    "parse_error",
                    serde_json::json!({
                        "archive": zipfile, "file": filename, "error": e.to_string()
                    }),
                );
                error!(
                    "{}/{} -> {} {}",
                    zipfile,
                    filename,
                    tr!["parse error", "ошибка разбора"],
                    e
                );
                //and continue
            }
        }
    }
    res
}
