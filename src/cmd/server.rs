use super::http::{Request, Response};
use atom_syndication::{
    Category, ContentBuilder, Entry, EntryBuilder, FeedBuilder, LinkBuilder, Person,
    extension::{Extension, ExtensionMap},
};
use axum::{Router, body::Body, extract::State};
use log::{debug, info};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs::OpenOptions;
use std::net::UdpSocket;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::str;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use crate::cmd::*;
use crate::fts::{BookMeta, OrderBy, QueryParams};
use crate::sort::LocalString;
use crate::tr;

const CACHE_IMMUTABLE: u64 = 31_536_000;
const CACHE_STATIC_ASSET: u64 = 86_400;
const OPDS_PAGE_ENTRIES: usize = 20;

type IndexerProcess = Arc<Mutex<Option<Child>>>;

struct ServerState {
    app: Application,
    fts: BookReader,
    genre_map: GenreMap,
    indexer_process: IndexerProcess,
}

#[derive(Serialize, Default)]
struct ProcessState {
    id: Option<u32>,
    code: Option<i32>,
}

pub fn run_server(args: &ServerArgs, app: Application) -> ProcessResult {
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
        "{}: http://{}/porcula/home.html",
        tr!["Application", "Приложение"],
        &args.listen
    );
    let genre_map = match app.load_genre_map() {
        Ok(x) => x,
        Err(e) => return ProcessResult::ConfigError(e),
    };
    let state = Arc::new(ServerState {
        app,
        fts,
        genre_map,
        indexer_process: Arc::new(Mutex::new(None)),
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

async fn serve_request(
    State(state): State<Arc<ServerState>>,
    request: axum::http::Request<Body>,
) -> axum::response::Response {
    let (parts, _) = request.into_parts();
    let req = Request::new(parts.method, parts.uri, parts.headers);
    match tokio::task::spawn_blocking(move || dispatch(&req, &state)).await {
        Ok(response) => response.into_axum(),
        Err(error) => Response::text(error.to_string())
            .with_status_code(500)
            .into_axum(),
    }
}

fn dispatch(request: &Request, state: &ServerState) -> Response {
    debug!("req {}", request.raw_url());
    let stripped = request.remove_prefix(DEFAULT_BASE_URL);
    let req = stripped.as_ref().unwrap_or(request);
    let path = req.url();
    {
        let relative = path.trim_start_matches('/');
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
                let etag = resolved
                    .metadata()
                    .ok()
                    .and_then(|metadata| metadata.modified().ok())
                    .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|modified| (modified.as_secs() ^ 0xd3f4_0305_c9f8_e911_u64).to_string());
                let mut response = Response::from_data(mime, data).with_public_cache(3600);
                if let Some(etag) = etag {
                    if req.header("If-None-Match") == Some(etag.as_str()) {
                        response.status = 304;
                        response.data.clear();
                    }
                    response.headers.push(("etag".into(), etag));
                }
                return response;
            }
        }
        if let Some(asset) = path.split('/').nth(1).and_then(assets::get) {
            return Response::from_data(asset.content_type, asset.content)
                .with_public_cache(CACHE_STATIC_ASSET);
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
        ("GET", ["index", "info"]) => handler_index_info(req, app, fts),
        ("GET", ["search"]) => handler_search(req, fts),
        ("GET", ["facet"]) => handler_facet(req, fts),
        ("GET", ["genre", "translation"]) => Response::json(&genres.translation),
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
                &genres.translation,
                fts,
            ),
            Err(_) => Response::empty_404(),
        },
        ("GET", ["opds", "author"]) => opds_facet(req, "author", None, "Авторы", None, fts),
        ("GET", ["opds", "author", prefix]) => opds_facet(
            req,
            "author",
            Some(&decode_part(prefix)),
            "Авторы",
            None,
            fts,
        ),
        ("GET", ["opds", "genre"]) => {
            opds_facet(req, "genre", None, "Жанры", Some(&genres.translation), fts)
        }
        ("GET", ["opds", "genre", prefix]) => opds_facet(
            req,
            "genre",
            Some(&decode_part(prefix)),
            "Жанры",
            Some(&genres.translation),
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
                    &genres.translation,
                    fts,
                ),
                Err(_) => Response::empty_404(),
            }
        }
        ("GET", ["index", "log"]) => get_index_log(req, app),
        ("GET", ["index", "state"]) => get_indexer_state(req, &state.indexer_process),
        ("POST", ["index", "start"]) => index_start(req, app, &state.indexer_process),
        ("POST", ["index", "stop"]) => index_stop(req, &state.indexer_process),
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

