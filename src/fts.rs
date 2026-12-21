use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD as base64engine};
#[allow(unused_imports)]
use log::{debug, error};
use rand::Rng;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tantivy::collector::{Collector, Count, FacetCollector, SegmentCollector, TopDocs};
use tantivy::fastfield::FacetReader;
use tantivy::query::{
    AllQuery, BooleanQuery, EmptyQuery, FuzzyTermQuery, Occur, PhraseQuery, Query, QueryParser,
    QueryParserError, RegexPhraseQuery, RegexQuery, TermQuery,
};
use tantivy::schema::{
    Document, FAST, Facet, Field, FieldType, INDEXED, IndexRecordOption, STORED, STRING, Schema,
    SchemaBuilder, TantivyDocument, Term, TextFieldIndexing, TextOptions, Value,
};
use tantivy::tokenizer;
use tantivy::{DocAddress, DocId, Order, Score, Searcher, SegmentReader};
use tantivy::{Index, IndexReader, IndexWriter, ReloadPolicy, TantivyError};

use crate::letter_replacer::LetterReplacer;
use crate::memory_budget::{ByteBudget, Reservation};
use crate::mtime_checker::MtimeChecker;
use crate::query_tokenizer::{Token, TokenKind, TokenOccur, Tokenizer};
use crate::sort::LocalString;

const MAX_MATCHES_BEFORE_ORDERING: usize = 10000;
const MAX_FORMAT_CACHE_ENTRIES: usize = 16_384;
const SIMPLE_TOKENIZER_NAME: &str = "p_simple";
const STEMMED_TOKENIZER_NAME: &str = "p_stemmed";
pub const WHOLE_MARKER: &str = "WHOLE";

type Result<T> = tantivy::Result<T>;

#[allow(dead_code)]
struct Fields {
    facet: Field,       //0 contains: path to file + genre classification + authors catalog
    id: Field,          //1
    encoding: Field,    //2
    length: Field,      //3
    lang: Field,        //4
    keyword: Field,     //5
    date: Field,        //6
    title: Field,       //7
    author: Field,      //8
    src_author: Field,  //9
    translator: Field,  //10
    sequence: Field,    //11
    seqnum: Field,      //12
    annotation: Field,  //13 simple tokenizer
    body: Field,        //14 simple tokenizer
    xbody: Field,       //15 stemmed tokenizer
    cover_image: Field, //16 jpeg in base64
    xtitle: Field,      //17 stemmed tokenizer
    xannotation: Field, //18 stemmed tokenizer
    sort_title: Field,  //19
    sort_author: Field, //20
    sort_translator: Field, //21
    sort_sequence: Field, //22
}

#[derive(Debug)]
pub struct BookMeta {
    pub zipfile: String,
    pub filename: String,
    pub has_cover: bool,
    pub length: u64,
    pub title: String,
    pub lang: String,
    pub date: Option<String>,
    pub genre: Vec<String>,
    pub keyword: Vec<String>,
    pub author: Vec<String>,
    pub translator: Vec<String>,
    pub sequence: Option<String>,
    pub seqnum: Option<i64>,
    pub annotation: Option<String>,
}

#[derive(Default, Clone, Copy, Eq, PartialEq, Debug, strum::Display, strum::EnumString)]
#[strum(serialize_all = "lowercase")]
pub enum OrderBy {
    #[default]
    Default, //by score
    Random,
    Title,
    Author,
    Translator,
    Sequence,
}

pub enum IndexListDetails {
    Full,
    Compact,
}

#[derive(serde::Serialize)]
pub enum IndexedFiles {
    Whole,
    List(HashSet<String>),
}

pub type IndexedBooks = HashMap<String, IndexedFiles>; //zipfile->{filenames}

#[allow(dead_code)]
pub struct BookWriter {
    schema: Schema,
    index: Index,
    writer: IndexWriter<BudgetedDocument>,
    fields: Fields,
    use_stemmer: bool,
    pipeline_budget: Arc<ByteBudget>,
    canceled: Arc<AtomicBool>,
}

struct BudgetedDocument {
    document: TantivyDocument,
    _reservation: Reservation,
}

impl Document for BudgetedDocument {
    type Value<'a> = <TantivyDocument as Document>::Value<'a>;
    type FieldsValuesIter<'a> = <TantivyDocument as Document>::FieldsValuesIter<'a>;

    fn iter_fields_and_values(&self) -> Self::FieldsValuesIter<'_> {
        self.document.iter_fields_and_values()
    }

    fn into_tantivy_document(self) -> TantivyDocument {
        self.document
    }
}

#[test]
fn document_holds_pipeline_budget_until_dropped() {
    use std::time::Duration;

    let budget = Arc::new(ByteBudget::new(1));
    let canceled = Arc::new(AtomicBool::new(false));
    let doc = BudgetedDocument {
        document: TantivyDocument::default(),
        _reservation: budget.reserve(1, &canceled).unwrap(),
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker_budget = Arc::clone(&budget);
    let worker_canceled = Arc::clone(&canceled);
    let worker = std::thread::spawn(move || {
        let reservation = worker_budget.reserve(1, &worker_canceled);
        sender.send(reservation.is_some()).unwrap();
    });
    assert!(receiver.recv_timeout(Duration::from_millis(150)).is_err());
    assert_eq!(doc.iter_fields_and_values().count(), 0);
    drop(doc);
    assert!(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
    worker.join().unwrap();
}

pub struct BookReader {
    reader: IndexReader,
    schema: Schema,
    fields: Fields,
    def_fields_no_stem: Vec<Field>,
    def_fields_stem: Vec<Field>,
    stem_fields: HashMap<&'static str, Field>, //non-stemmed-field name -> stemmed-field
    commit_checker: Mutex<MtimeChecker>,       //for index reload
}

#[derive(Debug, Clone, Default)]
pub struct QueryParams<'a> {
    pub query: &'a str,
    pub stemming: bool,
    pub disjunction: bool,
    pub orderby: OrderBy,
    pub limit: usize,
    pub offset: usize,
    pub std_parser: bool,
}

#[derive(Clone, Copy)]
pub struct FormatFilter {
    fb2: bool,
    epub: bool,
}

impl FormatFilter {
    pub fn parse(value: &str) -> std::result::Result<Option<Self>, &'static str> {
        if value.is_empty() {
            return Ok(None);
        }
        let mut filter = Self {
            fb2: false,
            epub: false,
        };
        for format in value.split(',') {
            match format {
                "fb2" => filter.fb2 = true,
                "epub" => filter.epub = true,
                _ => return Err("Invalid format filter"),
            }
        }
        Ok(Some(filter))
    }

    fn matches(self, facet: &Facet) -> bool {
        let parts = facet.to_path();
        if parts.len() < 3 || parts[0] != "file" {
            return false;
        }
        let filename = parts.last().unwrap_or(&"");
        let Some((_, extension)) = filename.rsplit_once('.') else {
            return false;
        };
        (self.fb2 && extension.eq_ignore_ascii_case("fb2"))
            || (self.epub && extension.eq_ignore_ascii_case("epub"))
    }
}

