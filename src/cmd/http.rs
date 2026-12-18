use axum::body::Body;
use axum::http::{HeaderMap, Method, Uri};
use serde::Serialize;

#[derive(Clone)]
pub struct Request {
    pub method: Method,
    raw_url: String,
    headers: HeaderMap,
}

impl Request {
    pub fn new(method: Method, uri: Uri, headers: HeaderMap) -> Self {
        Self {
            method,
            raw_url: uri.to_string(),
            headers,
        }
    }

    #[cfg(test)]
    pub fn fake_http(
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        _body: Vec<u8>,
    ) -> Self {
        let mut map = HeaderMap::new();
        for (key, value) in headers {
            map.insert(
                axum::http::header::HeaderName::from_bytes(key.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        Self::new(method.parse().unwrap(), url.parse().unwrap(), map)
    }

    pub fn raw_url(&self) -> &str {
        &self.raw_url
    }

    pub fn raw_path(&self) -> &str {
        self.raw_url.split('?').next().unwrap_or("")
    }

    pub fn url(&self) -> String {
        percent_encoding::percent_decode_str(self.raw_path())
            .decode_utf8_lossy()
            .into_owned()
    }

    pub fn remove_prefix(&self, prefix: &str) -> Option<Self> {
        let remainder = self.raw_url.strip_prefix(prefix)?;
        let mut request = self.clone();
        request.raw_url = remainder.to_owned();
        Some(request)
    }

    pub fn get_param(&self, name: &str) -> Option<String> {
        let query = self.raw_url.split_once('?')?.1;
        let name_pattern = format!("{name}=");
        query
            .split('&')
            .find(|pair| pair.starts_with(&name_pattern) || *pair == name)
            .map(|pair| {
                let value = pair.split('=').nth(1).unwrap_or("").replace('+', " ");
                percent_encoding::percent_decode_str(&value)
                    .decode_utf8_lossy()
                    .into_owned()
            })
    }

    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers.get(key)?.to_str().ok()
    }

    pub fn is_secure(&self) -> bool {
        false
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub data: Vec<u8>,
}

impl Response {
    pub fn from_data(content_type: &str, data: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), content_type.into())],
            data: data.into(),
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::from_data("text/plain; charset=utf-8", text.into())
    }

    pub fn json<T: Serialize>(value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(data) => Self::from_data("application/json; charset=utf-8", data),
            Err(error) => Self::text(error.to_string()).with_status_code(500),
        }
    }

    pub fn empty_404() -> Self {
        Self::from_data("text/plain; charset=utf-8", Vec::new()).with_status_code(404)
    }

    pub fn with_status_code(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn with_no_cache(mut self) -> Self {
        self.headers.push((
            "cache-control".into(),
            "no-cache, no-store, must-revalidate".into(),
        ));
        self.headers.push(("expires".into(), "0".into()));
        self.headers.push(("pragma".into(), "no-cache".into()));
        self
    }

    pub fn with_public_cache(mut self, seconds: u64) -> Self {
        self.headers
            .push(("cache-control".into(), format!("public, max-age={seconds}")));
        self
    }

    pub fn into_axum(self) -> axum::response::Response {
        let mut response = axum::http::Response::builder().status(self.status);
        for (name, value) in self.headers {
            response = response.header(name, value);
        }
        response.body(Body::from(self.data)).unwrap()
    }
}
