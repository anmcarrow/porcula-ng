use super::http::{Request, Response};
use super::opds::{self, Category, Entry, Link};
use axum::{Router, body::Body, extract::State};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use log::{debug, info};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::net::UdpSocket;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::str;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

use crate::cmd::*;
use crate::fts::{BookMeta, FormatFilter, OrderBy, QueryParams};
use crate::sort::LocalString;
use crate::tr;

const CACHE_IMMUTABLE: u64 = 31_536_000;
const OPDS_PAGE_ENTRIES: usize = 20;

type IndexerProcess = Arc<Mutex<Option<Child>>>;

struct ServerState {
    app: Application,
    fts: BookReader,
    genre_map: GenreMap,
    opds_genres: HashMap<String, String>,
    indexer_process: IndexerProcess,
    search_limits: SearchLimits,
    request_slots: Arc<Semaphore>,
    request_workers: Arc<Semaphore>,
}

#[derive(Serialize, Default)]
struct ProcessState {
    id: Option<u32>,
    code: Option<i32>,
}

#[derive(Serialize)]
struct IndexStatus {
    running: bool,
    pid: Option<u32>,
    exit_code: Option<i32>,
    log: Vec<String>,
}

pub fn run_server(args: &ServerArgs, app: Application) -> ProcessResult {
    let limits = || -> Result<_, String> {
        let max_page_size =
            index::configured_usize(args.search_max_page_size, "PORCULA_SEARCH_MAX_PAGE_SIZE")?
                .unwrap_or(1000);
        let max_window =
            index::configured_usize(args.search_max_window, "PORCULA_SEARCH_MAX_WINDOW")?
                .unwrap_or(10_000);
        let concurrency =
            index::configured_usize(args.request_concurrency, "PORCULA_REQUEST_CONCURRENCY")?
                .unwrap_or(4);
        let queue =
            index::configured_usize(args.request_queue, "PORCULA_REQUEST_QUEUE")?.unwrap_or(16);
        let slots = concurrency
            .checked_add(queue)
            .filter(|&count| count <= Semaphore::MAX_PERMITS)
            .ok_or("Invalid request concurrency or queue size")?;
        if max_page_size < 1000 || max_window < max_page_size || concurrency == 0 {
            return Err("Invalid search limits or request concurrency".to_string());
        }
        Ok((
            SearchLimits {
                max_page_size,
                max_window,
            },
            concurrency,
            slots,
        ))
    };
    let (search_limits, concurrency, slots) = match limits() {
        Ok(limits) => limits,
        Err(error) => return ProcessResult::ConfigError(error),
    };
    let fts = match app.open_book_reader() {
        Ok(x) => x,
        Err(e) => return ProcessResult::IndexError(e),
    };
    info!(
        "{}: {}",
        tr!["Index dir", "Индекс"],
        &app.index_path.display()
    );
    info!(
        "{}: {}",
        tr!["Books dir", "Книги "],
        &app.books_path.display()
    );
    info!(
        "{}: {:?}",
        tr!["Language", "Язык"],
        &app.index_settings.langs
    );
    info!(
        "{}: {:?}",
        tr!["Stemmer", "Стеммер"],
        &app.index_settings.stemmer
    );
    info!("{:?}", &app.index_settings.options);
    info!(
        "{}: http://{}/",
        tr!["Application", "Приложение"],
        &args.listen
    );
    let genre_map = match app.load_genre_map() {
        Ok(x) => x,
        Err(e) => return ProcessResult::ConfigError(e),
    };
    let opds_genres = opds_genre_labels(&genre_map.translation);
    let state = Arc::new(ServerState {
        app,
        fts,
        genre_map,
        opds_genres,
        indexer_process: Arc::new(Mutex::new(None)),
        search_limits,
        request_slots: Arc::new(Semaphore::new(slots)),
        request_workers: Arc::new(Semaphore::new(concurrency)),
    });
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => return ProcessResult::ConfigError(error.to_string()),
    };
    match runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(&args.listen).await?;
        axum::serve(
            listener,
            Router::new().fallback(serve_request).with_state(state),
        )
        .await
    }) {
        Ok(()) => ProcessResult::Ok,
        Err(error) => ProcessResult::ConfigError(error.to_string()),
    }
}

fn opds_genre_labels(original: &HashMap<String, String>) -> HashMap<String, String> {
    if *MESSAGE_LANG == "ru" {
        return original.clone();
    }
    let labels = genre_labels();
    original
        .iter()
        .map(|(code, fallback)| {
            let label = labels.get(code).map_or(fallback, |entry| &entry[0]);
            (code.clone(), label.clone())
        })
        .collect()
}

async fn serve_request(
    State(state): State<Arc<ServerState>>,
    request: axum::http::Request<Body>,
) -> axum::response::Response {
    let (parts, _) = request.into_parts();
    let req = Request::new(parts.method, parts.uri, parts.headers);
    let expensive = matches!(
        req.raw_path().split('/').nth(1),
        Some("search" | "facet" | "opds" | "book" | "cover" | "file_list")
    );
    let permits = if expensive {
        match acquire_request_permits(&state.request_slots, &state.request_workers).await {
            Some(permits) => Some(permits),
            None => {
                let mut response = Response::text("Server busy").with_status_code(503);
                response
                    .headers
                    .push(("retry-after".to_string(), "1".to_string()));
                return response.into_axum();
            }
        }
    } else {
        None
    };
    match tokio::task::spawn_blocking(move || {
        let _permits = permits;
        dispatch(&req, &state)
    })
    .await
    {
        Ok(response) => response.into_axum(),
        Err(error) => Response::text(error.to_string())
            .with_status_code(500)
            .into_axum(),
    }
}

async fn acquire_request_permits(
    slots: &Arc<Semaphore>,
    workers: &Arc<Semaphore>,
) -> Option<(
    tokio::sync::OwnedSemaphorePermit,
    tokio::sync::OwnedSemaphorePermit,
)> {
    let slot = Arc::clone(slots).try_acquire_owned().ok()?;
    let worker = Arc::clone(workers).acquire_owned().await.ok()?;
    Some((slot, worker))
}