struct FormatCollector<C> {
    inner: C,
    formats: FormatFilter,
}

struct FormatSegmentCollector<C> {
    inner: C,
    formats: FormatFilter,
    facets: FacetReader,
    cache: HashMap<u64, bool>,
    error: Option<TantivyError>,
}

impl<C: Collector> Collector for FormatCollector<C> {
    type Fruit = C::Fruit;
    type Child = FormatSegmentCollector<C::Child>;

    fn check_schema(&self, schema: &Schema) -> Result<()> {
        self.inner.check_schema(schema)
    }

    fn for_segment(&self, id: u32, reader: &SegmentReader) -> Result<Self::Child> {
        Ok(FormatSegmentCollector {
            inner: self.inner.for_segment(id, reader)?,
            formats: self.formats,
            facets: reader.facet_reader("facet")?,
            cache: HashMap::new(),
            error: None,
        })
    }

    fn requires_scoring(&self) -> bool {
        self.inner.requires_scoring()
    }

    fn merge_fruits(
        &self,
        fruits: Vec<Result<<C::Child as SegmentCollector>::Fruit>>,
    ) -> Result<Self::Fruit> {
        self.inner
            .merge_fruits(fruits.into_iter().collect::<Result<Vec<_>>>()?)
    }
}

impl<C: SegmentCollector> SegmentCollector for FormatSegmentCollector<C> {
    type Fruit = Result<C::Fruit>;

    fn collect(&mut self, doc: DocId, score: Score) {
        let mut matched = false;
        for ordinal in self.facets.facet_ords(doc) {
            let matches = match self.cache.get(&ordinal) {
                Some(matches) => *matches,
                None => {
                    let mut facet = Facet::default();
                    match self.facets.facet_from_ord(ordinal, &mut facet) {
                        Ok(()) => {
                            let matches = self.formats.matches(&facet);
                            if self.cache.len() < MAX_FORMAT_CACHE_ENTRIES {
                                self.cache.insert(ordinal, matches);
                            }
                            matches
                        }
                        Err(error) => {
                            self.error = Some(error);
                            return;
                        }
                    }
                }
            };
            if matches {
                matched = true;
                break;
            }
        }
        if matched {
            self.inner.collect(doc, score);
        }
    }

    fn harvest(self) -> Self::Fruit {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.inner.harvest()),
        }
    }
}

fn collect_with_formats<C: Collector>(
    searcher: &Searcher,
    query: &dyn Query,
    collector: C,
    formats: Option<FormatFilter>,
) -> Result<C::Fruit> {
    match formats {
        Some(formats) => searcher.search(
            query,
            &FormatCollector {
                inner: collector,
                formats,
            },
        ),
        None => searcher.search(query, &collector),
    }
}

fn collect_with_optional_count<C: Collector>(
    searcher: &Searcher,
    query: &dyn Query,
    collector: C,
    formats: Option<FormatFilter>,
    include_count: bool,
) -> Result<(C::Fruit, usize)> {
    if include_count {
        collect_with_formats(searcher, query, (collector, Count), formats)
    } else {
        collect_with_formats(searcher, query, collector, formats).map(|fruit| (fruit, 0))
    }
}

impl Fields {
    fn build(schema_builder: &mut SchemaBuilder) -> Self {
        let simple_indexing_opts = TextFieldIndexing::default()
            .set_tokenizer(SIMPLE_TOKENIZER_NAME)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions);
        let stemmed_indexing_opts = TextFieldIndexing::default()
            .set_tokenizer(STEMMED_TOKENIZER_NAME)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions);
        let stored_text_opts = TextOptions::default()
            .set_indexing_options(simple_indexing_opts.clone())
            .set_stored();
        let nonstored_simple_text_opts =
            TextOptions::default().set_indexing_options(simple_indexing_opts);
        let nonstored_stemmed_text_opts =
            TextOptions::default().set_indexing_options(stemmed_indexing_opts);
        Fields {
            facet: schema_builder.add_facet_field("facet", INDEXED | STORED),
            id: schema_builder.add_text_field("id", STORED | STRING),
            encoding: schema_builder.add_text_field("encoding", STORED),
            length: schema_builder.add_u64_field("length", STORED),
            lang: schema_builder.add_text_field("lang", STORED | STRING),
            keyword: schema_builder.add_text_field("keyword", STORED | STRING),
            date: schema_builder.add_text_field("date", STORED | STRING),
            title: schema_builder.add_text_field("title", stored_text_opts.clone()),
            author: schema_builder.add_text_field("author", stored_text_opts.clone()),
            src_author: schema_builder.add_text_field("src_author", stored_text_opts.clone()),
            translator: schema_builder.add_text_field("translator", stored_text_opts.clone()),
            sequence: schema_builder.add_text_field("sequence", stored_text_opts.clone()),
            seqnum: schema_builder.add_i64_field("seqnum", STORED),
            annotation: schema_builder.add_text_field("annotation", stored_text_opts),
            body: schema_builder.add_text_field("body", nonstored_simple_text_opts),
            xbody: schema_builder.add_text_field("xbody", nonstored_stemmed_text_opts.clone()),
            cover_image: schema_builder.add_text_field("cover_image", STORED),
            xtitle: schema_builder.add_text_field("xtitle", nonstored_stemmed_text_opts.clone()),
            xannotation: schema_builder.add_text_field("xannotation", nonstored_stemmed_text_opts),
            sort_title: schema_builder.add_u64_field("sort_title", FAST),
            sort_author: schema_builder.add_u64_field("sort_author", FAST),
            sort_translator: schema_builder.add_u64_field("sort_translator", FAST),
            sort_sequence: schema_builder.add_u64_field("sort_sequence", FAST),
        }
    }

    fn load(schema: &Schema) -> Result<Self> {
        let load_field = |name: &str| {
            schema
                .get_field(name)
                .map_err(|e| TantivyError::SchemaError(format!("field error: {name}, {e}")))
        };
        Ok(Fields {
            facet: load_field("facet")?,
            id: load_field("id")?,
            encoding: load_field("encoding")?,
            length: load_field("length")?,
            lang: load_field("lang")?,
            keyword: load_field("keyword")?,
            date: load_field("date")?,
            title: load_field("title")?,
            author: load_field("author")?,
            src_author: load_field("src_author")?,
            translator: load_field("translator")?,
            sequence: load_field("sequence")?,
            seqnum: load_field("seqnum")?,
            annotation: load_field("annotation")?,
            body: load_field("body")?,
            xbody: load_field("xbody")?,
            cover_image: load_field("cover_image")?,
            xtitle: load_field("xtitle")?,
            xannotation: load_field("xannotation")?,
            sort_title: load_field("sort_title")?,
            sort_author: load_field("sort_author")?,
            sort_translator: load_field("sort_translator")?,
            sort_sequence: load_field("sort_sequence")?,
        })
    }
}

