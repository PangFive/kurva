//! Coin and exchange pictures for the market list. The list names them on the
//! market data provider's image host, which the page's content policy keeps
//! out (`img-src 'self'`); they are fetched here once, kept under
//! `data/logos`, and served from the page's own origin. Only that image host
//! is fetched, and only images are passed on.

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

/// The largest picture passed on.
const MOST_BYTES: usize = 512 * 1024;
/// How long the browser keeps a picture.
const KEEP: &str = "public, max-age=604800, immutable";

#[derive(Deserialize)]
pub struct LogoQuery {
    pub url: String,
}

pub struct Logos {
    http: reqwest::Client,
    dir: PathBuf,
}

/// The kinds of picture passed on, by the file's extension.
fn kind_of(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        _ => return None,
    })
}

/// Where a picture is kept and what it is, where `url` is one this fetches at all.
fn place(url: &str) -> Option<(String, &'static str, reqwest::Url)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let allowed = host == "coinglasscdn.com" || host.ends_with(".coinglasscdn.com");
    if parsed.scheme() != "https" || !allowed || parsed.port().is_some() {
        return None;
    }
    let ext = parsed.path().rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    let kind = kind_of(&ext)?;
    // FNV-1a over the whole address: one file a picture, none of the address in the name.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in parsed.as_str().bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Some((format!("{hash:016x}.{ext}"), kind, parsed))
}

fn picture(bytes: Vec<u8>, kind: &'static str) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(KEEP));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // An SVG opened on its own runs nothing.
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"));
    resp
}

impl Logos {
    pub fn new(http: reqwest::Client, data_dir: PathBuf) -> Self {
        Self { http, dir: data_dir.join("logos") }
    }

    /// The picture at `url`, from what is kept or fetched now; 404 where there is none to give.
    pub async fn get(&self, url: &str) -> Response {
        let Some((name, kind, parsed)) = place(url) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let file = self.dir.join(&name);
        if let Ok(bytes) = tokio::fs::read(&file).await {
            return picture(bytes, kind);
        }
        let got = self.http.get(parsed).header("Referer", "https://legend.coinglass.com/").send().await;
        let Ok(up) = got else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        let is_image = up.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("image/"));
        if !up.status().is_success() || !is_image {
            return StatusCode::NOT_FOUND.into_response();
        }
        let Ok(bytes) = up.bytes().await else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        if bytes.is_empty() || bytes.len() > MOST_BYTES {
            return StatusCode::NOT_FOUND.into_response();
        }
        let bytes = bytes.to_vec();
        if tokio::fs::create_dir_all(&self.dir).await.is_ok() {
            let _ = tokio::fs::write(&file, &bytes).await;
        }
        picture(bytes, kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_image_host_s_pictures_are_fetched() {
        let (name, kind, _) = place("https://cdn.coinglasscdn.com/static/exchanges/270.png").expect("the host's png");
        assert_eq!((name.len(), name.ends_with(".png"), kind), (20, true, "image/png"));
        assert_eq!(place("https://cdn.coinglasscdn.com/static/img/coins/pax-gold-PAXG.PNG").map(|p| p.1), Some("image/png"));
        for refused in [
            "http://cdn.coinglasscdn.com/static/exchanges/270.png",
            "https://cdn.coinglasscdn.com:8443/static/exchanges/270.png",
            "https://evilcoinglasscdn.com/a.png",
            "https://cdn.coinglasscdn.com.example.com/a.png",
            "https://cdn.coinglasscdn.com/static/page.html",
            "https://cdn.coinglasscdn.com/static/noext",
            "https://127.0.0.1/a.png",
        ] {
            assert!(place(refused).is_none(), "{refused}");
        }
    }

    #[test]
    fn each_picture_is_kept_under_a_name_of_its_own() {
        let a = place("https://cdn.coinglasscdn.com/static/exchanges/270.png").unwrap().0;
        let b = place("https://cdn.coinglasscdn.com/static/exchanges/271.png").unwrap().0;
        assert_ne!(a, b);
        assert_eq!(a, place("https://cdn.coinglasscdn.com/static/exchanges/270.png").unwrap().0);
    }
}