#[test]
fn expensive_request_queue_is_bounded_and_cancelable() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let slots = Arc::new(Semaphore::new(2));
        let workers = Arc::new(Semaphore::new(1));
        let first = acquire_request_permits(&slots, &workers).await.unwrap();
        let queued_slots = Arc::clone(&slots);
        let queued_workers = Arc::clone(&workers);
        let queued =
            tokio::spawn(
                async move { acquire_request_permits(&queued_slots, &queued_workers).await },
            );
        for _ in 0..10_000 {
            if slots.available_permits() == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(slots.available_permits(), 0);
        assert!(acquire_request_permits(&slots, &workers).await.is_none());
        queued.abort();
        let _ = queued.await;
        assert_eq!(slots.available_permits(), 1);
        drop(first);
        assert!(acquire_request_permits(&slots, &workers).await.is_some());
    });
}

fn static_override(filename: &str) -> Option<Vec<u8>> {
    let root = Path::new(DEFAULT_ASSETS_DIR).canonicalize().ok()?;
    let file = root.join(filename).canonicalize().ok()?;
    if !file.starts_with(root) {
        return None;
    }
    std::fs::read(file).ok()
}

fn parse_ui_catalog(data: &[u8]) -> Option<HashMap<String, [String; 3]>> {
    let text = std::str::from_utf8(data).ok()?.trim();
    let json = text
        .strip_prefix("window.PORCULA_MESSAGES = ")?
        .trim()
        .strip_suffix(';')?;
    serde_json::from_str(json).ok()
}

fn genre_labels() -> HashMap<String, [String; 2]> {
    let filename = "genre-labels.json";
    let builtin = assets::get(filename).expect("Genre labels not found");
    let mut labels: HashMap<String, [String; 2]> =
        serde_json::from_slice(builtin.content).expect("Invalid built-in genre labels");
    if let Some(local) = static_override(filename)
        && let Ok(overrides) = serde_json::from_slice::<HashMap<String, [String; 2]>>(&local)
    {
        for (code, entry) in overrides {
            if let Some(original) = labels.get_mut(&code) {
                for (value, replacement) in original.iter_mut().zip(entry) {
                    if !replacement.is_empty() {
                        *value = replacement;
                    }
                }
            } else if entry.iter().all(|value| !value.is_empty()) {
                labels.insert(code, entry);
            }
        }
    }
    labels
}

fn localized_script() -> Vec<u8> {
    let builtin = assets::get("i18n-catalog.js").expect("UI catalogue not found");
    let mut messages = parse_ui_catalog(builtin.content).expect("Invalid built-in UI catalogue");
    if let Some(local) = static_override("i18n-catalog.js")
        && let Some(overrides) = parse_ui_catalog(&local)
    {
        for (key, entry) in overrides {
            if let Some(original) = messages.get_mut(&key) {
                for (value, replacement) in original.iter_mut().zip(entry) {
                    if !replacement.is_empty() {
                        *value = replacement;
                    }
                }
            } else if entry.iter().all(|value| !value.is_empty()) {
                messages.insert(key, entry);
            }
        }
    }
    let mut result = format!(
        "window.PORCULA_MESSAGES = {};\nwindow.PORCULA_GENRE_LABELS = {};\n",
        serde_json::to_string(&messages).expect("Could not serialize UI catalogue"),
        serde_json::to_string(&genre_labels()).expect("Could not serialize genre labels")
    )
    .into_bytes();
    let runtime = static_override("i18n.js").unwrap_or_else(|| {
        assets::get("i18n.js")
            .expect("UI localization runtime not found")
            .content
            .to_vec()
    });
    result.extend_from_slice(&runtime);
    result
}

