use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};

struct TestServer {
    child: Child,
    dir: PathBuf,
    port: u16,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn request(port: u16, method: &str, path: &str) -> (u16, String, Vec<u8>) {
    request_with_headers(port, method, path, "")
}

fn assert_navigation(html: &str, active: &str) {
    for path in ["/", "/genres", "/authors", "/keywords", "/indexupdate"] {
        assert!(html.contains(&format!("href=\"{path}\"")), "{path}");
    }
    assert!(html.contains(&format!("href=\"{active}\" aria-current=\"page\"")));
    assert_eq!(html.matches("aria-current=\"page\"").count(), 1);
    assert_footer(html);
}

fn assert_footer(html: &str) {
    assert!(html.contains("<footer class=\"site-footer\">"));
    assert!(html.contains("href=\"https://github.com/anmcarrow/porcula-ng\""));
    assert!(html.contains("href=\"https://www.apache.org/licenses/LICENSE-2.0\""));
}

fn request_with_headers(
    port: u16,
    method: &str,
    path: &str,
    extra: &str,
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n{extra}\r\n"
    )
    .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let headers = String::from_utf8(response[..split].to_vec()).unwrap();
    let status = headers
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, headers, response[split + 4..].to_vec())
}

fn epub_fixture() -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="OEBPS/book.opf"/></rootfiles></container>"#,
        ),
        (
            "OEBPS/book.opf",
            r#"<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Unique EPUB</dc:title><dc:creator>Mary Shelley</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="c" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#,
        ),
        (
            "OEBPS/chapter.xhtml",
            r#"<html><body><h1>Chapter One</h1><p>Unusual searchable content.</p><script>alert('unsafe')</script><img src="https://example.invalid/x" onerror="alert(1)"/></body></html>"#,
        ),
    ] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn http_catalog_uses_root_urls() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("porcula-http-{}-{unique}", std::process::id()));
    let books = dir.join("books");
    let index = dir.join("index");
    std::fs::create_dir_all(&books).unwrap();
    let fb2 = br#"<?xml version="1.0" encoding="UTF-8"?><FictionBook><description><title-info><genre>sf</genre><author><first-name>Jane</first-name><last-name>Doe</last-name></author><book-title>Example Book</book-title><lang>ru</lang></title-info></description><body><section><p>Example running text</p></section></body></FictionBook>"#;
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let fb2_cover = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?><FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><genre>sf</genre><author><first-name>Jane</first-name><last-name>Doe</last-name></author><book-title>Example Book</book-title><lang>en</lang><coverpage><image l:href="#cover"></image></coverpage></title-info></description><body><section><p>Example text</p></section></body><binary id="cover" content-type="image/png">{}</binary></FictionBook>"##,
        STANDARD.encode(image.into_inner())
    );
    let archive = std::fs::File::create(books.join("books.zip")).unwrap();
    let epub = epub_fixture();
    let mut zip = zip::ZipWriter::new(archive);
    zip.start_file(
        "folder/sub folder/book #1.fb2",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(fb2_cover.as_bytes()).unwrap();
    zip.start_file("book #1.FB2", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(fb2).unwrap();
    zip.start_file(
        "folder.fb2/book.epub",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(&epub).unwrap();
    zip.start_file("broken.epub", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"not an epub").unwrap();
    zip.finish().unwrap();

    let binary = env!("CARGO_BIN_EXE_porcula");
    let result = Command::new(binary)
        .args([
            "--books-dir",
            books.to_str().unwrap(),
            "--index-dir",
            index.to_str().unwrap(),
            "index",
            "--stemmer=en",
            "--index-threads=1",
            "--memory-size=128",
            "--batch-size=16",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let active_books = dir.join("active-books");
    std::fs::create_dir(&active_books).unwrap();
    std::fs::copy(books.join("books.zip"), active_books.join("books.zip")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    std::fs::create_dir(dir.join("static")).unwrap();
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static/index.html"),
        dir.join("static/index.html"),
    )
    .unwrap();
    let child = Command::new(binary)
        .args([
            "--books-dir",
            active_books.to_str().unwrap(),
            "--index-dir",
            index.to_str().unwrap(),
            "server",
            "--listen",
            &format!("127.0.0.1:{port}"),
        ])
        .current_dir(&dir)
        .env("LC_MESSAGES", "en_US.UTF-8")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let server = TestServer { child, dir, port };
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", server.port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let (status, headers, body) = request(server.port, "GET", "/?query=Example");
    assert_eq!(status, 200);
    let home = String::from_utf8(body).unwrap();
    assert_navigation(&home, "/");
    assert!(home.contains("/indexupdate/info"));
    assert!(home.contains(
        r#"<span class="search-toggle" style="display:none"><input type="checkbox" id="stemming""#
    ));
    assert!(headers.to_ascii_lowercase().contains("no-store"));
    std::fs::write(server.dir.join("static/index.html"), "updated UI").unwrap();
    let (status, headers, body) =
        request_with_headers(server.port, "GET", "/", "If-None-Match: \"old\"\r\n");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("no-store"));
    assert_eq!(body, b"updated UI");
    std::fs::remove_file(server.dir.join("static/index.html")).unwrap();
    let (status, headers, body) = request(server.port, "GET", "/");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("no-store"));
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("href=\"/indexupdate\"")
    );
    for path in [
        "/i18n.js",
        "/i18n-catalog.js",
        "/i18n.css",
        "/genre-labels.json",
    ] {
        let (status, headers, body) = request(server.port, "GET", path);
        assert_eq!(status, 200, "{path}");
        assert!(headers.to_ascii_lowercase().contains("no-store"), "{path}");
        assert!(!body.is_empty(), "{path}");
    }
    let catalog_path = server.dir.join("static/i18n-catalog.js");
    std::fs::write(&catalog_path, "invalid catalogue").unwrap();
    let (_, _, body) = request(server.port, "GET", "/i18n.js");
    let script = String::from_utf8(body).unwrap();
    assert!(script.contains("window.PORCULA_MESSAGES = "));
    assert!(script.contains("window.PORCULA_GENRE_LABELS = "));
    assert!(script.contains("window.porculaI18n"));
    std::fs::write(
        &catalog_path,
        r#"window.PORCULA_MESSAGES = {"nav.search":["Look up","",""]};"#,
    )
    .unwrap();
    let (_, _, body) = request(server.port, "GET", "/i18n.js");
    let script = String::from_utf8(body).unwrap();
    let json = script
        .lines()
        .next()
        .unwrap()
        .strip_prefix("window.PORCULA_MESSAGES = ")
        .unwrap()
        .strip_suffix(';')
        .unwrap();
    let merged: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(
        merged["nav.search"],
        serde_json::json!(["Look up", "Поиск", "Пошук"])
    );
    std::fs::remove_file(catalog_path).unwrap();
    let genre_labels_path = server.dir.join("static/genre-labels.json");
    std::fs::write(&genre_labels_path, "invalid catalogue").unwrap();
    let (_, _, body) = request(server.port, "GET", "/genre-labels.json");
    let labels: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(labels["sf"][0], "Science fiction");
    std::fs::write(&genre_labels_path, r#"{"sf":["Star fiction",""]}"#).unwrap();
    let (_, _, body) = request(server.port, "GET", "/genre-labels.json");
    let labels: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        labels["sf"],
        serde_json::json!(["Star fiction", "Наукова фантастика"])
    );
    std::fs::remove_file(genre_labels_path).unwrap();
    for (path, text) in [
        ("/authors", "Список авторов"),
        ("/genres", "Cписок жанров"),
        ("/keywords", "ключевых слов"),
        ("/indexupdate", "Индексация книг"),
    ] {
        let (status, headers, body) = request(server.port, "GET", path);
        assert_eq!(status, 200, "{path}");
        assert!(headers.to_ascii_lowercase().contains("text/html"));
        assert!(headers.to_ascii_lowercase().contains("no-store"), "{path}");
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains(text), "{path}");
        assert_navigation(&body, path);
        if path == "/indexupdate" {
            for endpoint in ["start", "stop", "status", "log"] {
                assert!(body.contains(&format!("/indexupdate/{endpoint}")));
            }
        }
    }
    for path in [
        "/porcula/home.html",
        "/porcula/opds",
        "/home.html",
        "/index.html",
        "/authors.html",
        "/genres.html",
        "/keywords.html",
        "/indexupdate.html",
    ] {
        assert_eq!(request(server.port, "GET", path).0, 404, "{path}");
    }
    let (status, _, body) = request(server.port, "GET", "/about");
    assert_eq!(status, 200);
    assert!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["version"].is_string());
    let (status, _, body) = request(server.port, "GET", "/opds/genre/fiction");
    assert_eq!(status, 200);
    let feed = String::from_utf8(body).unwrap();
    assert!(feed.contains("Science fiction"), "{feed}");
    let (_, _, body) = request(server.port, "GET", "/genre/translation");
    let translations: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(translations["sf"], "Научная фантастика");
    let (status, headers, body) = request(server.port, "GET", "/search?query=Example&page_size=5");
    assert_eq!(status, 200);
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("cache-control: no-cache")
    );
    let search: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(search["matches"].as_array().unwrap().len(), 2);
    let filtered_query = "/search?query=Example%20Unique&disjunction=1";
    for (formats, expected) in [("", 3), ("fb2", 2), ("epub", 1), ("fb2,epub", 3)] {
        let (status, _, body) = request(
            server.port,
            "GET",
            &format!("{filtered_query}&formats={formats}&page_size=1"),
        );
        assert_eq!(status, 200);
        let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(result["total"], expected, "{formats}");
        assert_eq!(result["matches"].as_array().unwrap().len(), 1);
    }
    let (_, _, first) = request(
        server.port,
        "GET",
        &format!("{filtered_query}&formats=fb2&page_size=1&page=0&order=title"),
    );
    let (_, _, second) = request(
        server.port,
        "GET",
        &format!("{filtered_query}&formats=fb2&page_size=1&page=1&order=title"),
    );
    let first: serde_json::Value = serde_json::from_slice(&first).unwrap();
    let second: serde_json::Value = serde_json::from_slice(&second).unwrap();
    assert_eq!(first["total"], 2);
    assert_eq!(second["total"], 2);
    assert_ne!(first["matches"][0]["facet"], second["matches"][0]["facet"]);
    assert_eq!(
        request(
            server.port,
            "GET",
            &format!("{filtered_query}&formats=invalid")
        )
        .0,
        400
    );
    let (status, _, body) = request(
        server.port,
        "GET",
        "/search?query=Example&std_parser=1&formats=fb2",
    );
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["total"],
        2
    );
    let (status, _, body) = request(
        server.port,
        "GET",
        "/search?query=runs&stemming=1&std_parser=1",
    );
    assert_eq!(status, 200);
    let stemmed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stemmed["matches"].as_array().unwrap().len(), 1);
    let (status, _, body) = request(server.port, "GET", "/search?query=searchable");
    assert_eq!(status, 200);
    let epub_search: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(epub_search["total"], 1);
    assert_eq!(epub_search["matches"][0]["title"][0], "Unique EPUB");
    assert_eq!(epub_search["matches"][0]["author"][0], "Shelley Mary");
    let download = "/book/books%2Ezip/folder%2Efb2%2Fbook%2Eepub";
    let (status, headers, data) = request(server.port, "GET", download);
    assert_eq!(status, 200);
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("application/epub+zip")
    );
    assert_eq!(data, epub);
    let (status, _, data) = request(server.port, "GET", &format!("{download}/render"));
    assert_eq!(status, 200);
    let html = String::from_utf8(data).unwrap();
    assert_footer(&html);
    assert!(html.contains("Unusual searchable content."));
    assert!(!html.contains("alert('unsafe')"));
    assert!(!html.contains("example.invalid"));
    assert_eq!(
        request(server.port, "GET", "/book/books%2Ezip/broken%2Eepub/render").0,
        422
    );
    let (status, _, data) = request(server.port, "GET", "/opds/search/title/Unique/0");
    assert_eq!(status, 200);
    let xml = String::from_utf8(data).unwrap();
    assert!(xml.contains("application/epub+zip"));
    assert!(xml.contains(download));
    let indexed_book = search["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|book| {
            book["facet"].as_array().unwrap().iter().any(|facet| {
                facet.as_str() == Some("/file/books.zip/folder/sub folder/book #1.fb2")
            })
        })
        .unwrap();
    let indexed_cover = STANDARD_NO_PAD
        .decode(indexed_book["cover_image"][0].as_str().unwrap())
        .unwrap();
    assert_eq!(request(server.port, "GET", "/facet?path=%2Fauthor").0, 200);
    let (status, headers, body) = request(server.port, "GET", "/opensearch");
    assert_eq!(status, 200);
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("application/opensearchdescription+xml")
    );
    assert!(String::from_utf8(body).unwrap().contains(&format!(
        "http://127.0.0.1:{port}/opds/search/title/{{searchTerms}}/0"
    )));
    let (status, headers, body) = request(server.port, "GET", "/opds?x=1&y=2");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("kind=navigation"));
    let body = String::from_utf8(body).unwrap();
    let navigation = roxmltree::Document::parse(&body).unwrap();
    assert!(
        navigation
            .root_element()
            .has_tag_name(("http://www.w3.org/2005/Atom", "feed"))
    );
    assert!(navigation.root_element().children().any(|node| {
        node.has_tag_name(("http://www.w3.org/2005/Atom", "link"))
            && node.attribute("rel") == Some("self")
            && node.attribute("href")
                == Some(format!("http://127.0.0.1:{port}/opds?x=1&y=2").as_str())
    }));
    assert_eq!(
        navigation
            .descendants()
            .filter(|node| node.has_tag_name(("http://www.w3.org/2005/Atom", "entry")))
            .count(),
        2
    );
    let (status, _, body) = request(
        server.port,
        "GET",
        "/opds/search/title/Example%20Book/1?x=1&y=2",
    );
    assert_eq!(status, 200);
    let body = String::from_utf8(body).unwrap();
    let feed = roxmltree::Document::parse(&body).unwrap();
    assert!(feed.root_element().children().any(|node| {
        node.has_tag_name(("http://www.w3.org/2005/Atom", "link"))
            && node.attribute("rel") == Some("self")
            && node.attribute("href")
                == Some(
                    format!("http://127.0.0.1:{port}/opds/search/title/Example%20Book/1?x=1&y=2")
                        .as_str(),
                )
    }));
    assert!(feed.root_element().children().any(|node| {
        node.has_tag_name(("http://www.w3.org/2005/Atom", "link"))
            && node.attribute("rel") == Some("prev")
            && node.attribute("href") == Some("/opds/search/title/Example%20Book/0?x=1&y=2")
    }));
    let (status, headers, body) = request(server.port, "GET", "/opds/search/title/Example/0");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("kind=acquisition"));
    let body = String::from_utf8(body).unwrap();
    let catalog = roxmltree::Document::parse(&body).unwrap();
    for (download, expected, has_cover) in [
        ("/book/books%2Ezip/book%20%231%2EFB2", fb2.as_slice(), false),
        (
            "/book/books%2Ezip/folder%2Fsub%20folder%2Fbook%20%231%2Efb2",
            fb2_cover.as_bytes(),
            true,
        ),
    ] {
        let book = catalog
            .descendants()
            .find(|node| {
                node.has_tag_name(("http://www.w3.org/2005/Atom", "entry"))
                    && node.children().any(|link| {
                        link.has_tag_name(("http://www.w3.org/2005/Atom", "link"))
                            && link.attribute("rel")
                                == Some("http://opds-spec.org/acquisition/open-access")
                            && link.attribute("href") == Some(download)
                    })
            })
            .unwrap_or_else(|| panic!("missing OPDS download URL: {download}"));
        assert!(book.children().any(|node| {
            node.has_tag_name(("http://www.w3.org/2005/Atom", "title"))
                && node.text() == Some("Example Book")
        }));
        let (status, _, body) = request(server.port, "GET", download);
        assert_eq!(status, 200, "download URL: {download}");
        assert_eq!(body, expected);

        for rel in [
            "http://opds-spec.org/image",
            "http://opds-spec.org/image/thumbnail",
        ] {
            let link = book.children().find(|node| {
                node.has_tag_name(("http://www.w3.org/2005/Atom", "link"))
                    && node.attribute("rel") == Some(rel)
            });
            if has_cover {
                let link = link.unwrap_or_else(|| panic!("missing OPDS {rel}"));
                assert_eq!(link.attribute("type"), Some("image/jpeg"));
                let (status, headers, body) =
                    request(server.port, "GET", link.attribute("href").unwrap());
                assert_eq!(status, 200);
                assert!(
                    headers
                        .to_ascii_lowercase()
                        .contains("content-type: image/jpeg")
                );
                assert_eq!(body, indexed_cover);
                assert_eq!(
                    image::guess_format(&body).unwrap(),
                    image::ImageFormat::Jpeg
                );
                assert!(image::load_from_memory(&body).is_ok());
            } else {
                assert!(link.is_none());
            }
        }
        if !has_cover {
            assert_eq!(
                request(server.port, "GET", "/cover/books%2Ezip/book%20%231%2EFB2").0,
                404
            );
            let (status, _, body) = request(server.port, "GET", &format!("{download}/cover"));
            assert_eq!(status, 200);
            assert_eq!(body, expected);
        }
    }
    assert_eq!(
        request(server.port, "GET", "/cover/missing.zip/missing.fb2").0,
        404
    );
    assert_eq!(
        request(server.port, "GET", "/cover/books%2Ezip/folder").0,
        404
    );
    let (status, _, body) = request(
        server.port,
        "GET",
        "/book/books%2Ezip/folder%2Fsub%20folder%2Fbook%20%231%2Efb2",
    );
    assert_eq!(status, 200);
    assert_eq!(body, fb2_cover.as_bytes());
    let (status, headers, body) = request(
        server.port,
        "GET",
        "/book/books%2Ezip/folder%2Fsub%20folder%2Fbook%20%231%2Efb2/render",
    );
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("no-store"));
    let rendered = String::from_utf8(body).unwrap();
    assert_footer(&rendered);
    assert!(rendered.contains("Example text"));
    assert!(rendered.contains("src=\"/render.js\""));
    for path in [
        "/render.css",
        "/render.js",
        "/common.js",
        "/jquery-3.8.0.min.js",
    ] {
        let (status, headers, _) = request(server.port, "GET", path);
        assert_eq!(status, 200, "{path}");
        assert!(headers.to_ascii_lowercase().contains("no-store"), "{path}");
    }
    let (status, _, body) = request(server.port, "GET", "/indexupdate/info");
    assert_eq!(status, 200);
    assert!(serde_json::from_slice::<serde_json::Value>(&body).is_ok());
    for (method, path) in [
        ("GET", "/index/info"),
        ("GET", "/index/state"),
        ("GET", "/index/log"),
        ("POST", "/index/start"),
        ("POST", "/index/stop"),
    ] {
        assert_eq!(request(server.port, method, path).0, 404, "{method} {path}");
    }
    let (status, _, body) = request(server.port, "POST", "/indexupdate/stop");
    assert_eq!(status, 200);
    let state: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(state["id"].is_null());
    let (status, headers, body) = request(server.port, "GET", "/indexupdate/status");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("no-cache"));
    let state: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(state["running"], false);
    assert!(state["pid"].is_null());
    assert!(state["exit_code"].is_null());
    assert_eq!(state["log"], serde_json::json!([]));
    let (status, headers, body) = request(server.port, "GET", "/indexupdate/events");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("no-cache"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!([])
    );

    let log_path = index.join("index.log");
    std::fs::write(&log_path, "one\ntwo").unwrap();
    let (status, _, body) = request(server.port, "GET", "/indexupdate/log?page=-1&page_size=1");
    assert_eq!(status, 200);
    assert_eq!(body, b"two");
    let (_, _, body) = request(server.port, "GET", "/indexupdate/status");
    let state: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(state["log"], serde_json::json!(["one", "two"]));
    for ending in ["", "\n"] {
        let log = (0..15)
            .map(|n| format!("строка {n}: {}", "x".repeat(400)))
            .collect::<Vec<_>>()
            .join("\n")
            + ending;
        std::fs::write(&log_path, log).unwrap();
        let (status, _, body) = request(server.port, "GET", "/indexupdate/status");
        assert_eq!(status, 200);
        let state: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let expected = (5..15)
            .map(|n| format!("строка {n}: {}", "x".repeat(400)))
            .collect::<Vec<_>>();
        assert_eq!(state["log"], serde_json::json!(expected));
    }

    let new_book = String::from_utf8(fb2.to_vec())
        .unwrap()
        .replace("Example Book", "UniqueNewTitle");
    let archive = std::fs::File::create(active_books.join("new.zip")).unwrap();
    let mut zip = zip::ZipWriter::new(archive);
    zip.start_file("new.fb2", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(new_book.as_bytes()).unwrap();
    zip.finish().unwrap();

    assert_eq!(request(server.port, "GET", "/indexupdate/start").0, 404);
    assert_eq!(request(server.port, "POST", "/indexupdate/status").0, 404);
    let (status, _, body) = request(server.port, "POST", "/indexupdate/start");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let mut final_state = None;
    for _ in 0..600 {
        let (status, _, body) = request(server.port, "GET", "/indexupdate/status");
        assert_eq!(status, 200);
        let state: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if state["running"] == false {
            final_state = Some(state);
            break;
        }
        assert!(state["pid"].is_u64());
        std::thread::sleep(Duration::from_millis(100));
    }
    let state = final_state.expect("index update did not finish");
    let (status, _, body) = request(server.port, "GET", "/indexupdate/events");
    assert_eq!(status, 200);
    let events: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert!(events.iter().any(|event| event["code"] == "started"));
    assert!(events.iter().any(|event| event["code"] == "settings"));
    assert!(events.iter().any(|event| event["code"] == "archive_read"));
    assert!(events.iter().any(|event| event["code"] == "finished"));
    assert!(events.iter().any(|event| event["code"] == "summary"));
    assert!(events.iter().any(|event| event["code"] == "sizes"));
    assert!(events.iter().any(|event| event["code"] == "duration"));
    assert!(state["pid"].is_null());
    assert_eq!(
        state["exit_code"],
        0,
        "{}",
        std::fs::read_to_string(index.join("index.log")).unwrap()
    );
    let log = std::fs::read_to_string(&log_path).unwrap();
    let expected = log.lines().rev().take(10).collect::<Vec<_>>();
    assert_eq!(
        state["log"],
        serde_json::json!(expected.into_iter().rev().collect::<Vec<_>>())
    );
    let output = Command::new(binary)
        .args([
            "--books-dir",
            active_books.to_str().unwrap(),
            "--index-dir",
            index.to_str().unwrap(),
            "query",
            "UniqueNewTitle",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("UniqueNewTitle"));
    assert_eq!(request(server.port, "POST", "/about").0, 404);
    assert_eq!(request(server.port, "GET", "/%61bout").0, 404);
    assert_eq!(request(server.port, "GET", "//about").0, 404);
    assert_eq!(request(server.port, "GET", "/not-found").0, 404);
}
