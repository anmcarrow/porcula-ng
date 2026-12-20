use crate::types::{Book, BookFormat, ParserError, ParserResult, Person, RenderResult};
use base64::{Engine, engine::general_purpose::STANDARD};
use percent_encoding::percent_decode_str;
use roxmltree::{Document, Node, ParsingOptions};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use zip::ZipArchive;

pub struct EpubBookFormat;

const MAX_ENTRIES: usize = 10_000;
const MAX_RESOURCE: u64 = 32 * 1024 * 1024;
const MAX_TOTAL: u64 = 128 * 1024 * 1024;
const MAX_NODES: u32 = 1_000_000;
const DC: &str = "http://purl.org/dc/elements/1.1/";

type EpubZip<'a> = ZipArchive<Cursor<&'a [u8]>>;

fn error(message: impl ToString) -> ParserError {
    ParserError::Decoding(message.to_string())
}

fn xml(source: &str) -> Result<Document<'_>, ParserError> {
    if source.contains("<!ENTITY") {
        return Err(error("EPUB XML entity declarations are not supported"));
    }
    Document::parse_with_options(
        source,
        ParsingOptions {
            allow_dtd: true,
            nodes_limit: MAX_NODES,
        },
    )
    .map_err(error)
}

fn normalize_entities(source: &str) -> Cow<'_, str> {
    let mut result: Option<String> = None;
    let mut scan = 0;
    let mut copied = 0;
    while let Some(relative) = source[scan..].find('&') {
        let start = scan + relative;
        let rest = &source[start..];
        let Some(end) = rest.as_bytes().iter().take(65).position(|b| *b == b';') else {
            scan = start + 1;
            continue;
        };
        let entity = &rest[..=end];
        if !matches!(entity, "&amp;" | "&lt;" | "&gt;" | "&quot;" | "&apos;")
            && !entity.starts_with("&#")
        {
            let decoded = html_escape::decode_html_entities(entity);
            if decoded != entity {
                let output = result.get_or_insert_with(|| String::with_capacity(source.len()));
                output.push_str(&source[copied..start]);
                for ch in decoded.chars() {
                    use std::fmt::Write;
                    let _ = write!(output, "&#x{:X};", ch as u32);
                }
                copied = start + end + 1;
            }
        }
        scan = start + end + 1;
    }
    match result {
        Some(mut output) => {
            output.push_str(&source[copied..]);
            Cow::Owned(output)
        }
        None => Cow::Borrowed(source),
    }
}

fn read_resource(
    zip: &mut EpubZip<'_>,
    name: &str,
    remaining: &mut u64,
) -> Result<Vec<u8>, ParserError> {
    let mut entry = zip.by_name(name).map_err(error)?;
    let size = entry.size();
    if size > MAX_RESOURCE || size > *remaining {
        return Err(error("EPUB resource size limit exceeded"));
    }
    let mut data = Vec::new();
    entry
        .by_ref()
        .take(size + 1)
        .read_to_end(&mut data)
        .map_err(error)?;
    if data.len() as u64 != size {
        return Err(error("invalid EPUB resource size"));
    }
    *remaining -= size;
    Ok(data)
}

fn text_resource(
    zip: &mut EpubZip<'_>,
    name: &str,
    remaining: &mut u64,
) -> Result<String, ParserError> {
    String::from_utf8(read_resource(zip, name, remaining)?).map_err(error)
}

fn resolve_path(base: &str, href: &str) -> Result<String, ParserError> {
    let href = href.split(['#', '?']).next().unwrap_or_default();
    let decoded = percent_decode_str(href).decode_utf8().map_err(error)?;
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.contains('\\')
        || decoded.contains(':')
        || decoded.contains('\0')
    {
        return Err(error("invalid EPUB resource path"));
    }
    let mut parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    if !parts.is_empty() {
        parts.pop();
    }
    for part in decoded.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                if parts.pop().is_none() {
                    return Err(error("EPUB resource escapes archive root"));
                }
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(error("empty EPUB resource path"));
    }
    Ok(parts.join("/"))
}

fn node_text(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter_map(|n| n.text().filter(|_| n.is_text()))
        .collect::<Vec<_>>()
        .join("")
        .trim()
        .to_string()
}

fn author(name: String) -> Person {
    let (last_name, first_name) = match name.split_once(',') {
        Some((last, first)) => (last.trim().to_string(), Some(first.trim().to_string())),
        None => match name.rsplit_once(' ') {
            Some((first, last)) => (last.to_string(), Some(first.to_string())),
            None => (name, None),
        },
    };
    Person {
        last_name: Some(last_name),
        first_name: first_name.filter(|s| !s.is_empty()),
        ..Person::default()
    }
}