fn dispatch(request: &Request, state: &ServerState) -> Response {
    debug!("req {}", request.raw_url());
    let req = request;
    let path = req.url();
    if req.method == axum::http::Method::GET {
        let relative = match req.raw_path() {
            "/" => "index.html",
            "/indexupdate" => "indexupdate.html",
            "/authors" => "authors.html",
            "/genres" => "genres.html",
            "/keywords" => "keywords.html",
            _ if path.ends_with(".html") || path.ends_with(".htm") => "",
            _ => path.trim_start_matches('/'),
        };
        if relative == "i18n.js" {
            return Response::from_data("application/javascript", localized_script())
                .with_no_cache();
        }
        if relative == "genre-labels.json" {
            return Response::json(&genre_labels()).with_no_cache();
        }
        if Path::new(relative)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            let root = Path::new(DEFAULT_ASSETS_DIR);
            let file = root.join(relative);
            if let (Ok(root), Ok(resolved)) = (root.canonicalize(), file.canonicalize())
                && resolved.starts_with(root)
                && let Ok(data) = std::fs::read(&resolved)
            {
                let guessed = mime_guess::from_path(&resolved).first_or_octet_stream();
                let mime = match resolved.extension().and_then(|ext| ext.to_str()) {
                    Some("html" | "htm") => "text/html; charset=utf8",
                    Some("css") => "text/css; charset=utf8",
                    Some("txt") => "text/plain; charset=utf8",
                    _ => guessed.as_ref(),
                };
                return Response::from_data(mime, data).with_no_cache();
            }
        }
        if let Some(asset) = assets::get(relative) {
            return Response::from_data(asset.content_type, asset.content).with_no_cache();
        }
    }
    let Some(path) = req.raw_path().strip_prefix('/') else {
        return Response::empty_404();
    };
    let parts: Vec<&str> = path.split('/').collect();
    let app = &state.app;
    let fts = &state.fts;
    let genres = &state.genre_map;
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["about"]) => Response::json(&APP_INFO),
        ("GET", ["indexupdate", "info"]) => handler_index_info(req, app, fts, state.search_limits),
        ("GET", ["search"]) => handler_search(req, fts, state.search_limits),
        ("GET", ["facet"]) => handler_facet(req, fts),
        ("GET", ["genre", "translation"]) => Response::json(&genres.translation),
        ("GET", ["cover", zip, file]) => handler_cover(fts, &decode_part(zip), &decode_part(file)),
        ("GET", ["book", zip, file, "render"]) => {
            handler_render(req, fts, app, &decode_part(zip), &decode_part(file))
        }
        ("GET", ["book", zip, file]) | ("GET", ["book", zip, file, _]) => {
            handler_file(req, app, &decode_part(zip), &decode_part(file))
        }
        ("GET", ["opensearch"]) => handler_opensearch_xml(req),
        ("GET", ["file_list"]) => handler_file_list(req, fts),
        ("GET", ["opds"]) => opds_root(req, fts),
        ("GET", ["opds", "search", query]) | ("GET", ["opds", "search", query, ""]) => {
            opds_search_where(req, &decode_part(query))
        }
        ("GET", ["opds", "search", field, query, page]) => match decode_part(page).parse() {
            Ok(page) => opds_search_books(
                req,
                &format!("{}:{}", decode_part(field), decode_part(query)),
                if decode_part(field) == "sequence" {
                    "sequence"
                } else {
                    "default"
                },
                page,
                &state.opds_genres,
                fts,
                state.search_limits,
            ),
            Err(_) => Response::empty_404(),
        },
        ("GET", ["opds", "author"]) => {
            opds_facet(req, "author", None, tr!["Authors", "Авторы"], None, fts)
        }
        ("GET", ["opds", "author", prefix]) => opds_facet(
            req,
            "author",
            Some(&decode_part(prefix)),
            tr!["Authors", "Авторы"],
            None,
            fts,
        ),
        ("GET", ["opds", "genre"]) => opds_facet(
            req,
            "genre",
            None,
            tr!["Genres", "Жанры"],
            Some(&state.opds_genres),
            fts,
        ),
        ("GET", ["opds", "genre", prefix]) => opds_facet(
            req,
            "genre",
            Some(&decode_part(prefix)),
            tr!["Genres", "Жанры"],
            Some(&state.opds_genres),
            fts,
        ),
        ("GET", ["opds", kind @ ("author" | "genre"), prefix, name, page]) => {
            match decode_part(page).parse() {
                Ok(page) => opds_search_books(
                    req,
                    &format!(
                        "facet:/{kind}/{}/{}",
                        decode_part(prefix),
                        decode_part(name)
                    ),
                    "title",
                    page,
                    &state.opds_genres,
                    fts,
                    state.search_limits,
                ),
                Err(_) => Response::empty_404(),
            }
        }
        ("GET", ["indexupdate", "log"]) => get_index_log(req, app),
        ("GET", ["indexupdate", "events"]) => get_index_events(app),
        ("GET", ["indexupdate", "status"]) => get_indexer_status(app, &state.indexer_process),
        ("POST", ["indexupdate", "start"]) => index_start(req, app, &state.indexer_process),
        ("POST", ["indexupdate", "stop"]) => index_stop(req, &state.indexer_process),
        _ => Response::empty_404(),
    }
}

fn decode_part(part: &str) -> String {
    percent_encoding::percent_decode_str(part)
        .decode_utf8_lossy()
        .into_owned()
}

fn urlenc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

fn root_url(req: &Request) -> String {
    let host = match req.header("X-Forwarded-Host") {
        Some(s) => s,
        None => req.header("Host").expect("Unknown server host"),
    };
    let proto = match req.header("X-Forwarded-Proto") {
        Some(s) => s,
        None => {
            if req.is_secure() {
                "https"
            } else {
                "http"
            }
        }
    };
    format!("{proto}://{host}")
}

// Request -> ("http://server:port", "/path?query")
fn split_request_url(req: &Request) -> (String, String) {
    (root_url(req), req.raw_url().to_owned())
}

fn handler_index_info(
    _req: &Request,
    app: &Application,
    fts: &BookReader,
    search_limits: SearchLimits,
) -> Response {
    match &fts.count_all() {
        Ok(count) => {
            let info = IndexInfo {
                count: *count,
                settings: app.index_settings.clone(),
                search_limits,
            };
            Response::json(&info).with_no_cache()
        }
        Err(_) => Response::empty_404(),
    }
}

fn handler_search(req: &Request, fts: &BookReader, limits: SearchLimits) -> Response {
    match req.get_param("query") {
        Some(query) => {
            let formats = match FormatFilter::parse(&req.get_param("formats").unwrap_or_default()) {
                Ok(formats) => formats,
                Err(error) => return Response::text(error).with_status_code(400),
            };
            let parse_parameter = |name: &str, default| match req.get_param(name) {
                Some(value) if !value.is_empty() => value.parse::<usize>().ok(),
                _ => Some(default),
            };
            let Some(limit) = parse_parameter("page_size", DEFAULT_QUERY_LIMIT) else {
                return Response::text("Invalid search page size").with_status_code(400);
            };
            let Some(page) = parse_parameter("page", 0) else {
                return Response::text("Invalid search page").with_status_code(400);
            };
            if limit > limits.max_page_size {
                return Response::text("Search page size limit exceeded").with_status_code(400);
            }
            let Some(offset) = page.checked_mul(limit) else {
                return Response::text("Search result window overflows").with_status_code(400);
            };
            if offset
                .checked_add(limit)
                .is_none_or(|end| end > limits.max_window)
            {
                return Response::text("Search result window limit exceeded").with_status_code(400);
            }
            match fts.search_as_json_filtered(
                &QueryParams {
                    query: &query,
                    stemming: req.get_param("stemming").unwrap_or_default() == "1",
                    disjunction: req.get_param("disjunction").unwrap_or_default() == "1",
                    orderby: req
                        .get_param("order")
                        .and_then(|s| OrderBy::from_str(&s).ok())
                        .unwrap_or_default(),
                    limit,
                    offset,
                    std_parser: req.get_param("std_parser").unwrap_or_default() == "1",
                },
                formats,
            ) {
                Ok(json) => Response::from_data("application/json", json).with_no_cache(),
                Err(e) => Response::text(e.to_string()).with_status_code(500),
            }
        }
        None => Response::empty_404(),
    }
}