// Request -> ("http://server:port", "/prefix/path")
fn split_request_url(req: &Request) -> (String, String) {
    (root_url(req), format!("/porcula{}", req.url()))
}

fn handler_index_info(_req: &Request, app: &Application, fts: &BookReader) -> Response {
    match &fts.count_all() {
        Ok(count) => {
            let info = IndexInfo {
                count: *count,
                settings: app.index_settings.clone(),
            };
            Response::json(&info).with_no_cache()
        }
        Err(_) => Response::empty_404(),
    }
}

fn handler_search(req: &Request, fts: &BookReader) -> Response {
    match req.get_param("query") {
        Some(query) => {
            let limit: usize = req
                .get_param("page_size")
                .unwrap_or_default()
                .parse()
                .unwrap_or(DEFAULT_QUERY_LIMIT);
            let page: usize = req
                .get_param("page")
                .and_then(|s| s.parse().ok())
                .unwrap_or_default();
            match fts.search_as_json(&QueryParams {
                query: &query,
                stemming: req.get_param("stemming").unwrap_or_default() == "1",
                disjunction: req.get_param("disjunction").unwrap_or_default() == "1",
                orderby: req
                    .get_param("order")
                    .and_then(|s| OrderBy::from_str(&s).ok())
                    .unwrap_or_default(),
                limit,
                offset: page * limit,
                std_parser: req.get_param("std_parser").unwrap_or_default() == "1",
            }) {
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
            let raw = read_zipped_file(&app.books_path, zipfile, filename);
            let (title, content) = book_format.render_to_html(&raw).unwrap(); //result is Vec<u8> but valid UTF-8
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
            Response::from_data("text/html", html).with_public_cache(CACHE_IMMUTABLE)
        }
        None => Response::empty_404(),
    }
}

fn handler_file(_req: &Request, app: &Application, zipfile: &str, filename: &str) -> Response {
    match app.book_formats.get(&file_extension(filename).as_ref()) {
        Some(book_format) => {
            let content = read_zipped_file(&app.books_path, zipfile, filename);
            Response::from_data(book_format.content_type(), content)
                .with_public_cache(CACHE_IMMUTABLE)
        }
        None => Response::empty_404(),
    }
}

fn handler_opensearch_xml(req: &Request) -> Response {
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
    <OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
      <ShortName>Porcula</ShortName>
      <Description>Library search</Description>
      <Url type="application/atom+xml;profile=opds-catalog;kind=acquisition" template="{}/porcula/opds/search/title/{{searchTerms}}/0"/>
      <Language>ru-RU</Language>
      <OutputEncoding>UTF-8</OutputEncoding>
      <InputEncoding>UTF-8</InputEncoding>
    </OpenSearchDescription>"#,
        root_url(req)
    );
    Response::from_data("application/opensearchdescription+xml", content)
}

pub fn read_zipped_file(books_path: &Path, zipfile: &str, filename: &str) -> Vec<u8> {
    let zip_path = books_path.join(zipfile);
    let reader = std::fs::File::open(zip_path).unwrap();
    let buffered = std::io::BufReader::new(reader);
    let mut zip = zip::ZipArchive::new(buffered).unwrap();
    let mut file = zip.by_name(filename).unwrap();
    let mut content = vec![];
    file.read_to_end(&mut content).unwrap();
    content
}

