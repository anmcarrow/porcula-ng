use crate::cmd::*;
use crate::fts::{OrderBy, QueryParams};
use regex::Regex;
use std::borrow::Cow;

pub fn run_query(args: &QueryArgs, app: Application) -> ProcessResult {
    let fts = match app.open_book_reader() {
        Ok(x) => x,
        Err(e) => return ProcessResult::IndexError(e),
    };
    match fts.search_as_json(&QueryParams {
        query: &args.query,
        stemming: args.stemming,
        disjunction: args.disjunction,
        orderby: OrderBy::Default, //TODO
        limit: args.limit,
        offset: args.offset,
        std_parser: args.std_parser,
    }) {
        Ok(res) => {
            println!("{}", remove_image_cover(&res));
            ProcessResult::Ok
        }
        Err(e) => ProcessResult::QueryError(e.to_string()),
    }
}

fn remove_image_cover(json: &str) -> Cow<'_, str> {
    let re = Regex::new("\"cover_image\":\\[[^\\]]+\\],").unwrap();
    re.replace_all(json, "")
}