fn handler_facet(req: &Request, fts: &BookReader) -> Response {
    let query = req.get_param("query").unwrap_or_default();
    match req.get_param("path") {
        Some(path) => match fts.get_facet(
            &path,
            &QueryParams {
                query: query.as_str(),
                stemming: req.get_param("stemming").unwrap_or_default() == "1",
                disjunction: req.get_param("disjunction").unwrap_or_default() == "1",
                orderby: OrderBy::Default,
                limit: req
                    .get_param("limit")
                    .map(|x| x.parse::<usize>().unwrap_or(DEFAULT_QUERY_LIMIT))
                    .unwrap_or(DEFAULT_QUERY_LIMIT),
                offset: 0,
                std_parser: req.get_param("std_parser").unwrap_or_default() == "1",
            },
        ) {
            Ok(ref data) => Response::json(data).with_no_cache(),
            Err(e) => Response::text(e.to_string()).with_status_code(500),
        },
        None => Response::empty_404(),
    }
}

fn handler_file_list(_req: &Request, fts: &BookReader) -> Response {
    match fts.get_indexed_books(crate::fts::IndexListDetails::Full) {
        Ok(hash) => Response::json(&hash),
        _ => Response::empty_404(),
    }
}

fn handler_render(
    _req: &Request,
    _fts: &BookReader,
    app: &Application,
    zipfile: &str,
    filename: &str,
) -> Response {
    let ext = file_extension(filename);
    match app.book_formats.get(&ext.as_ref()) {
        Some(book_format) => {
            let raw = match read_zipped_file(&app.books_path, zipfile, filename, app.max_book_size)
            {
                Ok(content) => content,
                Err(response) => return response,
            };
            let (title, content) = match book_format.render_to_html(&raw) {
                Ok(rendered) => rendered,
                Err(error) => return Response::text(error).with_status_code(422),
            };
            const TEMPLATE: &str = "render.html";
            const TEMPLATE_SIZE: usize = 1000; //approximate
            let template = Path::new(DEFAULT_ASSETS_DIR).join(TEMPLATE);
            let mut html = String::with_capacity(content.len() + title.len() + TEMPLATE_SIZE);
            let mut buf = String::new();
            //read template from static file or load internal asset
            let tmpl: &str = match std::fs::File::open(template) {
                Ok(mut f) => {
                    f.read_to_string(&mut buf).unwrap();
                    &buf
                }
                _ => {
                    let raw = assets::get(TEMPLATE)
                        .expect("render template not found")
                        .content;
                    str::from_utf8(raw).unwrap()
                }
            };
            let mut start = 0;
            let substr = "{title}";
            if let Some(found) = tmpl.find(substr) {
                html.push_str(&tmpl[start..found]);
                html.push_str(&title);
                start = found + substr.len();
            }
            let substr = "{content}";
            if let Some(found) = tmpl.find(substr) {
                html.push_str(&tmpl[start..found]);
                html.push_str(&content);
                start = found + substr.len();
            }
            html.push_str(&tmpl[start..]);
            Response::from_data("text/html", html).with_no_cache()
        }
        None => Response::empty_404(),
    }
}

fn handler_file(_req: &Request, app: &Application, zipfile: &str, filename: &str) -> Response {
    match app.book_formats.get(&file_extension(filename).as_ref()) {
        Some(book_format) => {
            let content =
                match read_zipped_file(&app.books_path, zipfile, filename, app.max_book_size) {
                    Ok(content) => content,
                    Err(response) => return response,
                };
            Response::from_data(book_format.content_type(), content)
                .with_public_cache(CACHE_IMMUTABLE)
        }
        None => Response::empty_404(),
    }
}

fn handler_cover(fts: &BookReader, zipfile: &str, filename: &str) -> Response {
    match fts.get_cover(zipfile, filename) {
        Ok(Some(cover)) => match STANDARD_NO_PAD.decode(cover) {
            Ok(data) => Response::from_data("image/jpeg", data).with_public_cache(3600),
            Err(error) => {
                log::error!("Failed to decode indexed cover: {error}");
                Response::text("Failed to read cover").with_status_code(500)
            }
        },
        Ok(None) => Response::empty_404(),
        Err(error) => {
            log::error!("Failed to read indexed cover: {error}");
            Response::text("Failed to read cover").with_status_code(500)
        }
    }
}

fn handler_opensearch_xml(req: &Request) -> Response {
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
    <OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
      <ShortName>Porcula</ShortName>
      <Description>Library search</Description>
      <Url type="application/atom+xml;profile=opds-catalog;kind=acquisition" template="{}/opds/search/title/{{searchTerms}}/0"/>
      <Language>ru-RU</Language>
      <OutputEncoding>UTF-8</OutputEncoding>
      <InputEncoding>UTF-8</InputEncoding>
    </OpenSearchDescription>"#,
        root_url(req)
    );
    Response::from_data("application/opensearchdescription+xml", content)
}

fn read_zipped_file(
    books_path: &Path,
    zipfile: &str,
    filename: &str,
    max_book_size: u64,
) -> Result<Vec<u8>, Response> {
    let zip_path = books_path.join(zipfile);
    let reader = std::fs::File::open(zip_path).map_err(|_| Response::empty_404())?;
    let buffered = std::io::BufReader::new(reader);
    let mut zip = zip::ZipArchive::new(buffered).map_err(|_| Response::empty_404())?;
    let file = zip.by_name(filename).map_err(|_| Response::empty_404())?;
    if file.size() > max_book_size {
        return Err(Response::text("Book file size limit exceeded").with_status_code(413));
    }
    let mut content = vec![];
    file.take(max_book_size + 1)
        .read_to_end(&mut content)
        .map_err(|_| Response::text("Unable to read book").with_status_code(500))?;
    if content.len() as u64 > max_book_size {
        return Err(Response::text("Book file size limit exceeded").with_status_code(413));
    }
    Ok(content)
}