fn atom_nav_mime_type() -> Option<String> {
    Some("application/atom+xml;profile=opds-catalog;kind=navigation".to_string())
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
    let abs_url = format!("{root}/porcula{path}",);
    let mut ns = BTreeMap::<String, String>::new();
    ns.insert("dc".into(), "http://purl.org/dc/terms/".into());

    let mut links = vec![
        LinkBuilder::default()
            .href(&abs_url)
            .rel("self".to_string())
            .mime_type(Some(kind.mime_type().to_string()))
            .build(),
        LinkBuilder::default()
            .href("/porcula/opds".to_string())
            .rel("start".to_string())
            .mime_type(atom_nav_mime_type())
            .build(),
        LinkBuilder::default()
            .href("/porcula/opensearch".to_string())
            .rel("search".to_string())
            .mime_type(Some("application/opensearchdescription+xml".to_string()))
            .build(),
    ];
    if let Some(url) = prev_url {
        links.push(
            LinkBuilder::default()
                .href(url)
                .rel("prev".to_string())
                .title(Some(
                    tr!["Previous Page", "Предыдущая страница"].to_string(),
                ))
                .mime_type(Some(kind.mime_type().to_string()))
                .build(),
        );
    }
    if let Some(url) = next_url {
        links.push(
            LinkBuilder::default()
                .href(url)
                .rel("next".to_string())
                .title(Some(tr!["Next Page", "Следующая страница"].to_string()))
                .mime_type(Some(kind.mime_type().to_string()))
                .build(),
        );
    }
    let mut f = FeedBuilder::default()
        .title(title)
        .subtitle(Some("Porcula library OPDS catalog".into()))
        .id(abs_url)
        .icon(Some("favicon.ico".into()))
        .namespaces(ns)
        .updated(chrono::Utc::now())
        .links(links)
        .entries(entries)
        .build();
    f.set_authors(vec![Person {
        name: "Porcula".into(),
        ..Default::default()
    }]);
    Response::from_data(kind.mime_type(), f.to_string())
}