fn file_facet(zipfile: &str, filename: &str) -> Facet {
    let path: String = format!("/file/{zipfile}/{filename}");
    Facet::from_text(&path).unwrap()
}

fn get_simple_tokenizer() -> tokenizer::TextAnalyzer {
    tokenizer::TextAnalyzer::builder(tokenizer::SimpleTokenizer::default())
        .filter(tokenizer::RemoveLongFilter::limit(40))
        .filter(tokenizer::LowerCaser)
        .filter(LetterReplacer)
        .build()
}

fn get_stemmed_tokenizer(stemmer: &str) -> tokenizer::TextAnalyzer {
    let language = match stemmer {
        "ar" => tokenizer::Language::Arabic,
        "da" => tokenizer::Language::Danish,
        "nl" => tokenizer::Language::Dutch,
        "en" => tokenizer::Language::English,
        "fi" => tokenizer::Language::Finnish,
        "fr" => tokenizer::Language::French,
        "de" => tokenizer::Language::German,
        "el" => tokenizer::Language::Greek,
        "hu" => tokenizer::Language::Hungarian,
        "it" => tokenizer::Language::Italian,
        "no" => tokenizer::Language::Norwegian,
        "pt" => tokenizer::Language::Portuguese,
        "ro" => tokenizer::Language::Romanian,
        "ru" => tokenizer::Language::Russian,
        "es" => tokenizer::Language::Spanish,
        "sv" => tokenizer::Language::Swedish,
        "ta" => tokenizer::Language::Tamil,
        "tr" => tokenizer::Language::Turkish,
        _ => {
            return tokenizer::TokenizerManager::default()
                .get("default")
                .unwrap();
        }
    };
    tokenizer::TextAnalyzer::builder(tokenizer::SimpleTokenizer::default())
        .filter(tokenizer::RemoveLongFilter::limit(40))
        .filter(tokenizer::LowerCaser)
        .filter(LetterReplacer)
        .filter(tokenizer::Stemmer::new(language))
        .build()
}

impl BookWriter {
    pub fn new<P: AsRef<Path>>(
        index_dir: P,
        stemmer: &str,
        num_threads: Option<usize>,
        memory_size: usize,
        pipeline_budget: Arc<ByteBudget>,
        canceled: Arc<AtomicBool>,
    ) -> Result<BookWriter> {
        let (index, schema, fields) = match Index::open_in_dir(&index_dir) {
            Ok(index) => {
                let schema = index.schema();
                let fields = Fields::load(&schema)?; //check all fields
                (index, schema, fields)
            }
            Err(_) => {
                //assume empty dir
                let mut schema_builder = SchemaBuilder::default();
                let fields = Fields::build(&mut schema_builder);
                let schema = schema_builder.build();
                let index = Index::create_in_dir(&index_dir, schema.clone())?;
                (index, schema, fields)
            }
        };
        let tokenizers = index.tokenizers();
        tokenizers.register(SIMPLE_TOKENIZER_NAME, get_simple_tokenizer());
        tokenizers.register(STEMMED_TOKENIZER_NAME, get_stemmed_tokenizer(stemmer));

        let writer = match num_threads {
            Some(n) if n > 0 => index.writer_with_num_threads(n, memory_size)?,
            _ => index.writer(memory_size)?,
        };

        Ok(BookWriter {
            writer,
            index,
            schema,
            fields,
            use_stemmer: stemmer.to_lowercase() != "off",
            pipeline_budget,
            canceled,
        })
    }

    pub fn debug_merge_policy(&self) -> String {
        let mp = self.writer.get_merge_policy();
        format!("{mp:?}")
    }

    pub fn delete_all_books(&mut self) -> Result<()> {
        self.writer.delete_all_documents()?;
        self.writer.commit()?;
        Ok(())
    }

    pub fn mark_zipfile_as_indexed(&self, zipfile: &str, count: u64) -> Result<bool> {
        let Some(reservation) = self.pipeline_budget.reserve(
            zipfile.len().saturating_mul(4).saturating_add(4096),
            &self.canceled,
        ) else {
            return Ok(false);
        };
        let mut doc = TantivyDocument::default();
        let facet = Facet::from_path(vec![WHOLE_MARKER, zipfile]);
        doc.add_facet(self.fields.facet, facet);
        doc.add_u64(self.fields.length, count); //books count
        self.writer.add_document(BudgetedDocument {
            document: doc,
            _reservation: reservation,
        })?;
        Ok(true)
    }

    pub fn unmark_zipfile_as_indexed(&self, zipfile: &str) {
        let facet = Facet::from_path(vec![WHOLE_MARKER, zipfile]);
        self.writer
            .delete_term(Term::from_facet(self.fields.facet, &facet));
    }