fn atom_nav_mime_type() -> Option<&'static str> {
    Some("application/atom+xml;profile=opds-catalog;kind=navigation")
}
#[derive(Clone, Copy)]
enum OpdsFeedKind {
    Navigation,
    Acquisition,
}

impl OpdsFeedKind {
    fn mime_type(self) -> &'static str {
        match self {
            Self::Navigation => "application/atom+xml;profile=opds-catalog;kind=navigation",
            Self::Acquisition => "application/atom+xml;profile=opds-catalog;kind=acquisition",
        }
    }
}

fn opds_response(
    title: &str,
    root: &str,
    path: &str,
    entries: Vec<Entry>,
    kind: OpdsFeedKind,
    prev_url: Option<String>,
    next_url: Option<String>,
) -> Response {
    let abs_url = format!("{root}{path}");
    let mut links = vec![
        Link::new(&abs_url, "self", Some(kind.mime_type())),
        Link::new("/opds", "start", atom_nav_mime_type()),
        Link::new(
            "/opensearch",
            "search",
            Some("application/opensearchdescription+xml"),
        ),
    ];
    if let Some(url) = prev_url {
        let mut link = Link::new(url, "prev", Some(kind.mime_type()));
        link.title = Some(tr!["Previous Page", "Предыдущая страница"]);
        links.push(link);
    }
    if let Some(url) = next_url {
        let mut link = Link::new(url, "next", Some(kind.mime_type()));
        link.title = Some(tr!["Next Page", "Следующая страница"]);
        links.push(link);
    }
    match opds::feed(title, &abs_url, &links, &entries) {
        Ok(body) => Response::from_data(kind.mime_type(), body),
        Err(error) => {
            log::error!("Failed to generate OPDS feed: {error}");
            Response::text("Failed to generate OPDS feed").with_status_code(500)
        }
    }
}

fn opds_root(req: &Request, fts: &BookReader) -> Response {
    let (root_url, req_path) = split_request_url(req);
    let book_count = fts.count_all().unwrap_or(0);
    let mut e = Vec::new();

    for (id, path, title) in [
        ("m:1", "author", tr!["By author", "По авторам"]),
        ("m:2", "genre", tr!["By genre", "По жанрам"]),
    ] {
        let rel_url = format!("/opds/{path}");
        let links = vec![
            Link::new(format!("{root_url}{rel_url}"), "alternate", None),
            Link::new(rel_url, "subsection", atom_nav_mime_type()),
        ];
        let mut entry = Entry::new(id, title, links);
        entry.content = Some(format!("{}: {book_count}", tr!["Books", "Книг"]));
        e.push(entry);
    }

    opds_response(
        "Porcula",
        &root_url,
        &req_path,
        e,
        OpdsFeedKind::Navigation,
        None,
        None,
    )
}

fn opds_search_where(req: &Request, query: &str) -> Response {
    let (root_url, req_path) = split_request_url(req);
    let mut e = Vec::new();

    for (field, title) in [
        ("title", tr!["Search by title", "Поиск по наименованию"]),
        ("author", tr!["Search by author", "Поиск по автору"]),
        ("body", tr!["Search in book text", "Поиск по тексту книги"]),
        ("sequence", tr!["Search in series", "Поиск по серии книг"]),
    ] {
        let rel_url = format!("/opds/search/{field}/{}/0", urlenc(query));
        let links = vec![
            Link::new(format!("{root_url}{rel_url}"), "alternate", None),
            Link::new(rel_url, "subsection", atom_nav_mime_type()),
        ];
        e.push(Entry::new(
            format!("st:{field}:{}", urlenc(query)),
            title,
            links,
        ));
    }

    opds_response(
        tr!["Porcula - search", "Porcula - поиск"],
        &root_url,
        &req_path,
        e,
        OpdsFeedKind::Navigation,
        None,
        None,
    )
}

fn opds_facet(
    req: &Request,
    facet: &str,
    prefix: Option<&str>,
    title: &str,
    translation: Option<&HashMap<String, String>>,
    fts: &BookReader,
) -> Response {
    let (root_url, req_path) = split_request_url(req);
    let path = match prefix {
        Some(x) => format!("/{facet}/{x}"),
        None => format!("/{facet}"),
    };
    match fts.get_facet(&path, &QueryParams::default()) {
        Ok(data) => {
            let mut arr: Vec<(String, u64, String)> = data
                .into_iter()
                .map(|(path, count)| {
                    let code = path.rsplit_once('/').map(|x| x.1).unwrap_or("?");
                    let title = match translation {
                        Some(t) => match t.get(code) {
                            Some(tr) => tr.to_owned(),
                            None => code.to_owned(),
                        },
                        None => code.to_owned(),
                    };
                    (path, count, title)
                })
                .collect::<Vec<(String, u64, String)>>();
            arr.sort_by_cached_key(|(_p, _c, t)| LocalString(t.to_owned()));
            let mut e = Vec::new();
            let updated = time::OffsetDateTime::now_utc();
            for (path, count, title) in arr {
                let mut path = path
                    .split('/')
                    .map(urlenc)
                    .collect::<Vec<String>>()
                    .join("/");
                //append page to final path, i.e. "/author/A/Abcd" -> "/author/A/Abcd/0"
                if prefix.is_some() {
                    path.push_str("/0");
                }
                let rel_url = format!("/opds{}", &path);
                let abs_url = format!("{}{}", &root_url, &rel_url);
                let links = vec![
                    Link::new(&abs_url, "alternate", None),
                    Link::new(&rel_url, "subsection", atom_nav_mime_type()),
                ];
                let mut entry = Entry::new(&abs_url, title, links);
                entry.updated = updated;
                entry.content = Some(format!("{}: {}", tr!["Books", "Книг"], count));
                e.push(entry);
            }
            opds_response(
                title,
                &root_url,
                &req_path,
                e,
                OpdsFeedKind::Navigation,
                None,
                None,
            )
        }
        Err(e) => Response::text(e.to_string()).with_status_code(500),
    }
}