fn opds_root(req: &Request, fts: &BookReader) -> Response {
    let (root_url, req_path) = split_request_url(req);
    let book_count = fts.count_all().unwrap_or(0);
    let mut e = Vec::new();

    let links = vec![
        LinkBuilder::default()
            .href(format!("{root_url}/porcula/opds/author"))
            .rel("alternate".to_string())
            .build(),
        LinkBuilder::default()
            .href("/porcula/opds/author".to_string())
            .rel("subsection".to_string())
            .mime_type(atom_nav_mime_type())
            .build(),
    ];
    e.push(
        EntryBuilder::default()
            .updated(chrono::Utc::now())
            .id("m:1".to_string())
            .title(tr!["By author", "По авторам"])
            .links(links)
            .content(Some(
                ContentBuilder::default()
                    .value(Some(format!("{}: {}", tr!["Books", "Книг"], book_count)))
                    .build(),
            ))
            .build(),
    );

    let links = vec![
        LinkBuilder::default()
            .href(format!("{root_url}/porcula/opds/genre"))
            .rel("alternate".to_string())
            .build(),
        LinkBuilder::default()
            .href("/porcula/opds/genre".to_string())
            .rel("subsection".to_string())
            .mime_type(atom_nav_mime_type())
            .build(),
    ];
    e.push(
        EntryBuilder::default()
            .updated(chrono::Utc::now())
            .id("m:2".to_string())
            .title(tr!["By genre", "По жанрам"])
            .links(links)
            .content(Some(
                ContentBuilder::default()
                    .value(Some(format!("{}: {book_count}", tr!["Books", "Книг"])))
                    .build(),
            ))
            .build(),
    );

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

    let rel_url = format!("/porcula/opds/search/title/{}/0", urlenc(query));
    let abs_url = format!("{}{}", &root_url, &rel_url);
    let links = vec![
        LinkBuilder::default()
            .href(abs_url)
            .rel("alternate".to_string())
            .build(),
        LinkBuilder::default()
            .href(rel_url)
            .rel("subsection".to_string())
            .mime_type(atom_nav_mime_type())
            .build(),
    ];
    e.push(
        EntryBuilder::default()
            .updated(chrono::Utc::now())
            .id(format!("st:title:{}", urlenc(query)))
            .title(tr!["Search by title", "Поиск по наименованию"])
            .links(links)
            .build(),
    );

    let rel_url = format!("/porcula/opds/search/author/{}/0", urlenc(query));
    let abs_url = format!("{}{}", &root_url, &rel_url);
    let links = vec![
        LinkBuilder::default()
            .href(abs_url)
            .rel("alternate".to_string())
            .build(),
        LinkBuilder::default()
            .href(rel_url)
            .rel("subsection".to_string())
            .mime_type(atom_nav_mime_type())
            .build(),
    ];
    e.push(
        EntryBuilder::default()
            .updated(chrono::Utc::now())
            .id(format!("st:author:{}", urlenc(query)))
            .title(tr!["Search by author", "Поиск по автору"])
            .links(links)
            .build(),
    );

    let rel_url = format!("/porcula/opds/search/body/{}/0", urlenc(query));
    let abs_url = format!("{}{}", &root_url, &rel_url);
    let links = vec![
        LinkBuilder::default()
            .href(abs_url)
            .rel("alternate".to_string())
            .build(),
        LinkBuilder::default()
            .href(rel_url)
            .rel("subsection".to_string())
            .mime_type(atom_nav_mime_type())
            .build(),
    ];
    e.push(
        EntryBuilder::default()
            .updated(chrono::Utc::now())
            .id(format!("st:body:{}", urlenc(query)))
            .title(tr!["Search in book text", "Поиск по тексту книги"])
            .links(links)
            .build(),
    );

    let rel_url = format!("/porcula/opds/search/sequence/{}/0", urlenc(query));
    let abs_url = format!("{}{}", &root_url, &rel_url);
    let links = vec![
        LinkBuilder::default()
            .href(abs_url)
            .rel("alternate".to_string())
            .build(),
        LinkBuilder::default()
            .href(rel_url)
            .rel("subsection".to_string())
            .mime_type(atom_nav_mime_type())
            .build(),
    ];
    e.push(
        EntryBuilder::default()
            .updated(chrono::Utc::now())
            .id(format!("st:sequence:{}", urlenc(query)))
            .title(tr!["Search in series", "Поиск по серии книг"])
            .links(links)
            .build(),
    );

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
            let updated = chrono::Utc::now();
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
                let rel_url = format!("/porcula/opds{}", &path);
                let abs_url = format!("{}{}", &root_url, &rel_url);
                let links = vec![
                    LinkBuilder::default()
                        .href(&abs_url)
                        .rel("alternate".to_string())
                        .build(),
                    LinkBuilder::default()
                        .href(&rel_url)
                        .rel("subsection".to_string())
                        .mime_type(atom_nav_mime_type())
                        .build(),
                ];
                e.push(
                    EntryBuilder::default()
                        .updated(updated)
                        .id(&abs_url)
                        .title(title)
                        .content(Some(
                            ContentBuilder::default()
                                .value(Some(format!("{}: {}", tr!["Books", "Книг"], count)))
                                .build(),
                        ))
                        .links(links)
                        .build(),
                );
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
) -> Response {
    let (root_url, req_path) = split_request_url(req);
    //split path to base and page
    let mut path_parts = req_path.split('/').map(urlenc).collect::<Vec<String>>();
    let prev_url = if page == 0 || path_parts.len() < 2 {
        None
    } else {
        let n = path_parts.len() - 1;
        path_parts[n] = format!("{}", page - 1);
        Some(path_parts.join("/"))
    };
    let params = QueryParams {
        query,
        orderby: OrderBy::from_str(orderby).unwrap_or_default(),
        limit: OPDS_PAGE_ENTRIES,
        offset: page * OPDS_PAGE_ENTRIES,
        ..QueryParams::default()
    };
    match fts.search_as_meta(&params) {
        Ok(data) => {
            let next_url = if data.len() < OPDS_PAGE_ENTRIES {
                None
            } else {
                let n = path_parts.len() - 1;
                path_parts[n] = format!("{}", page + 1);
                Some(path_parts.join("/"))
            };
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

fn opds_book_entry(book: BookMeta, root_url: &str, translation: &HashMap<String, String>) -> Entry {
    let rel_url = format!(
        "/porcula/book/{}/{}",
        urlenc(&book.zipfile),
        urlenc(&book.filename)
    );
    let cover_url = format!(
        "/porcula/book/{}/{}/cover",
        urlenc(&book.zipfile),
        urlenc(&book.filename)
    );
    let abs_url = format!("{root_url}{rel_url}");
    let links = vec![
        LinkBuilder::default()
            .href(&abs_url)
            .rel("alternate".to_string())
            .build(),
        LinkBuilder::default()
            .href(&rel_url)
            .rel("http://opds-spec.org/acquisition/open-access".to_string())
            .mime_type(Some("application/fb2".to_string()))
            .build(),
        LinkBuilder::default()
            .href(&cover_url)
            .rel("http://opds-spec.org/image".to_string())
            .mime_type(Some("image/jpeg".to_string()))
            .build(),
    ];
    let mut entry = EntryBuilder::default()
        .id(format!(
            "b:{}/{}",
            urlenc(&book.zipfile),
            urlenc(&book.filename)
        ))
        .title(book.title)
        .updated(chrono::Utc::now())
        .links(links)
        .build();
    if let Some(annotation) = book.annotation {
        entry.set_content(Some(
            ContentBuilder::default().value(Some(annotation)).build(),
        ));
    }
    if let Some(sequence) = book.sequence {
        let text = format!(
            "{}: {} {}",
            tr!["Sequence", "Серия"],
            sequence,
            book.seqnum.unwrap_or(0)
        );
        entry.set_summary(Some(text.into()));
    }
    entry.set_authors(
        book.author
            .iter()
            .map(|author| Person {
                name: author.to_owned(),
                email: None,
                uri: None,
                ..Default::default()
            })
            .collect::<Vec<Person>>(),
    );
    entry.set_contributors(
        book.translator
            .iter()
            .map(|translator| Person {
                name: translator.to_owned(),
                ..Default::default()
            })
            .collect::<Vec<Person>>(),
    );
    entry.set_categories(
        book.genre
            .iter()
            .chain(book.keyword.iter())
            .map(|genre| Category {
                term: genre.to_owned(),
                scheme: None,
                label: translation.get(genre).map(|x| x.to_owned()),
            })
            .collect::<Vec<Category>>(),
    );
    let mut dc_elements = BTreeMap::new();
    if !book.lang.is_empty() {
        dc_elements.insert(
            "language".into(),
            vec![Extension {
                name: "dc:language".into(),
                value: Some(book.lang),
                ..Default::default()
            }],
        );
    }
    if let Some(date) = book.date {
        dc_elements.insert(
            "issued".into(),
            vec![Extension {
                name: "dc:issued".into(),
                value: Some(date),
                ..Default::default()
            }],
        );
    }
    if !dc_elements.is_empty() {
        let extensions: ExtensionMap = [("dc".into(), dc_elements)].into();
        entry.set_extensions(extensions);
    }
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

fn check_indexer_state(index_process: &IndexerProcess) -> ProcessState {
    let mut state = ProcessState::default();
    let mut guard = index_process.lock().unwrap();
    if let Some(ref mut child) = *guard {
        state.id = Some(child.id());
        if let Ok(Some(exit_status)) = child.try_wait() {
            state.id = None;
            state.code = exit_status.code();
        }
    }
    state
}

fn get_indexer_state(_req: &Request, indexer_process: &IndexerProcess) -> Response {
    let state = check_indexer_state(indexer_process);
    Response::json::<ProcessState>(&state)
}

fn index_start(req: &Request, app: &Application, indexer_process: &IndexerProcess) -> Response {
    let state = check_indexer_state(indexer_process);
    if let Some(pid) = state.id {
        let text = format!("Indexer still running, pid={pid}");
        return Response::text(text).with_status_code(409);
    }
    let index_path = &app.index_path;
    let mut log_path = index_path.clone();
    log_path.push("index.log");
    let executable = std::env::current_exe().unwrap();
    let log_file1 = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .unwrap();
    let log_file2 = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .unwrap();
    let stdout = Stdio::from(log_file1);
    let stderr = Stdio::from(log_file2);
    let child = Command::new(executable)
        .arg("-i")
        .arg(index_path)
        .arg("index")
        .stdout(stdout)
        .stderr(stderr)
        .spawn();
    match child {
        Ok(c) => {
            {
                // mutex scope
                let indexer_process = indexer_process.clone();
                let mut guard = indexer_process.lock().unwrap();
                *guard = Some(c);
            }
            get_indexer_state(req, indexer_process)
        }
        Err(e) => Response::text(e.to_string()).with_status_code(500),
    }
}

fn index_stop(req: &Request, indexer_process: &IndexerProcess) -> Response {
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
        if let Some(ref mut child) = *guard {
            child.kill().unwrap();
        }
    }
    get_indexer_state(req, indexer_process)
}

#[cfg(test)]
mod opds_tests {
    use super::*;
    use atom_syndication::Feed;

    fn response_body(response: Response) -> (String, Vec<(String, String)>) {
        let headers = response
            .headers
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let body = String::from_utf8(response.data).unwrap();
        (body, headers)
    }

    fn parse_feed(response: Response, kind: OpdsFeedKind) -> Feed {
        let (body, headers) = response_body(response);
        let content_type = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.as_str());
        assert_eq!(content_type, Some(kind.mime_type()));

        let feed = Feed::read_from(body.as_bytes()).unwrap();
        assert!(!feed.id().is_empty());
        assert!(!feed.title().as_str().is_empty());
        assert!(!feed.updated().to_string().starts_with("1970-01-01"));
        assert!(!feed.authors().is_empty());

        let self_links = feed
            .links()
            .iter()
            .filter(|link| link.rel() == "self")
            .collect::<Vec<_>>();
        assert_eq!(self_links.len(), 1);
        assert_eq!(self_links[0].href(), feed.id());
        assert_eq!(self_links[0].mime_type(), Some(kind.mime_type()));

        let start = feed
            .links()
            .iter()
            .find(|link| link.rel() == "start")
            .unwrap();
        assert_eq!(start.mime_type(), atom_nav_mime_type().as_deref());

        let search = feed
            .links()
            .iter()
            .find(|link| link.rel() == "search")
            .unwrap();
        assert_eq!(
            search.mime_type(),
            Some("application/opensearchdescription+xml")
        );
        assert_eq!(search.href(), "/porcula/opensearch");

        let mut ids = std::collections::HashSet::new();
        for entry in feed.entries() {
            assert!(!entry.id().is_empty());
            assert!(!entry.id().chars().any(char::is_whitespace));
            assert!(ids.insert(entry.id()));
            assert!(!entry.title().as_str().is_empty());
            assert!(!entry.updated().to_string().starts_with("1970-01-01"));
            if matches!(kind, OpdsFeedKind::Acquisition) {
                assert!(entry.links().iter().any(|link| {
                    link.rel().starts_with("http://opds-spec.org/acquisition")
                        && link.mime_type().is_some_and(|mime| !mime.is_empty())
                }));
            }
        }
        feed
    }

    #[test]
    fn navigation_feed_and_search_discovery_follow_opds_12() {
        let req = Request::fake_http(
            "GET",
            "/opds/search/query",
            vec![("Host".into(), "catalog.example".into())],
            vec![],
        );
        let feed = parse_feed(
            opds_search_where(&req, "some terms"),
            OpdsFeedKind::Navigation,
        );
        assert_eq!(feed.entries().len(), 4);
        for entry in feed.entries() {
            assert!(entry.links().iter().any(|link| {
                link.rel() == "subsection" && link.mime_type() == atom_nav_mime_type().as_deref()
            }));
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
        assert!(description.contains("/porcula/opds/search/title/{searchTerms}/0"));
    }

    #[test]
    fn acquisition_feed_has_acquisition_media_types_and_complete_atom_entries() {
        let book = BookMeta {
            zipfile: "library archive.zip".into(),
            filename: "folder/book #1.fb2".into(),
            length: 42,
            title: "Test book".into(),
            lang: "en".into(),
            date: Some("1925".into()),
            genre: vec![],
            keyword: vec!["fantasy".into()],
            author: vec!["Example Author".into()],
            translator: vec!["Example Translator".into()],
            sequence: None,
            seqnum: None,
            annotation: None,
        };
        let entry = opds_book_entry(book, "https://catalog.example", &HashMap::new());
        let feed = parse_feed(
            opds_response(
                "Books",
                "https://catalog.example",
                "/opds/search/title/test/1",
                vec![entry],
                OpdsFeedKind::Acquisition,
                Some("/porcula/opds/search/title/test/0".into()),
                Some("/porcula/opds/search/title/test/2".into()),
            ),
            OpdsFeedKind::Acquisition,
        );

        let entry = &feed.entries()[0];
        assert_eq!(entry.contributors().len(), 1);
        let dc_elements = entry.extensions().get("dc").unwrap();
        assert_eq!(dc_elements["language"][0].value(), Some("en"));
        assert_eq!(dc_elements["issued"][0].value(), Some("1925"));
        assert!(
            entry
                .categories()
                .iter()
                .any(|category| category.term() == "fantasy")
        );
        let acquisition = entry
            .links()
            .iter()
            .find(|link| link.rel() == "http://opds-spec.org/acquisition/open-access")
            .unwrap();
        assert_eq!(acquisition.mime_type(), Some("application/fb2"));
        assert!(entry.id().contains("%20"));
        assert!(entry.id().contains("%23"));

        for rel in ["prev", "next"] {
            let link = feed.links().iter().find(|link| link.rel() == rel).unwrap();
            assert_eq!(
                link.mime_type(),
                Some(OpdsFeedKind::Acquisition.mime_type())
            );
        }
    }
}