    #[allow(clippy::cognitive_complexity)]
    pub fn add_book(
        &self,
        zipfile: &str,
        filename: &str,
        book: crate::types::Book,
        genre_map: &crate::genre_map::GenreMap,
        body: bool,
        xbody: bool,
    ) -> Result<bool> {
        // Allow for duplicated text fields and Tantivy's growing document buffer.
        let estimated_bytes = book
            .size_of()
            .saturating_mul(4)
            .saturating_add(
                zipfile
                    .len()
                    .saturating_add(filename.len())
                    .saturating_mul(4),
            )
            .saturating_add(64 * 1024);
        let Some(reservation) = self
            .pipeline_budget
            .reserve(estimated_bytes, &self.canceled)
        else {
            return Ok(false);
        };
        let mut doc = TantivyDocument::default();
        doc.add_facet(self.fields.facet, file_facet(zipfile, filename)); //facet field is mandatory
        doc.add_text(self.fields.encoding, &book.encoding);
        doc.add_u64(self.fields.length, book.length);
        if let Some(id) = &book.id {
            doc.add_text(self.fields.id, id);
        }
        for v in &book.lang {
            if !v.is_empty() {
                doc.add_text(self.fields.lang, v)
            }
        }
        for (i, v) in book.title.iter().enumerate() {
            if !v.is_empty() {
                doc.add_text(self.fields.title, v);
                if self.use_stemmer {
                    doc.add_text(self.fields.xtitle, v);
                }
                if i == 0 {
                    doc.add_u64(self.fields.sort_title, crate::sort::hash_desc(v));
                }
            }
        }
        for v in &book.date {
            if !v.is_empty() {
                doc.add_text(self.fields.date, v)
            }
        }
        let mut genre_facet = vec![];
        let mut keyword = book.keyword.clone();
        for v in &book.genre {
            if !v.is_empty() {
                genre_facet.push(format!("/genre/{}", genre_map.path_for(v)));
                //if genre looks like word -> add it to keywords
                if !v.contains('_') {
                    keyword.push(v.to_lowercase());
                }
                //duplicate genre translation as keyword
                keyword.push(genre_map.translate(v).to_lowercase());
            }
        }
        if genre_facet.is_empty() {
            genre_facet.push("/genre/misc/unknown".to_string());
        }
        genre_facet.sort();
        genre_facet.dedup();
        for v in genre_facet {
            doc.add_facet(self.fields.facet, &v);
        }
        keyword.sort();
        keyword.dedup();
        for v in keyword {
            if !v.is_empty() {
                let path = format!("/kw/{v}");
                doc.add_facet(self.fields.facet, &path);
                doc.add_text(self.fields.keyword, &v);
            }
        }
        for (i, v) in book.author.iter().enumerate() {
            let t = &v.to_string();
            if !t.is_empty() {
                doc.add_text(self.fields.author, t);
                if let Some(name) = &v.last_name_normalized() {
                    let first = name.chars().take(1).collect::<String>();
                    let path = format!("/author/{}/{}", &first, name); //first letter/last name in proper case
                    doc.add_facet(self.fields.facet, &path);
                }
                if i == 0 {
                    doc.add_u64(self.fields.sort_author, crate::sort::hash_desc(t));
                }
            }
        }
        for v in &book.src_author {
            let t = &v.to_string();
            if !t.is_empty() {
                doc.add_text(self.fields.src_author, t);
                if let Some(name) = &v.last_name_normalized() {
                    let first = name.chars().next().unwrap_or('?');
                    let path = format!("/author/{}/{}", &first, name); //first letter/last name in proper case
                    doc.add_facet(self.fields.facet, &path);
                }
            }
        }
        for (i, v) in book.translator.iter().enumerate() {
            let v = v.to_string();
            if !v.is_empty() {
                doc.add_text(self.fields.translator, &v);
                if i == 0 {
                    doc.add_u64(self.fields.sort_translator, crate::sort::hash_desc(&v));
                }
            }
        }
        for (i, v) in book.sequence.iter().enumerate() {
            if !v.is_empty() {
                doc.add_text(self.fields.sequence, v);
                if i == 0 {
                    doc.add_u64(self.fields.sort_sequence, crate::sort::hash_desc(v));
                }
            }
        }
        for v in &book.seqnum {
            doc.add_i64(self.fields.seqnum, *v);
        }
        if let Some(v) = &book.annotation
            && !v.is_empty()
        {
            doc.add_text(self.fields.annotation, v);
            if self.use_stemmer {
                doc.add_text(self.fields.xannotation, v);
            }
        }
        if let Some(text) = &book.body {
            if body {
                doc.add_text(self.fields.body, text); //simple tokenizer
            }
            if xbody && self.use_stemmer {
                doc.add_text(self.fields.xbody, text); //stemmed tokenizer
            }
        }
        //consume book with image
        if let Some(raw) = book.cover_image {
            doc.add_text(self.fields.cover_image, base64engine.encode(raw));
        }
        self.writer.add_document(BudgetedDocument {
            document: doc,
            _reservation: reservation,
        })?;
        Ok(true)
    }

    pub fn commit(&mut self) -> Result<()> {
        let res = self.writer.commit().map(|_| ());
        #[cfg(not(target_os = "windows"))]
        return res;
        //windows: some spurious IO error can be fixed by retrying
        #[cfg(target_os = "windows")]
        return match res {
            Err(TantivyError::OpenWriteError(
                tantivy::directory::error::OpenWriteError::IoError { io_error, filepath },
            )) if io_error.kind() == std::io::ErrorKind::PermissionDenied => {
                error!(
                    "retry after error: {} at {}",
                    io_error,
                    filepath.to_string_lossy()
                );
                self.writer.commit().map(|_| ())
            }
            any => any,
        };
    }

    pub fn wait_merging_threads(self) -> Result<()> {
        self.writer.wait_merging_threads().map(|_| ())
    }
}

fn first_string(doc: &TantivyDocument, field: Field) -> Option<String> {
    doc.get_first(field)
        .and_then(|v| v.as_str().map(|s| s.to_owned()))
}

fn first_str(doc: &TantivyDocument, field: Field) -> Option<&str> {
    doc.get_first(field).and_then(|v| v.as_str())
}

fn joined_values(doc: &TantivyDocument, field: Field) -> String {
    let v: Vec<&str> = doc.get_all(field).filter_map(|v| v.as_str()).collect();
    v.join(", ")
}