struct Package {
    book: Book,
    chapters: Vec<String>,
}

fn package(
    zip: &mut EpubZip<'_>,
    remaining: &mut u64,
    with_annotation: bool,
    with_cover: bool,
) -> Result<Package, ParserError> {
    if zip.len() > MAX_ENTRIES {
        return Err(error("too many EPUB resources"));
    }
    if zip.by_name("META-INF/encryption.xml").is_ok() {
        return Err(error("encrypted EPUB is not supported"));
    }
    let container_source = text_resource(zip, "META-INF/container.xml", remaining)?;
    let container = normalize_entities(&container_source);
    let container = xml(&container)?;
    let rootfile = container
        .descendants()
        .find(|n| n.has_tag_name("rootfile") || n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .ok_or_else(|| error("EPUB package path missing"))?;
    let package_path = resolve_path("", rootfile)?;
    let raw_source = text_resource(zip, &package_path, remaining)?;
    let source = normalize_entities(&raw_source);
    let doc = xml(&source)?;
    let metadata = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "metadata")
        .ok_or_else(|| error("EPUB metadata missing"))?;
    let values = |name| -> Vec<String> {
        metadata
            .children()
            .filter(|n| {
                n.is_element()
                    && n.tag_name().namespace() == Some(DC)
                    && n.tag_name().name() == name
            })
            .map(node_text)
            .filter(|s| !s.is_empty())
            .collect()
    };
    let title = values("title");
    if title.is_empty() {
        return Err(ParserError::EmptyTitle);
    }
    let mut manifest = HashMap::new();
    let mut epub3_cover = None;
    for item in doc.descendants().filter(|n| {
        n.is_element()
            && n.tag_name().name() == "item"
            && n.parent()
                .is_some_and(|p| p.tag_name().name() == "manifest")
    }) {
        if let (Some(id), Some(href), Some(media_type)) = (
            item.attribute("id"),
            item.attribute("href"),
            item.attribute("media-type"),
        ) {
            let path = resolve_path(&package_path, href)?;
            if item
                .attribute("properties")
                .is_some_and(|s| s.split_whitespace().any(|p| p == "cover-image"))
            {
                epub3_cover = Some(id.to_string());
            }
            if manifest
                .insert(id.to_string(), (path, media_type.to_string()))
                .is_some()
            {
                return Err(error("duplicate EPUB manifest id"));
            }
        }
    }
    let cover_id = epub3_cover.or_else(|| {
        metadata
            .children()
            .find(|n| {
                n.is_element()
                    && n.tag_name().name() == "meta"
                    && n.attribute("name") == Some("cover")
            })
            .and_then(|n| n.attribute("content"))
            .map(str::to_string)
    });
    let cover_image = if with_cover {
        cover_id
            .as_ref()
            .and_then(|id| manifest.get(id))
            .and_then(|(path, _)| read_resource(zip, path, remaining).ok())
    } else {
        None
    };
    let mut chapters = Vec::new();
    for item in doc.descendants().filter(|n| {
        n.is_element()
            && n.tag_name().name() == "itemref"
            && n.parent().is_some_and(|p| p.tag_name().name() == "spine")
    }) {
        if item.attribute("linear") == Some("no") {
            continue;
        }
        let id = item
            .attribute("idref")
            .ok_or_else(|| error("EPUB spine id missing"))?;
        let (path, media_type) = manifest
            .get(id)
            .ok_or_else(|| error("EPUB spine item missing"))?;
        if media_type != "application/xhtml+xml" {
            return Err(error(format!(
                "unsupported EPUB spine media type: {media_type}"
            )));
        }
        chapters.push(path.clone());
    }
    if chapters.is_empty() {
        return Err(error("EPUB spine is empty"));
    }
    let description = values("description");
    Ok(Package {
        book: Book {
            id: values("identifier").into_iter().next(),
            encoding: "UTF-8".into(),
            length: 0,
            title,
            lang: values("language"),
            date: values("date"),
            genre: Vec::new(),
            keyword: values("subject"),
            author: values("creator").into_iter().map(author).collect(),
            src_author: Vec::new(),
            translator: Vec::new(),
            cover_image,
            sequence: Vec::new(),
            seqnum: Vec::new(),
            annotation: if with_annotation && !description.is_empty() {
                Some(description.join(" "))
            } else {
                None
            },
            body: None,
            warning: Vec::new(),
        },
        chapters,
    })
}

fn escaped(text: &str) -> String {
    quick_xml::escape::escape(text).into_owned()
}

enum ChapterOutput {
    Html(String),
    Text(String),
}