fn opds_search_books(
    req: &Request,
    query: &str,
    orderby: &str,
    page: usize,
    translation: &HashMap<String, String>,
    fts: &BookReader,
    limits: SearchLimits,
) -> Response {
    let Some(offset) = page.checked_mul(OPDS_PAGE_ENTRIES).filter(|&offset| {
        offset
            .checked_add(OPDS_PAGE_ENTRIES)
            .is_some_and(|end| end <= limits.max_window)
    }) else {
        return Response::text("Search result window limit exceeded").with_status_code(400);
    };
    let (root_url, req_path) = split_request_url(req);
    let base_path = req.raw_path().rsplit_once('/').map(|(base, _)| base);
    let query_suffix = req.raw_url().find('?').map_or("", |n| &req.raw_url()[n..]);
    let page_url = |page| base_path.map(|base| format!("{base}/{page}{query_suffix}"));
    let prev_url = page.checked_sub(1).and_then(page_url);
    let params = QueryParams {
        query,
        orderby: OrderBy::from_str(orderby).unwrap_or_default(),
        limit: OPDS_PAGE_ENTRIES,
        offset,
        ..QueryParams::default()
    };
    match fts.search_as_meta(&params) {
        Ok(data) => {
            let next_url =
                opds_next_page(page, offset, data.len(), limits.max_window).and_then(page_url);
            let mut e = Vec::new();
            for i in data {
                e.push(opds_book_entry(i, &root_url, translation));
            }
            opds_response(
                tr!["Porcula - books", "Porcula - книги"],
                &root_url,
                &req_path,
                e,
                OpdsFeedKind::Acquisition,
                prev_url,
                next_url,
            )
        }
        Err(e) => Response::text(e.to_string()).with_status_code(500),
    }
}

fn opds_next_page(page: usize, offset: usize, count: usize, window: usize) -> Option<usize> {
    if count < OPDS_PAGE_ENTRIES
        || offset
            .checked_add(OPDS_PAGE_ENTRIES * 2)
            .is_none_or(|end| end > window)
    {
        None
    } else {
        page.checked_add(1)
    }
}

#[test]
fn opds_next_page_stays_within_incomplete_window() {
    assert_eq!(opds_next_page(48, 960, 20, 1001), Some(49));
    assert_eq!(opds_next_page(49, 980, 20, 1001), None);
    assert_eq!(opds_next_page(48, 960, 19, 1001), None);
    assert_eq!(opds_next_page(0, usize::MAX - 10, 20, usize::MAX), None);
}

fn opds_book_entry(book: BookMeta, root_url: &str, translation: &HashMap<String, String>) -> Entry {
    let rel_url = format!("/book/{}/{}", urlenc(&book.zipfile), urlenc(&book.filename));
    let cover_url = format!(
        "/cover/{}/{}",
        urlenc(&book.zipfile),
        urlenc(&book.filename)
    );
    let abs_url = format!("{root_url}{rel_url}");
    let mut links = vec![
        Link::new(&abs_url, "alternate", None),
        Link::new(
            &rel_url,
            "http://opds-spec.org/acquisition/open-access",
            Some(if file_extension(&book.filename) == ".epub" {
                "application/epub+zip"
            } else {
                "application/fb2"
            }),
        ),
    ];
    if book.has_cover {
        links.push(Link::new(
            &cover_url,
            "http://opds-spec.org/image",
            Some("image/jpeg"),
        ));
        links.push(Link::new(
            &cover_url,
            "http://opds-spec.org/image/thumbnail",
            Some("image/jpeg"),
        ));
    }
    let mut entry = Entry::new(
        format!("b:{}/{}", urlenc(&book.zipfile), urlenc(&book.filename)),
        book.title,
        links,
    );
    entry.content = book.annotation;
    if let Some(sequence) = book.sequence {
        entry.summary = Some(format!(
            "{}: {} {}",
            tr!["Sequence", "Серия"],
            sequence,
            book.seqnum.unwrap_or(0)
        ));
    }
    entry.authors = book.author;
    entry.contributors = book.translator;
    entry.categories = book
        .genre
        .into_iter()
        .chain(book.keyword)
        .map(|genre| Category {
            label: translation.get(&genre).cloned(),
            term: genre,
        })
        .collect();
    if !book.lang.is_empty() {
        entry.language = Some(book.lang);
    }
    entry.issued = book.date;
    entry
}

fn get_index_log(req: &Request, app: &Application) -> Response {
    let page = req
        .get_param("page")
        .and_then(|s| s.parse::<isize>().ok())
        .unwrap_or(0);
    let page_size = req
        .get_param("page_size")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50);
    let mut log_path = app.index_path.clone();
    log_path.push("index.log");
    match crate::log_reader::read(&log_path, page, page_size) {
        Ok(s) => Response::text(s),
        Err(e) => Response::text(e.to_string()).with_status_code(500),
    }
}

fn get_index_events(app: &Application) -> Response {
    let path = app.index_path.join("index.events.jsonl");
    let events = match crate::log_reader::read(path, -1, 100) {
        Ok(text) => text
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|event| {
                event.get("code").and_then(|code| code.as_str()).is_some()
                    && event
                        .get("params")
                        .and_then(|params| params.as_object())
                        .is_some()
            })
            .collect::<Vec<_>>(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            log::error!("Failed to read indexing events: {error}");
            return Response::json(&serde_json::json!({"error": "Failed to read indexing events"}))
                .with_status_code(500)
                .with_no_cache();
        }
    };
    Response::json(&events).with_no_cache()
}

fn process_state(child: &mut Option<Child>) -> ProcessState {
    let mut state = ProcessState::default();
    if let Some(child) = child {
        state.id = Some(child.id());
        if let Ok(Some(exit_status)) = child.try_wait() {
            state.id = None;
            state.code = exit_status.code();
        }
    }
    state
}