fn vec_string(doc: &TantivyDocument, field: Field) -> Vec<String> {
    doc.get_all(field)
        .filter_map(|v| v.as_str())
        .map(|s| s.to_owned())
        .collect()
}

fn first_i64_value(doc: &TantivyDocument, field: Field) -> i64 {
    doc.get_first(field).and_then(|v| v.as_i64()).unwrap_or(0)
}

fn first_u64_value(doc: &TantivyDocument, field: Field) -> u64 {
    doc.get_first(field).and_then(|v| v.as_u64()).unwrap_or(0)
}

impl BookReader {
    pub fn new<P: AsRef<Path>>(index_dir: P, lang: &str) -> Result<BookReader> {
        let index = Index::open_in_dir(index_dir.as_ref())?;
        let tokenizers = index.tokenizers();
        tokenizers.register(SIMPLE_TOKENIZER_NAME, get_simple_tokenizer());
        tokenizers.register(STEMMED_TOKENIZER_NAME, get_stemmed_tokenizer(lang));
        let schema = index.schema();
        let fields = Fields::load(&schema)?;
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        let def_fields_no_stem: Vec<Field> = vec![
            fields.title,
            fields.author,
            fields.src_author,
            fields.translator,
            fields.annotation,
            fields.body,
        ];
        let def_fields_stem: Vec<Field> = vec![
            fields.title,
            fields.author,
            fields.src_author,
            fields.translator,
            fields.annotation,
            fields.body,
            fields.xbody,
            fields.xtitle,
            fields.xannotation,
        ];
        let mut stem_fields = HashMap::new();
        stem_fields.insert("body", fields.xbody);
        stem_fields.insert("title", fields.xtitle);
        stem_fields.insert("annotation", fields.xannotation);
        let meta_path = &index_dir.as_ref().join(Path::new("meta.json")); //correspond to tantivy::core::META_FILEPATH
        let commit_checker = Mutex::new(MtimeChecker::new(meta_path));
        Ok(BookReader {
            reader,
            schema,
            fields,
            def_fields_no_stem,
            def_fields_stem,
            stem_fields,
            commit_checker,
        })
    }