impl ChapterOutput {
    fn html(&mut self, text: &str) {
        if let Self::Html(output) = self {
            output.push_str(text);
        }
    }

    fn separator(&mut self) {
        if let Self::Text(output) = self {
            output.push(' ');
        }
    }
}

fn render_node(
    node: Node<'_, '_>,
    zip: &mut EpubZip<'_>,
    chapter: &str,
    remaining: &mut u64,
    output: &mut ChapterOutput,
    depth: usize,
    include_images: bool,
) -> Result<(), ParserError> {
    if depth > 128 {
        return Err(error("EPUB content nesting limit exceeded"));
    }
    if node.is_text() {
        let text = node.text().unwrap_or_default();
        match output {
            ChapterOutput::Html(html) => html.push_str(&escaped(text)),
            ChapterOutput::Text(plain) => plain.push_str(text),
        }
        return Ok(());
    }
    if !node.is_element() {
        return Ok(());
    }
    let tag = node.tag_name().name();
    if matches!(
        tag,
        "script" | "style" | "iframe" | "object" | "svg" | "math" | "head"
    ) {
        return Ok(());
    }
    if tag == "img" {
        if include_images
            && let Some(src) = node.attribute("src")
            && let Ok(path) = resolve_path(chapter, src)
            && let Ok(data) = read_resource(zip, &path, remaining)
        {
            let mime = match image::guess_format(&data) {
                Ok(image::ImageFormat::Png) => Some("image/png"),
                Ok(image::ImageFormat::Jpeg) => Some("image/jpeg"),
                Ok(image::ImageFormat::Gif) => Some("image/gif"),
                Ok(image::ImageFormat::WebP) => Some("image/webp"),
                _ => None,
            };
            if let Some(mime) = mime {
                output.html(&format!(
                    "<img src=\"data:{mime};base64,{}\" alt=\"\">",
                    STANDARD.encode(data)
                ));
            }
        }
        return Ok(());
    }
    let tag = match tag {
        "p" | "div" | "section" | "blockquote" | "strong" | "em" | "b" | "i" | "sup" | "sub"
        | "ul" | "ol" | "li" | "table" | "tr" | "th" | "td" | "h1" | "h2" | "h3" | "h4" | "h5"
        | "h6" | "pre" | "code" => Some(tag),
        "br" => {
            output.html("<br>");
            output.separator();
            return Ok(());
        }
        "hr" => {
            output.html("<hr>");
            output.separator();
            return Ok(());
        }
        _ => None,
    };
    if let Some(tag) = tag
        && let ChapterOutput::Html(html) = output
    {
        if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            html.push_str(&format!("<{tag} class=\"title\">"));
        } else {
            html.push_str(&format!("<{tag}>"));
        }
    }
    for child in node.children() {
        render_node(
            child,
            zip,
            chapter,
            remaining,
            output,
            depth + 1,
            include_images,
        )?;
    }
    if let Some(tag) = tag {
        if let ChapterOutput::Html(html) = output {
            html.push_str(&format!("</{tag}>"));
        }
        if matches!(
            tag,
            "p" | "div" | "section" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        ) {
            output.separator();
        }
    }
    Ok(())
}

fn open(raw: &[u8]) -> Result<EpubZip<'_>, ParserError> {
    ZipArchive::new(Cursor::new(raw)).map_err(error)
}

fn chapters(
    zip: &mut EpubZip<'_>,
    names: &[String],
    remaining: &mut u64,
    include_images: bool,
) -> Result<String, ParserError> {
    let mut output = if include_images {
        ChapterOutput::Html(String::new())
    } else {
        ChapterOutput::Text(String::new())
    };
    for name in names {
        let raw_source = text_resource(zip, name, remaining)?;
        let source = normalize_entities(&raw_source);
        let doc = xml(&source)?;
        let body = doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "body")
            .ok_or_else(|| error("EPUB chapter body missing"))?;
        render_node(body, zip, name, remaining, &mut output, 0, include_images)?;
    }
    Ok(match output {
        ChapterOutput::Html(output) | ChapterOutput::Text(output) => output,
    })
}

