use quick_xml::{
    Writer,
    events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event},
};
use std::io;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub struct Link {
    pub href: String,
    pub rel: &'static str,
    pub mime_type: Option<&'static str>,
    pub title: Option<&'static str>,
}

impl Link {
    pub fn new(
        href: impl Into<String>,
        rel: &'static str,
        mime_type: Option<&'static str>,
    ) -> Self {
        Self {
            href: href.into(),
            rel,
            mime_type,
            title: None,
        }
    }
}

pub struct Category {
    pub term: String,
    pub label: Option<String>,
}

pub struct Entry {
    pub id: String,
    pub title: String,
    pub updated: OffsetDateTime,
    pub links: Vec<Link>,
    pub content: Option<String>,
    pub summary: Option<String>,
    pub authors: Vec<String>,
    pub contributors: Vec<String>,
    pub categories: Vec<Category>,
    pub language: Option<String>,
    pub issued: Option<String>,
}

impl Entry {
    pub fn new(id: impl Into<String>, title: impl Into<String>, links: Vec<Link>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            updated: OffsetDateTime::now_utc(),
            links,
            content: None,
            summary: None,
            authors: Vec::new(),
            contributors: Vec::new(),
            categories: Vec::new(),
            language: None,
            issued: None,
        }
    }
}

fn text(writer: &mut Writer<Vec<u8>>, name: &str, value: &str) -> io::Result<()> {
    writer
        .create_element(name)
        .write_text_content(BytesText::new(value))?;
    Ok(())
}

fn person(writer: &mut Writer<Vec<u8>>, element: &str, name: &str) -> io::Result<()> {
    writer.write_event(Event::Start(BytesStart::new(element)))?;
    text(writer, "name", name)?;
    writer.write_event(Event::End(BytesEnd::new(element)))
}

fn link(writer: &mut Writer<Vec<u8>>, link: &Link) -> io::Result<()> {
    let mut element = BytesStart::new("link");
    element.push_attribute(("href", link.href.as_str()));
    element.push_attribute(("rel", link.rel));
    if let Some(mime_type) = link.mime_type {
        element.push_attribute(("type", mime_type));
    }
    if let Some(title) = link.title {
        element.push_attribute(("title", title));
    }
    writer.write_event(Event::Empty(element))
}

pub fn feed(
    title: &str,
    id: &str,
    links: &[Link],
    entries: &[Entry],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut writer = Writer::new(Vec::new());
    writer.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    let mut root = BytesStart::new("feed");
    root.push_attribute(("xmlns", "http://www.w3.org/2005/Atom"));
    root.push_attribute(("xmlns:dc", "http://purl.org/dc/terms/"));
    writer.write_event(Event::Start(root))?;
    text(&mut writer, "title", title)?;
    text(&mut writer, "subtitle", "Porcula library OPDS catalog")?;
    text(&mut writer, "id", id)?;
    text(&mut writer, "icon", "favicon.ico")?;
    text(
        &mut writer,
        "updated",
        &OffsetDateTime::now_utc().format(&Rfc3339)?,
    )?;
    person(&mut writer, "author", "Porcula")?;
    for item in links {
        link(&mut writer, item)?;
    }
    for entry in entries {
        writer.write_event(Event::Start(BytesStart::new("entry")))?;
        text(&mut writer, "id", &entry.id)?;
        text(&mut writer, "title", &entry.title)?;
        text(&mut writer, "updated", &entry.updated.format(&Rfc3339)?)?;
        for item in &entry.links {
            link(&mut writer, item)?;
        }
        if let Some(content) = &entry.content {
            text(&mut writer, "content", content)?;
        }
        if let Some(summary) = &entry.summary {
            text(&mut writer, "summary", summary)?;
        }
        for author in &entry.authors {
            person(&mut writer, "author", author)?;
        }
        for contributor in &entry.contributors {
            person(&mut writer, "contributor", contributor)?;
        }
        for category in &entry.categories {
            let mut element = BytesStart::new("category");
            element.push_attribute(("term", category.term.as_str()));
            if let Some(label) = &category.label {
                element.push_attribute(("label", label.as_str()));
            }
            writer.write_event(Event::Empty(element))?;
        }
        if let Some(language) = &entry.language {
            text(&mut writer, "dc:language", language)?;
        }
        if let Some(issued) = &entry.issued {
            text(&mut writer, "dc:issued", issued)?;
        }
        writer.write_event(Event::End(BytesEnd::new("entry")))?;
    }
    writer.write_event(Event::End(BytesEnd::new("feed")))?;
    Ok(writer.into_inner())
}