    ///check for index commit (change of meta.json)
    /// default ReloadPolicy::OnCommit issues too many open/close events (each 500ms)
    fn check_for_commit(&self) -> Result<()> {
        match self.commit_checker.lock() {
            Ok(mut cc) => {
                if cc.is_modified() {
                    self.reader.reload()
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        }
    }

    /// Extract list of indexed files
    /// compact==Compact: Get complete zipfiles plus books of incomplete zipfiles
    /// compact==Full: Get all books
    pub fn get_indexed_books(&self, compact: IndexListDetails) -> Result<IndexedBooks> {
        let mut res = HashMap::new();
        let searcher = self.reader.searcher();
        if let IndexListDetails::Compact = compact {
            //collect whole zipfiles
            let mut facet_collector = FacetCollector::for_field("facet");
            let whole_facet = Facet::from_path(vec![WHOLE_MARKER]);
            facet_collector.add_facet(whole_facet.clone());
            let facet_counts = searcher.search(&AllQuery, &facet_collector)?;
            for (zip_facet, _) in facet_counts.get(whole_facet) {
                let path = zip_facet.to_path(); //['WHOLE',zipfile]
                if path.len() > 1 {
                    let zipfile = path[1].to_string();
                    res.insert(zipfile, IndexedFiles::Whole);
                }
            }
        }
        //collect files
        let mut facet_collector = FacetCollector::for_field("facet");
        let root_facet = Facet::from_path(vec!["file"]);
        facet_collector.add_facet(root_facet.clone());
        let facet_counts = searcher.search(&AllQuery, &facet_collector)?;
        for (zip_facet, _) in facet_counts.get(root_facet) {
            let path = zip_facet.to_path(); //['file',zipfile]
            if path.len() < 2 {
                continue;
            }
            let zipfile = path[1].to_string();
            if res.contains_key(&zipfile) {
                continue; //skip WHOLE marked zipfiles
            }
            let mut hs = HashSet::new();
            let term = Term::from_facet(self.fields.facet, zip_facet);
            let query = TermQuery::new(term, IndexRecordOption::Basic);
            let mut facet_collector = FacetCollector::for_field("facet");
            facet_collector.add_facet(zip_facet.clone());
            let facet_counts = searcher.search(&query, &facet_collector)?;
            for (file_facet, _) in facet_counts.get(zip_facet.clone()) {
                let path = file_facet.to_path(); //0='file',1=zipfile,2=filename
                if path.len() < 3 {
                    continue;
                }
                hs.insert(path[2].to_owned());
            }
            res.insert(zipfile, IndexedFiles::List(hs));
        }
        Ok(res)
    }

    pub fn count_all(&self) -> Result<usize> {
        self.check_for_commit()?;
        let searcher = self.reader.searcher();
        let cnt = searcher.search(&AllQuery, &Count)?;
        Ok(cnt)
    }

    pub fn search_as_docs(
        &self,
        query: &dyn Query,
        orderby: OrderBy,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<TantivyDocument>> {
        self.search_as_docs_filtered(query, orderby, limit, offset, None, false)
            .map(|(docs, _)| docs)
    }

    fn search_as_docs_filtered(
        &self,
        query: &dyn Query,
        orderby: OrderBy,
        limit: usize,
        offset: usize,
        formats: Option<FormatFilter>,
        include_count: bool,
    ) -> Result<(Vec<TantivyDocument>, usize)> {
        self.check_for_commit()?;
        let searcher = self.reader.searcher();
        debug!("query={:?} orderby={}", query, orderby);
        let mut docs = Vec::new();
        if limit == 0 {
            let count = if include_count {
                collect_with_formats(&searcher, query, Count, formats)?
            } else {
                0
            };
            return Ok((docs, count));
        }
        let window = if orderby == OrderBy::Random {
            0
        } else {
            limit.checked_add(offset).ok_or_else(|| {
                TantivyError::InvalidArgument("Search result window overflows".to_string())
            })?
        };
        let total;
        match orderby {
            OrderBy::Default => {
                //order by score
                let (top_docs, count) = collect_with_optional_count(
                    &searcher,
                    query,
                    TopDocs::with_limit(window).order_by_score(),
                    formats,
                    include_count,
                )?;
                total = count;
                for (_score, doc_address) in top_docs.iter().skip(offset) {
                    let retrieved_doc = searcher.doc(*doc_address)?;
                    docs.push(retrieved_doc);
                }
            }
            OrderBy::Random => {
                //dummy sort: get top-N relevant docs, sort by random number and fetch [0..limit)
                //offset is not applicable
                let collector = TopDocs::with_limit(MAX_MATCHES_BEFORE_ORDERING).order_by_score();
                let (mut some_docs, count) = collect_with_optional_count(
                    &searcher,
                    query,
                    collector,
                    formats,
                    include_count,
                )?;
                total = count;
                let mut rnd = rand::rng();
                some_docs.sort_by_cached_key(|_| rnd.random::<i64>());
                docs.extend(
                    some_docs
                        .into_iter()
                        .filter_map(|(_, address)| searcher.doc(address).ok())
                        .take(limit),
                );
            }
            OrderBy::Title | OrderBy::Author | OrderBy::Translator | OrderBy::Sequence => {
                //get partially sorted list by pre-calculated hash (stored as u64 fast-field)
                //then reorder list by exact sort routine
                //it is fast, but may cause some discrepancy between pages
                let sort_field = match orderby {
                    OrderBy::Author => "sort_author",
                    OrderBy::Translator => "sort_translator",
                    OrderBy::Sequence => "sort_sequence",
                    _ => "sort_title",
                };
                let collector =
                    TopDocs::with_limit(window).order_by_fast_field(sort_field, Order::Asc);
                let (sorted_docs, count): (Vec<(Option<u64>, DocAddress)>, usize) =
                    collect_with_optional_count(
                        &searcher,
                        query,
                        collector,
                        formats,
                        include_count,
                    )?;
                total = count;
                docs = sorted_docs
                    .iter()
                    .skip(offset)
                    .map(|(_score, doc_address)| searcher.doc(*doc_address))
                    .filter_map(|x| x.ok())
                    .collect();
                match orderby {
                    OrderBy::Author => docs.sort_by_cached_key(|d| {
                        LocalString(joined_values(d, self.fields.author).to_lowercase())
                    }),
                    OrderBy::Translator => docs.sort_by_cached_key(|d| {
                        LocalString(joined_values(d, self.fields.translator).to_lowercase())
                    }),
                    OrderBy::Sequence => docs.sort_by_cached_key(|d| {
                        (
                            LocalString(
                                first_str(d, self.fields.sequence)
                                    .unwrap_or_default()
                                    .to_lowercase(),
                            ),
                            first_i64_value(d, self.fields.seqnum),
                        )
                    }),
                    _ => docs.sort_by_cached_key(|d| {
                        LocalString(
                            first_str(d, self.fields.title)
                                .unwrap_or_default()
                                .to_lowercase(),
                        )
                    }),
                }
            }
        }
        Ok((docs, total))
    }

    pub fn search_as_json(&self, params: &QueryParams) -> Result<String> {
        self.search_as_json_filtered(params, None)
    }

    pub fn search_as_json_filtered(
        &self,
        params: &QueryParams,
        formats: Option<FormatFilter>,
    ) -> Result<String> {
        let query = self.parse_query(params)?;
        let (docs, total) = self.search_as_docs_filtered(
            &query,
            params.orderby,
            params.limit,
            params.offset,
            formats,
            true,
        )?;
        let mut result = format!("{{\"total\":{total},\"matches\":[");
        for (index, doc) in docs.iter().enumerate() {
            if index != 0 {
                result.push_str(",\n");
            }
            result.push_str(&doc.to_json(&self.schema));
        }
        result.push_str("]}");
        Ok(result)
    }

    pub fn search_as_meta(&self, params: &QueryParams) -> Result<Vec<BookMeta>> {
        let query = self.parse_query(params)?;
        let docs = self.search_as_docs(&query, params.orderby, params.limit, params.offset)?;
        let mut matches = Vec::new();
        for doc in docs {
            let mut zipfile = "".to_string();
            let mut filename = "".to_string();
            let mut genre = Vec::new();
            for f in doc
                .get_all(self.fields.facet)
                .filter_map(|v| v.as_facet())
                .filter_map(|f| Facet::from_encoded(f.as_bytes().to_vec()).ok())
            {
                let mut path = f.to_path().into_iter();
                let p0 = path.next();
                let p1 = path.next();
                let p2 = path.next();
                match p0 {
                    Some("file") => {
                        zipfile = p1.map(|x| x.to_owned()).unwrap_or_default();
                        filename = p2.into_iter().chain(path).collect::<Vec<_>>().join("/");
                    }
                    Some("genre") => {
                        //skip level 1: "/genre/sf/sf_horror" -> "sf_horror"
                        if let Some(x) = p2 {
                            genre.push(x.to_owned())
                        }
                    }
                    _ => (),
                }
            }

            let seqnum = first_i64_value(&doc, self.fields.seqnum);
            matches.push(BookMeta {
                zipfile,
                filename,
                has_cover: first_str(&doc, self.fields.cover_image).is_some_and(|s| !s.is_empty()),
                length: first_u64_value(&doc, self.fields.length),
                title: first_string(&doc, self.fields.title).unwrap_or_default(),
                lang: first_string(&doc, self.fields.lang).unwrap_or_default(),
                date: first_string(&doc, self.fields.date),
                genre,
                keyword: vec_string(&doc, self.fields.keyword),
                author: vec_string(&doc, self.fields.author),
                translator: vec_string(&doc, self.fields.translator),
                sequence: first_string(&doc, self.fields.sequence),
                seqnum: if seqnum != 0 { Some(seqnum) } else { None },
                annotation: first_string(&doc, self.fields.annotation),
            });
        }
        Ok(matches)
    }

    pub fn get_cover(&self, zipfile: &str, filename: &str) -> Result<Option<String>> {
        self.check_for_commit()?;
        let searcher = self.reader.searcher();
        let facet = file_facet(zipfile, filename);
        let query = TermQuery::new(
            Term::from_facet(self.fields.facet, &facet),
            IndexRecordOption::Basic,
        );
        let mut offset = 0;
        loop {
            let results = searcher.search(
                &query,
                &TopDocs::with_limit(32).and_offset(offset).order_by_score(),
            )?;
            if results.is_empty() {
                return Ok(None);
            }
            for (_, address) in &results {
                let doc: TantivyDocument = searcher.doc(*address)?;
                if doc
                    .get_all(self.fields.facet)
                    .filter_map(|value| value.as_facet())
                    .any(|value| value.as_bytes() == facet.encoded_str().as_bytes())
                {
                    return Ok(first_string(&doc, self.fields.cover_image));
                }
            }
            if results.len() < 32 {
                return Ok(None);
            }
            offset += results.len();
        }
    }

    pub fn get_facet(&self, path: &str, params: &QueryParams) -> Result<HashMap<String, u64>> {
        self.check_for_commit()?;
        let searcher = self.reader.searcher();
        let mut facet_collector = FacetCollector::for_field("facet");
        facet_collector.add_facet(path);
        let query = match params.query.is_empty() {
            true => Box::new(AllQuery),
            false => self.parse_query(params)?,
        };
        let facet_counts = searcher.search(&query, &facet_collector)?;
        let mut facets = HashMap::<String, u64>::new();
        if params.limit > 0 {
            for (facet, count) in facet_counts.top_k(path, params.limit) {
                facets.insert(facet.to_path_string(), count);
            }
        } else {
            for (facet, count) in facet_counts.get(path) {
                facets.insert(facet.to_path_string(), count);
            }
        }
        Ok(facets)
    }

    pub fn parse_query(&self, params: &QueryParams) -> Result<Box<dyn Query>> {
        if params.std_parser {
            let mut parser = QueryParser::for_index(
                self.reader.searcher().index(),
                if params.stemming {
                    self.def_fields_stem.clone()
                } else {
                    self.def_fields_no_stem.clone()
                },
            );
            if !params.disjunction {
                parser.set_conjunction_by_default();
            }
            return Ok(Box::new(parser.parse_query(params.query)?));
        }
        let mut queries: Vec<(Occur, Box<dyn Query>)> = vec![];
        for i in Tokenizer::parse(params.query) {
            let occur = match i.occur {
                TokenOccur::Default => {
                    if params.disjunction {
                        Occur::Should
                    } else {
                        Occur::Must
                    }
                }
                TokenOccur::Must => Occur::Must,
                TokenOccur::MustNot => Occur::MustNot,
            };
            if let Some(field_name) = i.field {
                let f = self.schema.get_field(field_name)?;
                //replace original field to stemmed field
                let f = if params.stemming
                    && let Some(fs) = self.stem_fields.get(field_name)
                {
                    *fs
                } else {
                    f
                };
                let q = self.query_for_token(f, &i)?;
                queries.push((occur, q));
            } else {
                let fields = if params.stemming {
                    &self.def_fields_stem
                } else {
                    &self.def_fields_no_stem
                };
                let o2 = match occur {
                    Occur::Should => Occur::Should,   //any field
                    Occur::Must => Occur::Should,     //any field too
                    Occur::MustNot => Occur::MustNot, //none
                };
                let mut subqueries: Vec<(Occur, Box<dyn Query>)> = vec![];
                for f in fields.iter() {
                    let q = self.query_for_token(*f, &i)?;
                    subqueries.push((o2, q));
                }
                let q = BooleanQuery::from(subqueries);
                queries.push((occur, Box::new(q)));
            }
        }
        match queries.len() {
            0 => Ok(Box::new(EmptyQuery)),
            1 => {
                let single = queries.into_iter().next().unwrap();
                Ok(single.1)
            }
            _ => Ok(Box::new(BooleanQuery::from(queries))),
        }
    }

    fn query_for_token(&self, field: Field, term: &Token) -> Result<Box<dyn Query>> {
        let text = term.text.to_lowercase();
        let field_entry = self.schema.get_field_entry(field);
        let field_type = field_entry.field_type();
        if let FieldType::Facet(_) = field_type {
            let t = match Facet::from_text(term.text) {
                //original upper case
                Ok(facet) => Term::from_facet(field, &facet),
                Err(e) => {
                    return Err(QueryParserError::UnsupportedQuery(format!(
                        "Invalid facet format {text}, {e}"
                    ))
                    .into());
                }
            };
            return Ok(Box::new(TermQuery::new(t, IndexRecordOption::Basic)));
        }
        if let FieldType::Str(options) = field_type
            && let Some(indexing) = options.get_indexing_options()
            && indexing.tokenizer() == STEMMED_TOKENIZER_NAME
            && matches!(
                term.kind,
                TokenKind::Simple | TokenKind::Fuzzy | TokenKind::Phrase
            )
        {
            return self.query_for_analyzed_token(field, term, indexing.tokenizer());
        }
        match term.kind {
            TokenKind::Simple => {
                let t = Term::from_field_text(field, &text);
                Ok(Box::new(TermQuery::new(t, IndexRecordOption::WithFreqs)))
            }
            TokenKind::Regex => Ok(Box::new(RegexQuery::from_pattern(&text, field)?)),
            TokenKind::Fuzzy => {
                let t = Term::from_field_text(field, &text);
                let distance = if let Some(i) = term.dist {
                    i as u8
                } else {
                    1u8
                };
                Ok(Box::new(FuzzyTermQuery::new(t, distance, true)))
            }
            TokenKind::Phrase => {
                let terms: Vec<Term> = text
                    .split_whitespace()
                    .map(|i| Term::from_field_text(field, i))
                    .collect();
                let mut q = PhraseQuery::new(terms);
                if let Some(slop) = term.dist {
                    q.set_slop(slop);
                }
                Ok(Box::new(q))
            }
            TokenKind::RegexPhrase => {
                let terms: Vec<String> = text.split_whitespace().map(|i| i.to_string()).collect();
                let mut q = RegexPhraseQuery::new(field, terms);
                if let Some(slop) = term.dist {
                    q.set_slop(slop);
                }
                Ok(Box::new(q))
            }
        }
    }

    fn query_for_analyzed_token(
        &self,
        field: Field,
        term: &Token,
        tokenizer_name: &str,
    ) -> Result<Box<dyn Query>> {
        let searcher = self.reader.searcher();
        let mut analyzer = searcher
            .index()
            .tokenizers()
            .get(tokenizer_name)
            .ok_or_else(|| {
                TantivyError::SchemaError(format!("Tokenizer not registered: {tokenizer_name}"))
            })?;
        let mut stream = analyzer.token_stream(term.text);
        let mut terms = Vec::new();
        while stream.advance() {
            let token = stream.token();
            terms.push((token.position, Term::from_field_text(field, &token.text)));
        }
        if terms.is_empty() {
            return Ok(Box::new(EmptyQuery));
        }
        if matches!(term.kind, TokenKind::Phrase) && terms.len() > 1 {
            return Ok(Box::new(PhraseQuery::new_with_offset_and_slop(
                terms,
                term.dist.unwrap_or_default(),
            )));
        }
        let mut queries: Vec<(Occur, Box<dyn Query>)> = terms
            .into_iter()
            .map(|(_, token)| {
                let query: Box<dyn Query> = if matches!(term.kind, TokenKind::Fuzzy) {
                    Box::new(FuzzyTermQuery::new(
                        token,
                        term.dist.unwrap_or(1) as u8,
                        true,
                    ))
                } else {
                    Box::new(TermQuery::new(token, IndexRecordOption::WithFreqs))
                };
                (Occur::Must, query)
            })
            .collect();
        if queries.len() == 1 {
            Ok(queries.pop().unwrap().1)
        } else {
            Ok(Box::new(BooleanQuery::from(queries)))
        }
    }
}

#[cfg(test)]
mod stemming_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl Drop for TestDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    struct Fixture {
        reader: BookReader,
        dir: TestDir,
    }

    fn fixture(
        lang: &str,
        body: bool,
        xbody: bool,
        title: &str,
        annotation: &str,
        text: &str,
    ) -> Fixture {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "porcula-stemming-{}-{unique}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        let dir = TestDir(path);
        let mut builder = Schema::builder();
        let fields = Fields::build(&mut builder);
        let index = Index::create_in_dir(&dir.0, builder.build()).unwrap();
        index
            .tokenizers()
            .register(SIMPLE_TOKENIZER_NAME, get_simple_tokenizer());
        index
            .tokenizers()
            .register(STEMMED_TOKENIZER_NAME, get_stemmed_tokenizer(lang));
        let mut writer = index.writer_with_num_threads(1, 20_000_000).unwrap();
        let mut doc = TantivyDocument::default();
        doc.add_text(fields.title, title);
        doc.add_text(fields.annotation, annotation);
        doc.add_text(fields.author, "Test Author");
        doc.add_facet(fields.facet, Facet::from("/genre/fiction/sf"));
        if lang != "off" {
            doc.add_text(fields.xtitle, title);
            doc.add_text(fields.xannotation, annotation);
        }
        if body {
            doc.add_text(fields.body, text);
        }
        if xbody && lang != "off" {
            doc.add_text(fields.xbody, text);
        }
        writer.add_document(doc).unwrap();
        writer.commit().unwrap();
        drop(writer);
        drop(index);
        let reader = BookReader::new(&dir.0, lang).unwrap();
        Fixture { reader, dir }
    }

    fn total(reader: &BookReader, query: &str, stemming: bool, disjunction: bool) -> u64 {
        let json = reader
            .search_as_json(&QueryParams {
                query,
                stemming,
                disjunction,
                ..Default::default()
            })
            .unwrap();
        serde_json::from_str::<serde_json::Value>(&json).unwrap()["total"]
            .as_u64()
            .unwrap()
    }

    #[test]
    fn russian_stemming_uses_index_analyzer_for_custom_queries() {
        let f = fixture(
            "ru",
            true,
            true,
            "История корабля",
            "Судьба моряка",
            "Путешествие большого корабля и ёлки",
        );
        let meta = std::fs::read(f.dir.0.join("meta.json")).unwrap();
        for query in [
            "body:корабля",
            "body:корабль",
            "title:корабль",
            "annotation:моряк",
            "корабль",
            "body:елкой",
            "body:ёлкой",
        ] {
            assert_eq!(total(&f.reader, query, true, false), 1, "{query}");
        }
        assert_eq!(total(&f.reader, "body:корабля", false, false), 1);
        assert_eq!(total(&f.reader, "body:корабль", false, false), 0);
        assert_eq!(std::fs::read(f.dir.0.join("meta.json")).unwrap(), meta);
    }

    #[test]
    fn stemmed_phrases_fuzzy_and_regex_keep_query_syntax() {
        let f = fixture(
            "ru",
            true,
            true,
            "История корабля",
            "Судьба моряка",
            "Путешествие большого корабля и ёлки",
        );
        for query in [
            "body:\"путешествия большого корабля\"",
            "body:\"путешествия корабля\"~1",
            "body:корабль~",
            "body:корабль-ёлка",
            "body:корабл.*",
            "body:\"путешеств.* больш.* корабл.*\"",
            "body:корабль -body:лодка",
            "facet:/genre/fiction/sf body:корабль",
        ] {
            assert_eq!(total(&f.reader, query, true, false), 1, "{query}");
        }
        for query in [
            "body:\"путешествия корабля\"",
            "body:корабля.*",
            "body:корабль -body:корабль",
        ] {
            assert_eq!(total(&f.reader, query, true, false), 0, "{query}");
        }
        assert_eq!(total(&f.reader, "body:корабль body:лодка", true, false), 0);
        assert_eq!(total(&f.reader, "body:корабль body:лодка", true, true), 1);
        let long = "a".repeat(41);
        assert_eq!(total(&f.reader, &format!("body:{long}"), true, false), 0);
        assert_eq!(
            total(&f.reader, &format!("body:\"{long} {long}\""), true, false),
            0
        );
        assert_eq!(
            total(&f.reader, &format!("body:\"{long} корабля\""), true, false),
            1
        );
        assert_eq!(
            total(
                &f.reader,
                &format!("body:\"путешествия {long} корабля\""),
                true,
                false
            ),
            1
        );
    }

    #[test]
    fn stemming_respects_enabled_fields_and_language() {
        for (body, xbody) in [(false, false), (true, false), (false, true), (true, true)] {
            let f = fixture("en", body, xbody, "Example", "Description", "Running");
            assert_eq!(
                total(&f.reader, "body:running", false, false),
                u64::from(body)
            );
            assert_eq!(total(&f.reader, "body:runs", true, false), u64::from(xbody));
        }
        let f = fixture("off", true, false, "Example", "Description", "Running");
        assert_eq!(total(&f.reader, "body:running", false, false), 1);
    }
}
