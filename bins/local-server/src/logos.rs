//! Coin and exchange pictures for the market list. The list names them on the
//! market data provider's image host, which the page's content policy keeps
//! out (`img-src 'self'`); they are fetched here once, kept under
//! `data/logos`, and served from the page's own origin. Only that image host
//! is fetched, only images are passed on, a picture is no larger than `MOST_BYTES`
//! (counted as it is read), and the folder holds no more than `MOST_FILES` pictures
//! or `MOST_DIR_BYTES` together: when it is full, a picture not yet kept is refused.

use std::path::PathBuf;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::guard::{read_capped, Capped};

/// The largest picture passed on.
const MOST_BYTES: usize = 512 * 1024;
/// The most pictures kept.
const MOST_FILES: usize = 2_000;
/// The most the kept pictures weigh together.
const MOST_DIR_BYTES: u64 = 100 * 1024 * 1024;
/// How long the browser keeps a picture.
const KEEP: &str = "public, max-age=604800, immutable";

#[derive(Deserialize)]
pub struct LogoQuery {
    pub url: String,
}

pub struct Logos {
    http: reqwest::Client,
    dir: PathBuf,
    most_files: usize,
    most_bytes: u64,
    /// Held while the folder is counted and a picture written, so that calls arriving together
    /// cannot each find room for the last place.
    writing: tokio::sync::Mutex<()>,
}