impl BookFormat for EpubBookFormat {
    fn file_extension(&self) -> &'static str {
        ".epub"
    }

    fn content_type(&self) -> &'static str {
        "application/epub+zip"
    }

    fn parse(
        &self,
        raw: &[u8],
        with_body: bool,
        with_annotation: bool,
        with_cover: bool,
    ) -> ParserResult {
        let mut zip = open(raw)?;
        let mut remaining = MAX_TOTAL;
        let mut package = package(&mut zip, &mut remaining, with_annotation, with_cover)?;
        if with_body {
            let plain = chapters(&mut zip, &package.chapters, &mut remaining, false)?;
            package.book.length = plain.len() as u64;
            package.book.body = Some(plain);
        }
        Ok(package.book)
    }

    fn render_to_html(&self, raw: &[u8]) -> RenderResult {
        let mut zip = open(raw).map_err(|e| e.to_string())?;
        let mut remaining = MAX_TOTAL;
        let package = package(&mut zip, &mut remaining, false, false).map_err(|e| e.to_string())?;
        let content = chapters(&mut zip, &package.chapters, &mut remaining, true)
            .map_err(|e| e.to_string())?;
        let title = escaped(&package.book.title[0]);
        Ok((
            title.clone(),
            format!("<div class=\"body\"><div class=\"title\"><p>{title}</p></div>{content}</div>"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn normalizes_only_non_xml_entities() {
        let unchanged = "plain &amp; text &#42; &unknown;";
        assert!(matches!(normalize_entities(unchanged), Cow::Borrowed(_)));
        assert_eq!(
            normalize_entities("A&nbsp;B &amp; C &copy;"),
            "A&#xA0;B &amp; C &#xA9;"
        );
    }

    #[test]
    fn parses_and_safely_renders_epub_in_spine_order() {
        let mut image = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1)
            .write_to(&mut image, image::ImageFormat::Png)
            .unwrap();
        let image = image.into_inner();
        let data = archive(&[
                ("META-INF/container.xml", br#"<container><rootfiles><rootfile full-path="OEBPS/book.opf"/></rootfiles></container>"#),
                ("OEBPS/book.opf", br#"<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>A &amp; B</dc:title><dc:creator>Mary Shelley</dc:creator><dc:language>en</dc:language><dc:subject>Fiction</dc:subject><dc:description>A story</dc:description><meta name="cover" content="cover"/></metadata><manifest><item id="cover" href="images/cover.png" media-type="image/png"/><item id="first" href="chapters/first.xhtml" media-type="application/xhtml+xml"/><item id="second" href="second.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="second"/><itemref idref="first"/></spine></package>"#),
                ("OEBPS/chapters/first.xhtml", br#"<html><body><h2>First</h2><p>one &amp; two&nbsp;three</p><img src="../images/cover.png"/><img src="https://invalid.example/a.png"/><script>alert(1)</script><p onclick="alert(2)">safe</p></body></html>"#),
                ("OEBPS/second.xhtml", br#"<!DOCTYPE html><html><body><p>second</p></body></html>"#),
                ("OEBPS/images/cover.png", &image),
            ]);
        let book = EpubBookFormat.parse(&data, true, true, true).unwrap();
        assert_eq!(book.title, ["A & B"]);
        assert_eq!(book.author[0].to_string(), "Shelley Mary");
        assert_eq!(book.lang, ["en"]);
        assert_eq!(book.keyword, ["Fiction"]);
        assert_eq!(book.annotation.as_deref(), Some("A story"));
        assert_eq!(book.cover_image.as_deref(), Some(image.as_slice()));
        let body = book.body.unwrap();
        assert_eq!(body, "second First one & two\u{a0}three safe ");
        assert!(body.find("second").unwrap() < body.find("one & two").unwrap());
        assert!(body.contains("two\u{a0}three"));
        assert!(!body.contains("alert"));

        let (title, html) = EpubBookFormat.render_to_html(&data).unwrap();
        assert_eq!(title, "A &amp; B");
        assert!(html.contains("data:image/png;base64,"));
        assert!(!html.contains("invalid.example"));
        assert!(!html.contains("alert"));
        assert!(!html.contains("onclick"));
    }

    #[test]
    fn rejects_invalid_paths_encryption_and_excess_resources() {
        assert!(resolve_path("OEBPS/book.opf", "../../outside").is_err());
        assert!(resolve_path("OEBPS/book.opf", "%2fetc/passwd").is_err());
        assert!(resolve_path("OEBPS/book.opf", "https://example.com/a").is_err());
        assert_eq!(
            resolve_path("OEBPS/a/book.opf", "../c%20d.xhtml").unwrap(),
            "OEBPS/c d.xhtml"
        );
        assert!(
            EpubBookFormat
                .parse(b"not a zip", true, true, true)
                .is_err()
        );
        let encrypted = archive(&[("META-INF/encryption.xml", b"<encryption/>")]);
        assert!(EpubBookFormat.parse(&encrypted, true, true, true).is_err());
        assert!(xml("<!DOCTYPE x [<!ENTITY x 'unsafe'>]><x/>").is_err());
        let resource = archive(&[("small", b"12345")]);
        let mut zip = open(&resource).unwrap();
        assert!(read_resource(&mut zip, "small", &mut 4).is_err());
    }
}
