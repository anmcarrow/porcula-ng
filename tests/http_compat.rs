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

#[test]
fn http_catalog_remains_compatible() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("porcula-http-{}-{unique}", std::process::id()));
    let books = dir.join("books");
    let index = dir.join("index");
    std::fs::create_dir_all(&books).unwrap();
    let fb2 = br#"<?xml version="1.0" encoding="UTF-8"?><FictionBook><description><title-info><genre>sf</genre><author><first-name>Jane</first-name><last-name>Doe</last-name></author><book-title>Example Book</book-title><lang>en</lang></title-info></description><body><section><p>Example text</p></section></body></FictionBook>"#;
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let fb2_cover = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?><FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><genre>sf</genre><author><first-name>Jane</first-name><last-name>Doe</last-name></author><book-title>Example Book</book-title><lang>en</lang><coverpage><image l:href="#cover"></image></coverpage></title-info></description><body><section><p>Example text</p></section></body><binary id="cover" content-type="image/png">{}</binary></FictionBook>"##,
        STANDARD.encode(image.into_inner())
    );
    let archive = std::fs::File::create(books.join("books.zip")).unwrap();
    let mut zip = zip::ZipWriter::new(archive);
    zip.start_file(
        "folder/sub folder/book #1.fb2",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(fb2_cover.as_bytes()).unwrap();
    zip.start_file("book #1.fb2", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(fb2).unwrap();
    zip.finish().unwrap();

    let binary = env!("CARGO_BIN_EXE_porcula");
    let result = Command::new(binary)
        .args([
            "--books-dir",
            books.to_str().unwrap(),
            "--index-dir",
            index.to_str().unwrap(),
            "index",
            "--lang=en",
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
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let child = Command::new(binary)
        .args([
            "--books-dir",
            books.to_str().unwrap(),
            "--index-dir",
            index.to_str().unwrap(),
            "server",
            "--listen",
            &format!("127.0.0.1:{port}"),
        ])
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

    let (status, headers, body) = request(server.port, "GET", "/porcula/home.html");
    assert_eq!(status, 200);
    assert!(!body.is_empty());
    let etag = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("etag").then(|| value.trim())
        })
        .unwrap();
    let (status, _, body) = request_with_headers(
        server.port,
        "GET",
        "/porcula/home.html",
        &format!("If-None-Match: {etag}\r\n"),
    );
    assert_eq!(status, 304);
    assert!(body.is_empty());
    let (status, _, body) = request(server.port, "GET", "/porcula/about");
    assert_eq!(status, 200);
    assert!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["version"].is_string());
    assert_eq!(request(server.port, "GET", "/about").0, 200);
    let (status, headers, body) = request(
        server.port,
        "GET",
        "/porcula/search?query=Example&page_size=5",
    );
    assert_eq!(status, 200);
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("cache-control: no-cache")
    );
    let search: serde_json::Value = serde_json::from_slice(&body).unwrap();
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
    assert_eq!(
        request(server.port, "GET", "/porcula/facet?path=%2Fauthor").0,
        200
    );
    let (status, headers, _) = request(server.port, "GET", "/porcula/opensearch");
    assert_eq!(status, 200);
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("application/opensearchdescription+xml")
    );
    let (status, headers, body) = request(server.port, "GET", "/porcula/opds");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("kind=navigation"));
    let body = String::from_utf8(body).unwrap();
    let navigation = roxmltree::Document::parse(&body).unwrap();
    assert!(
        navigation
            .root_element()
            .has_tag_name(("http://www.w3.org/2005/Atom", "feed"))
    );
    assert_eq!(
        navigation
            .descendants()
            .filter(|node| node.has_tag_name(("http://www.w3.org/2005/Atom", "entry")))
            .count(),
        2
    );
    let (status, headers, body) =
        request(server.port, "GET", "/porcula/opds/search/title/Example/0");
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("kind=acquisition"));
    let body = String::from_utf8(body).unwrap();
    let catalog = roxmltree::Document::parse(&body).unwrap();
    for (download, expected, has_cover) in [
        (
            "/porcula/book/books%2Ezip/book%20%231%2Efb2",
            fb2.as_slice(),
            false,
        ),
        (
            "/porcula/book/books%2Ezip/folder%2Fsub%20folder%2Fbook%20%231%2Efb2",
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
                request(
                    server.port,
                    "GET",
                    "/porcula/cover/books%2Ezip/book%20%231%2Efb2"
                )
                .0,
                404
            );
            let (status, _, body) = request(server.port, "GET", &format!("{download}/cover"));
            assert_eq!(status, 200);
            assert_eq!(body, expected);
        }
    }
    assert_eq!(
        request(server.port, "GET", "/porcula/cover/missing.zip/missing.fb2").0,
        404
    );
    assert_eq!(
        request(server.port, "GET", "/porcula/cover/books%2Ezip/folder").0,
        404
    );
    let (status, _, body) = request(
        server.port,
        "GET",
        "/porcula/book/books%2Ezip/folder%2Fsub%20folder%2Fbook%20%231%2Efb2",
    );
    assert_eq!(status, 200);
    assert_eq!(body, fb2_cover.as_bytes());
    let (status, _, body) = request(
        server.port,
        "GET",
        "/porcula/book/books%2Ezip/folder%2Fsub%20folder%2Fbook%20%231%2Efb2/render",
    );
    assert_eq!(status, 200);
    assert!(String::from_utf8(body).unwrap().contains("Example text"));
    let (status, _, body) = request(server.port, "GET", "/porcula/index/state");
    assert_eq!(status, 200);
    assert!(serde_json::from_slice::<serde_json::Value>(&body).is_ok());
    assert_eq!(request(server.port, "GET", "/porcula/index/start").0, 404);
    assert_eq!(request(server.port, "POST", "/porcula/about").0, 404);
    assert_eq!(request(server.port, "GET", "/porcula/%61bout").0, 404);
    assert_eq!(request(server.port, "GET", "/porcula//about").0, 404);
    assert_eq!(request(server.port, "GET", "/porcula/not-found").0, 404);
}