/// The client that fetches pictures, from `builder` (which brings its resolver): no redirect is
/// followed — a picture is at the address asked for or nowhere — and twenty seconds to the last byte.
pub fn client_with(builder: reqwest::ClientBuilder) -> reqwest::Result<reqwest::Client> {
    builder.user_agent("muara-local/0.9.1").timeout(Duration::from_secs(20)).redirect(reqwest::redirect::Policy::none()).build()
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
    let mut parsed = reqwest::Url::parse(url).ok()?;
    // A query or fragment names no other picture: it is dropped before the address is hashed,
    // so no one can fill the folder with the same picture under endless names.
    parsed.set_query(None);
    parsed.set_fragment(None);
    let host = parsed.host_str()?.to_ascii_lowercase();
    let allowed = host == "coinglasscdn.com" || host.ends_with(".coinglasscdn.com");
    if parsed.scheme() != "https" || !allowed || parsed.port().is_some() {
        return None;
    }
    let ext = parsed.path().rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    let kind = kind_of(&ext)?;
    // FNV-1a over the address: one file a picture, none of the address in the name.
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
    /// `http` is a client from `client_with`: it follows no redirect.
    pub fn new(http: reqwest::Client, data_dir: PathBuf) -> Self {
        Self { http, dir: data_dir.join("logos"), most_files: MOST_FILES, most_bytes: MOST_DIR_BYTES, writing: tokio::sync::Mutex::new(()) }
    }

    /// The picture at `url`, from what is kept or fetched now; 404 where there is none to give,
    /// and 507 where it is not kept yet and the folder is full.
    pub async fn get(&self, url: &str) -> Response {
        let Some((name, kind, parsed)) = place(url) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let file = self.dir.join(&name);
        if let Ok(bytes) = tokio::fs::read(&file).await {
            return picture(bytes, kind);
        }
        // Full: no call is made to the image host for a picture there is no place for.
        if !self.has_room(0).await {
            return StatusCode::INSUFFICIENT_STORAGE.into_response();
        }
        let bytes = match self.fetch(parsed).await {
            Ok(bytes) => bytes,
            Err(status) => return status.into_response(),
        };
        if !self.keep(&file, &bytes).await {
            return StatusCode::INSUFFICIENT_STORAGE.into_response();
        }
        picture(bytes, kind)
    }

    /// The picture's bytes from `url`, as the image host gives them: a success, an image, not
    /// empty, no more than `MOST_BYTES` (counted while it is read).
    async fn fetch(&self, url: reqwest::Url) -> Result<Vec<u8>, StatusCode> {
        let up = self.http.get(url).header("Referer", "https://legend.coinglass.com/").send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        let is_image = up.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("image/"));
        if !up.status().is_success() || !is_image {
            return Err(StatusCode::NOT_FOUND);
        }
        match read_capped(up, MOST_BYTES).await {
            Ok(bytes) if !bytes.is_empty() => Ok(bytes.to_vec()),
            Ok(_) | Err(Capped::TooLarge) => Err(StatusCode::NOT_FOUND),
            Err(Capped::Broke(_)) => Err(StatusCode::BAD_GATEWAY),
        }
    }

    /// Whether the folder has room for one more picture of `extra` bytes.
    async fn has_room(&self, extra: u64) -> bool {
        let Ok(mut entries) = tokio::fs::read_dir(&self.dir).await else {
            return true; // not made yet: nothing is kept
        };
        let (mut files, mut bytes) = (0usize, 0u64);
        while let Ok(Some(entry)) = entries.next_entry().await {
            files += 1;
            bytes += entry.metadata().await.map(|m| m.len()).unwrap_or(0);
            if files >= self.most_files || bytes + extra > self.most_bytes {
                return false;
            }
        }
        true
    }

    /// Writes `bytes` to `file` if the folder still has room; whether it did.
    async fn keep(&self, file: &std::path::Path, bytes: &[u8]) -> bool {
        let _one_at_a_time = self.writing.lock().await;
        if !self.has_room(bytes.len() as u64).await {
            return false;
        }
        if tokio::fs::create_dir_all(&self.dir).await.is_ok() {
            let _ = tokio::fs::write(file, bytes).await;
        }
        true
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
    fn a_query_or_fragment_names_no_other_picture() {
        let plain = place("https://cdn.coinglasscdn.com/static/exchanges/270.png").unwrap();
        for with in [
            "https://cdn.coinglasscdn.com/static/exchanges/270.png?v=1",
            "https://cdn.coinglasscdn.com/static/exchanges/270.png?v=2&junk=abcdef",
            "https://cdn.coinglasscdn.com/static/exchanges/270.png#frag",
            "https://cdn.coinglasscdn.com/static/exchanges/270.png?a=b#frag",
        ] {
            let got = place(with).expect(with);
            assert_eq!(got.0, plain.0, "{with}: the same file as without it");
            assert_eq!(got.2.as_str(), plain.2.as_str(), "{with}: and the same address fetched");
            assert!(got.2.query().is_none() && got.2.fragment().is_none(), "{with}");
        }
    }

    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A server on this machine that answers every call with `reply`, as raw HTTP, and counts the calls.
    fn serve(reply: impl Fn() -> Vec<u8> + Send + 'static) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                counted.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(&reply());
            }
        });
        (addr, asked)
    }

    fn logos_in(name: &str) -> (Logos, PathBuf) {
        let root = std::env::temp_dir().join(format!("muara-logos-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        (Logos::new(client_with(reqwest::Client::builder()).unwrap(), root.clone()), root)
    }

    #[tokio::test]
    async fn a_picture_over_the_cap_is_refused_while_it_is_read() {
        let (logos, root) = logos_in("cap");
        // Its length is declared and too large.
        let (addr, _) = serve(|| [format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", MOST_BYTES + 1).into_bytes(), vec![b'x'; MOST_BYTES + 1]].concat());
        let url = reqwest::Url::parse(&format!("http://{addr}/a.png")).unwrap();
        assert_eq!(logos.fetch(url).await.err(), Some(StatusCode::NOT_FOUND), "declared too large");

        // No length declared: the count is what stops it.
        let big = vec![b'y'; MOST_BYTES + 1];
        let (addr, _) = serve(move || [b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n\r\n".to_vec(), big.clone()].concat());
        let url = reqwest::Url::parse(&format!("http://{addr}/a.png")).unwrap();
        assert_eq!(logos.fetch(url).await.err(), Some(StatusCode::NOT_FOUND), "no length declared");

        // A picture within the cap is passed on, and a page that is no image is not.
        let (addr, _) = serve(|| b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 3\r\nConnection: close\r\n\r\nPNG".to_vec());
        let url = reqwest::Url::parse(&format!("http://{addr}/a.png")).unwrap();
        assert_eq!(logos.fetch(url).await.ok().as_deref(), Some(&b"PNG"[..]));
        let (addr, _) = serve(|| b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 3\r\nConnection: close\r\n\r\nhtm".to_vec());
        let url = reqwest::Url::parse(&format!("http://{addr}/a.png")).unwrap();
        assert_eq!(logos.fetch(url).await.err(), Some(StatusCode::NOT_FOUND), "not an image");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed() {
        let (logos, root) = logos_in("redirect");
        let (elsewhere, reached) = serve(|| b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 3\r\nConnection: close\r\n\r\nPNG".to_vec());
        let (addr, asked) = serve(move || format!("HTTP/1.1 302 Found\r\nLocation: http://{elsewhere}/b.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes());
        let url = reqwest::Url::parse(&format!("http://{addr}/a.png")).unwrap();
        assert!(logos.fetch(url).await.is_err(), "a 3xx is no picture");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(reached.load(Ordering::SeqCst), 0, "the redirect's target was never asked");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_full_folder_refuses_a_picture_it_does_not_hold() {
        let (mut logos, root) = logos_in("full");
        logos.most_files = 2;
        let held = place("https://cdn.coinglasscdn.com/static/exchanges/1.png").unwrap().0;
        std::fs::create_dir_all(&root.join("logos")).unwrap();
        std::fs::write(root.join("logos").join(&held), b"PNG").unwrap();
        assert!(logos.has_room(0).await, "one of two places taken");
        std::fs::write(root.join("logos").join("filler.png"), b"PNG").unwrap();
        assert!(!logos.has_room(0).await, "two of two");
        // A picture not held is refused before the image host is asked (the client could not reach it: that would be a 502).
        let res = logos.get("https://cdn.coinglasscdn.com/static/exchanges/2.png").await;
        assert_eq!(res.status(), StatusCode::INSUFFICIENT_STORAGE);
        // One that is held is still served.
        let res = logos.get("https://cdn.coinglasscdn.com/static/exchanges/1.png").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(), "default-src 'none'; style-src 'unsafe-inline'; sandbox");
        // The weight is capped too.
        logos.most_files = 100;
        logos.most_bytes = 8;
        assert!(logos.has_room(2).await);
        assert!(!logos.has_room(3).await, "6 kept + 3 > 8");
        assert!(!logos.keep(&root.join("logos").join("new.png"), b"1234").await);
        assert!(!root.join("logos").join("new.png").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn each_picture_is_kept_under_a_name_of_its_own() {
        let a = place("https://cdn.coinglasscdn.com/static/exchanges/270.png").unwrap().0;
        let b = place("https://cdn.coinglasscdn.com/static/exchanges/271.png").unwrap().0;
        assert_ne!(a, b);
        assert_eq!(a, place("https://cdn.coinglasscdn.com/static/exchanges/270.png").unwrap().0);
    }
}
