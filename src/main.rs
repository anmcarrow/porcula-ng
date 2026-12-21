use log::{LevelFilter, debug, info};
use std::collections::HashMap;
use std::path::Path;

#[macro_use]
mod lazy_regex;
mod assets;
mod epub_parser;
mod fb2_parser;
mod fts;
mod genre_map;
mod img_resizer;
mod letter_replacer;
mod log_reader;
mod memory_budget;
mod mtime_checker;
mod query_tokenizer;
mod sort;
mod types;
#[macro_use]
pub mod cmd;

use self::cmd::*;
use crate::types::*;

fn main() -> ProcessResult {
    // TODO: Audit that the environment access only happens in single-threaded code.
    unsafe { std::env::set_var("RUST_BACKTRACE", "1") }; //force backtrace in every environment
    let args = cmd::parse_args();
    env_logger::Builder::new()
        .filter_level(if args.debug {
            LevelFilter::Debug
        } else {
            LevelFilter::Info
        })
        .format_timestamp_secs()
        .filter_module("tantivy", LevelFilter::Warn)
        .parse_default_env()
        .init();
    debug!("{:?}", args);

    let max_book_size_mb = match args.max_book_size {
        Some(size) => size,
        None => match std::env::var("PORCULA_MAX_BOOK_SIZE_MB") {
            Ok(value) => match value.parse::<u64>() {
                Ok(size) => size,
                Err(_) => {
                    return ProcessResult::ConfigError(
                        "Invalid PORCULA_MAX_BOOK_SIZE_MB".to_string(),
                    );
                }
            },
            Err(_) => DEFAULT_MAX_BOOK_SIZE_MB,
        },
    };
    let max_book_size = match max_book_size_mb.checked_mul(1024 * 1024) {
        Some(size) if size > 0 && size < u64::MAX => size,
        _ => return ProcessResult::ConfigError("Invalid maximum book size".to_string()),
    };

    let index_path = Path::new(&args.index_dir).to_path_buf();
    //auto-create index directory when indexing
    if !index_path.exists()
        && let Some(cmd::Command::Index(_)) = args.command
    {
        match std::fs::create_dir(&index_path) {
            Ok(()) => info!(
                "{}: {}",
                tr!["Directory created", "Создан каталог"],
                index_path.canonicalize().unwrap().display()
            ),
            Err(e) => {
                return ProcessResult::IndexError(format!(
                    "{}: {}",
                    tr!["Error creating directory", "Ошибка создания каталога"],
                    e
                ));
            }
        }
    }
    //canonicalize() DON'T WORK ON WINDOWS WITH DIRECTORY SYMLINK
    #[cfg(not(target_os = "windows"))]
    let index_path = match index_path.canonicalize() {
        Ok(x) => x,
        Err(e) => {
            return ProcessResult::ConfigError(format!(
                "{}: {}\n{}\n{}",
                tr!["Not found index directory", "Не найден индексный каталог"],
                index_path.display(),
                e,
                tr![
                    "Run 'index' command or use --index-dir option",
                    "Запустите команду 'index' или укажите путь опцией --index-dir"
                ],
            ));
        }
    };

    let index_settings = match IndexSettings::load(&args) {
        Ok(x) => x,
        Err(e) => return ProcessResult::IndexError(e),
    };

    let books_path = match args.books_dir {
        Some(path) => Path::new(&path).to_path_buf(), // from command line
        None => Path::new(&index_settings.books_dir).to_path_buf(), // from config
    };

    let books_path = match books_path.canonicalize() {
        Ok(x) => x,
        Err(e) => {
            return ProcessResult::ConfigError(format!(
                "{}: {}, {}\n{}",
                tr!["Not found books directory", "Не найден каталог с книгами"],
                index_settings.books_dir,
                e,
                tr!["Use --books-dir option", "Укажите путь опцией --books-dir"],
            ));
        }
    };

    let mut book_formats: BookFormats = HashMap::new();
    book_formats.insert(".fb2", Box::new(fb2_parser::Fb2BookFormat {}));
    book_formats.insert(".epub", Box::new(epub_parser::EpubBookFormat {}));

    let app = Application {
        index_settings,
        books_path,
        max_book_size,
        index_path,
        book_formats,
        debug: args.debug,
    };

    match args.command {
        None => run_server(&ServerArgs::default(), app),
        Some(Command::Server(args)) => run_server(&args, app),
        Some(Command::Index(args)) => run_index(&args, app),
        Some(Command::Query(args)) => run_query(&args, app),
        Some(Command::Facet(args)) => run_facet(&args, app),
    }
}