fn check_indexer_state(index_process: &IndexerProcess) -> ProcessState {
    process_state(&mut index_process.lock().unwrap())
}

fn get_indexer_state(_req: &Request, indexer_process: &IndexerProcess) -> Response {
    let state = check_indexer_state(indexer_process);
    Response::json::<ProcessState>(&state)
}

fn get_indexer_status(app: &Application, indexer_process: &IndexerProcess) -> Response {
    let state = check_indexer_state(indexer_process);
    let log = match crate::log_reader::read(app.index_path.join("index.log"), -1, 10) {
        Ok(log) => log.lines().map(str::to_owned).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            log::error!("Failed to read index log: {error}");
            return Response::json(&serde_json::json!({"error": "Failed to read index log"}))
                .with_status_code(500)
                .with_no_cache();
        }
    };
    Response::json(&IndexStatus {
        running: state.id.is_some(),
        pid: state.id,
        exit_code: state.code,
        log,
    })
    .with_no_cache()
}

fn index_start(req: &Request, app: &Application, indexer_process: &IndexerProcess) -> Response {
    let mut guard = indexer_process.lock().unwrap();
    let state = process_state(&mut guard);
    if let Some(pid) = state.id {
        let text = format!("Indexer still running, pid={pid}");
        return Response::text(text).with_status_code(409);
    }
    let index_path = &app.index_path;
    let mut log_path = index_path.clone();
    log_path.push("index.log");
    let executable = std::env::current_exe().unwrap();
    let log_file1 = match OpenOptions::new().create(true).append(true).open(&log_path) {
        Ok(file) => file,
        Err(error) => return Response::text(error.to_string()).with_status_code(500),
    };
    let log_file2 = match OpenOptions::new().create(true).append(true).open(&log_path) {
        Ok(file) => file,
        Err(error) => return Response::text(error.to_string()).with_status_code(500),
    };
    let stdout = Stdio::from(log_file1);
    let stderr = Stdio::from(log_file2);
    let child = Command::new(executable)
        .arg("-i")
        .arg(index_path)
        .arg("--books-dir")
        .arg(&app.books_path)
        .arg("--max-book-size")
        .arg((app.max_book_size / (1024 * 1024)).to_string())
        .arg("index")
        .env("PORCULA_INDEX_EVENTS", "1")
        .stdout(stdout)
        .stderr(stderr)
        .spawn();
    match child {
        Ok(c) => {
            *guard = Some(c);
            drop(guard);
            get_indexer_state(req, indexer_process)
        }
        Err(e) => Response::text(e.to_string()).with_status_code(500),
    }
}

fn index_stop(req: &Request, indexer_process: &IndexerProcess) -> Response {
    let Some(pid) = check_indexer_state(indexer_process).id else {
        return get_indexer_state(req, indexer_process);
    };
    // try cancel indexing nicely
    if let Ok(socket) = UdpSocket::bind("127.0.0.1:0") {
        debug!("sending STOP signal to indexing process");
        if let Ok(_bytes) = socket.send_to(b"STOP", CANCEL_LISTEN_ADDR) {
            debug!("waiting 10s");
            std::thread::sleep(std::time::Duration::new(10, 0));
        }
    }
    {
        debug!("kill indexing process");
        // mutex scope
        let indexer_process = indexer_process.clone();
        let mut guard = indexer_process.lock().unwrap();
        if let Some(ref mut child) = *guard
            && child.id() == pid
            && matches!(child.try_wait(), Ok(None))
            && let Err(error) = child.kill()
        {
            return Response::text(error.to_string()).with_status_code(500);
        }
    }
    get_indexer_state(req, indexer_process)
}

#[cfg(test)]
mod opds_tests {
    use super::*;
    use roxmltree::{Document, Node};

    const ATOM: &str = "http://www.w3.org/2005/Atom";
    const DC: &str = "http://purl.org/dc/terms/";

    fn response_body(response: Response) -> (String, Vec<(String, String)>) {
        let headers = response
            .headers
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let body = String::from_utf8(response.data).unwrap();
        (body, headers)
    }

    fn child<'a, 'input>(node: Node<'a, 'input>, namespace: &str, name: &str) -> Node<'a, 'input> {
        node.children()
            .find(|child| child.has_tag_name((namespace, name)))
            .unwrap_or_else(|| panic!("missing {namespace}:{name}"))
    }

    fn links(node: Node<'_, '_>, rel: &str) -> Vec<(String, Option<String>)> {
        node.children()
            .filter(|child| {
                child.has_tag_name((ATOM, "link")) && child.attribute("rel") == Some(rel)
            })
            .map(|link| {
                (
                    link.attribute("href").unwrap().to_owned(),
                    link.attribute("type").map(str::to_owned),
                )
            })
            .collect()
    }

    fn parse_feed(body: &str, headers: &[(String, String)], kind: OpdsFeedKind) {
        let content_type = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.as_str());
        assert_eq!(content_type, Some(kind.mime_type()));

        let doc = Document::parse(body).unwrap();
        let feed = doc.root_element();
        assert!(feed.has_tag_name((ATOM, "feed")));
        let id = child(feed, ATOM, "id").text().unwrap();
        assert!(!id.is_empty());
        assert!(!child(feed, ATOM, "title").text().unwrap().is_empty());
        let timestamp = child(feed, ATOM, "updated").text().unwrap();
        assert!(
            time::OffsetDateTime::parse(timestamp, &time::format_description::well_known::Rfc3339)
                .is_ok()
        );
        assert!(!timestamp.starts_with("1970-01-01"));
        assert_eq!(
            child(child(feed, ATOM, "author"), ATOM, "name").text(),
            Some("Porcula")
        );

