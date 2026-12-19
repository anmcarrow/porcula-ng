/// resources compiled in executable
use once_cell::sync::Lazy;
use std::collections::HashMap;

pub struct Asset {
    pub content_type: &'static str,
    pub content: &'static [u8],
}

// filename -> (content-type,content)
static ASSETS: Lazy<HashMap<&'static str, Asset>> = Lazy::new(|| {
    let mut m = HashMap::new();
    m.insert(
        "jqcloud.css",
        Asset {
            content_type: "text/css; charset=utf8",
            content: include_bytes!("../static/jqcloud.css"),
        },
    );
    m.insert(
        "render.css",
        Asset {
            content_type: "text/css; charset=utf8",
            content: include_bytes!("../static/render.css"),
        },
    );
    m.insert(
        "site.css",
        Asset {
            content_type: "text/css; charset=utf8",
            content: include_bytes!("../static/site.css"),
        },
    );
    m.insert(
        "authors.html",
        Asset {
            content_type: "text/html; charset=utf8",
            content: include_bytes!("../static/authors.html"),
        },
    );
    m.insert(
        "genres.html",
        Asset {
            content_type: "text/html; charset=utf8",
            content: include_bytes!("../static/genres.html"),
        },
    );
    m.insert(
        "indexupdate.html",
        Asset {
            content_type: "text/html; charset=utf8",
            content: include_bytes!("../static/indexupdate.html"),
        },
    );
    m.insert(
        "index.html",
        Asset {
            content_type: "text/html; charset=utf8",
            content: include_bytes!("../static/index.html"),
        },
    );
    m.insert(
        "keywords.html",
        Asset {
            content_type: "text/html; charset=utf8",
            content: include_bytes!("../static/keywords.html"),
        },
    );
    m.insert(
        "render.html",
        Asset {
            content_type: "text/html; charset=utf8",
            content: include_bytes!("../static/render.html"),
        },
    );
    m.insert(
        "favicon.ico",
        Asset {
            content_type: "image/x-icon",
            content: include_bytes!("../static/favicon.ico"),
        },
    );
    m.insert(
        "common.js",
        Asset {
            content_type: "application/javascript",
            content: include_bytes!("../static/common.js"),
        },
    );
    m.insert(
        "i18n.css",
        Asset {
            content_type: "text/css; charset=utf8",
            content: include_bytes!("../static/i18n.css"),
        },
    );
    m.insert(
        "i18n-catalog.js",
        Asset {
            content_type: "application/javascript",
            content: include_bytes!("../static/i18n-catalog.js"),
        },
    );
    m.insert(
        "i18n.js",
        Asset {
            content_type: "application/javascript",
            content: include_bytes!("../static/i18n.js"),
        },
    );
    m.insert(
        "jqcloud-2.0.3.min.js",
        Asset {
            content_type: "application/javascript",
            content: include_bytes!("../static/jqcloud-2.0.3.min.js"),
        },
    );
    m.insert(
        "jquery-3.8.0.min.js",
        Asset {
            content_type: "application/javascript",
            content: include_bytes!("../static/jquery-3.8.0.min.js"),
        },
    );
    m.insert(
        "render.js",
        Asset {
            content_type: "application/javascript",
            content: include_bytes!("../static/render.js"),
        },
    );
    m.insert(
        "defcover.png",
        Asset {
            content_type: "image/png",
            content: include_bytes!("../static/defcover.png"),
        },
    );
    m.insert(
        "genre-map.txt",
        Asset {
            content_type: "text/plain; charset=utf8",
            content: include_bytes!("../static/genre-map.txt"),
        },
    );
    m.insert(
        "genre-labels.json",
        Asset {
            content_type: "application/json; charset=utf8",
            content: include_bytes!("../static/genre-labels.json"),
        },
    );
    m
});

pub fn get(filename: &str) -> Option<&Asset> {
    ASSETS.get(filename)
}

#[test]
fn localization_catalog_has_complete_matching_parameters() {
    let source = include_str!("../static/i18n-catalog.js");
    let json = source
        .strip_prefix("window.PORCULA_MESSAGES = ")
        .unwrap()
        .trim()
        .strip_suffix(';')
        .unwrap();
    let messages: HashMap<String, [String; 3]> = serde_json::from_str(json).unwrap();
    let parameter = regex::Regex::new(r"\{(\w+)\}").unwrap();
    for (key, values) in messages {
        let parameters = |value: &str| {
            let mut names = parameter
                .captures_iter(value)
                .map(|capture| capture[1].to_owned())
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        assert!(values.iter().all(|value| !value.is_empty()), "{key}");
        assert_eq!(parameters(&values[0]), parameters(&values[1]), "{key}");
        assert_eq!(parameters(&values[0]), parameters(&values[2]), "{key}");
    }
}