        let self_links = links(feed, "self");
        assert_eq!(self_links.len(), 1);
        assert_eq!(self_links[0].0, id);
        assert_eq!(self_links[0].1.as_deref(), Some(kind.mime_type()));
        assert_eq!(links(feed, "start")[0].1.as_deref(), atom_nav_mime_type());
        assert_eq!(links(feed, "search")[0].0, "/opensearch");
        assert_eq!(
            links(feed, "search")[0].1.as_deref(),
            Some("application/opensearchdescription+xml")
        );

        let mut ids = std::collections::HashSet::new();
        for entry in feed
            .children()
            .filter(|node| node.has_tag_name((ATOM, "entry")))
        {
            let id = child(entry, ATOM, "id").text().unwrap();
            assert!(!id.is_empty());
            assert!(!id.chars().any(char::is_whitespace));
            assert!(ids.insert(id));
            assert!(!child(entry, ATOM, "title").text().unwrap().is_empty());
            let timestamp = child(entry, ATOM, "updated").text().unwrap();
            assert!(
                time::OffsetDateTime::parse(
                    timestamp,
                    &time::format_description::well_known::Rfc3339
                )
                .is_ok()
            );
            assert!(!timestamp.starts_with("1970-01-01"));
            if matches!(kind, OpdsFeedKind::Acquisition) {
                assert!(entry.children().any(|link| {
                    link.has_tag_name((ATOM, "link"))
                        && link
                            .attribute("rel")
                            .is_some_and(|rel| rel.starts_with("http://opds-spec.org/acquisition"))
                        && link.attribute("type").is_some_and(|mime| !mime.is_empty())
                }));
            }
        }
    }

    #[test]
    fn navigation_feed_and_search_discovery_follow_opds_12() {
        let req = Request::fake_http(
            "GET",
            "/opds/search/query",
            vec![("Host".into(), "catalog.example".into())],
            vec![],
        );
        let (body, headers) = response_body(opds_search_where(&req, "some terms"));
        parse_feed(&body, &headers, OpdsFeedKind::Navigation);
        let doc = Document::parse(&body).unwrap();
        let entries = doc
            .root_element()
            .children()
            .filter(|node| node.has_tag_name((ATOM, "entry")))
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 4);
        for entry in entries {
            assert_eq!(
                links(entry, "subsection")[0].1.as_deref(),
                atom_nav_mime_type()
            );
        }

        let (description, headers) = response_body(handler_opensearch_xml(&req));
        assert!(headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type")
                && value == "application/opensearchdescription+xml"
        }));
        assert!(
            description
                .contains(r#"type="application/atom+xml;profile=opds-catalog;kind=acquisition""#)
        );
        assert!(description.contains("/opds/search/title/{searchTerms}/0"));
    }

    #[test]
    fn acquisition_feed_has_acquisition_media_types_and_complete_atom_entries() {
        let book = BookMeta {
            zipfile: "library archive.zip".into(),
            filename: "folder/book #1.fb2".into(),
            has_cover: true,
            length: 42,
            title: "Test & <book> \"quoted\"".into(),
            lang: "en".into(),
            date: Some("1925 & later".into()),
            genre: vec!["sf".into()],
            keyword: vec!["fantasy".into()],
            author: vec!["Example & Author".into()],
            translator: vec!["Example <Translator>".into()],
            sequence: Some("Series & <co>".into()),
            seqnum: Some(3),
            annotation: Some("Text & <annotation> \"quoted\"".into()),
        };
        let translations = HashMap::from([("sf".into(), "Sci-fi & \"fantasy\"".into())]);
        let entry = opds_book_entry(book, "https://catalog.example", &translations);
        let (body, headers) = response_body(opds_response(
            "Books & <more>",
            "https://catalog.example",
            "/opds/search/title/test/1?x=1&y=\"2\"",
            vec![entry],
            OpdsFeedKind::Acquisition,
            Some("/opds/search/title/test/0".into()),
            Some("/opds/search/title/test/2".into()),
        ));
        parse_feed(&body, &headers, OpdsFeedKind::Acquisition);
        let doc = Document::parse(&body).unwrap();
        let feed = doc.root_element();
        assert_eq!(child(feed, ATOM, "title").text(), Some("Books & <more>"));
        assert!(links(feed, "self")[0].0.ends_with("?x=1&y=\"2\""));
        let entry = child(feed, ATOM, "entry");
        assert_eq!(
            child(entry, ATOM, "title").text(),
            Some("Test & <book> \"quoted\"")
        );
        assert_eq!(
            child(entry, ATOM, "content").text(),
            Some("Text & <annotation> \"quoted\"")
        );
        assert!(
            child(entry, ATOM, "summary")
                .text()
                .unwrap()
                .contains("Series & <co> 3")
        );
        assert_eq!(
            child(child(entry, ATOM, "author"), ATOM, "name").text(),
            Some("Example & Author")
        );
        assert_eq!(
            child(child(entry, ATOM, "contributor"), ATOM, "name").text(),
            Some("Example <Translator>")
        );
        assert_eq!(child(entry, DC, "language").text(), Some("en"));
        assert_eq!(child(entry, DC, "issued").text(), Some("1925 & later"));
        let categories = entry
            .children()
            .filter(|node| node.has_tag_name((ATOM, "category")))
            .collect::<Vec<_>>();
        assert!(
            categories
                .iter()
                .any(|node| node.attribute("term") == Some("fantasy"))
        );
        assert!(
            categories
                .iter()
                .any(|node| node.attribute("term") == Some("sf")
                    && node.attribute("label") == Some("Sci-fi & \"fantasy\""))
        );
        let acquisition = links(entry, "http://opds-spec.org/acquisition/open-access");
        assert_eq!(acquisition[0].1.as_deref(), Some("application/fb2"));
        let id = child(entry, ATOM, "id").text().unwrap();
        assert!(id.contains("%20"));
        assert!(id.contains("%23"));

        for rel in ["prev", "next"] {
            assert_eq!(
                links(feed, rel)[0].1.as_deref(),
                Some(OpdsFeedKind::Acquisition.mime_type())
            );
        }
    }
}
