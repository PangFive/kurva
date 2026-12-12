//! What the server's open doors may reach.
//!
//! The server is public (muara.live, a tunnel to the machine it runs on). Two doors take an
//! address from the page — `/proxy/http`, `/proxy/ws` and `/api/relay/rest` — and one serves
//! files from the data directory. Left open, the first reaches whatever the machine can
//! (its loopback, its LAN) and the second hands out every owner's saved work. So:
//!
//! * a call goes only to a host the page has a reason to ask for (see `DATA_HOSTS` and
//!   `dns::is_exchange_host`), over https/wss, on the default port;
//! * whatever the name turns out to be, a loopback, private, link-local, shared-address,
//!   multicast or unspecified address is never connected to (`PublicResolver`, in `dns`);
//! * a redirect is followed only to a host that would have been allowed in the first place;
//! * `/data` serves only a market's manifest and its partitions (`data_path_allowed`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{header, HeaderValue};
use axum::response::Response;
use reqwest::redirect::Policy;
use reqwest::Url;

use crate::dns::is_exchange_host;
#[cfg(test)]
use crate::relay_cache::MAX_BODY;

/// Hosts that are no exchange but that the page's own calls go to, besides
/// `dns::EXCHANGE_DOMAINS`. A name here covers its subdomains. Each is in
/// `PROXY_HOST_RE` / `ALWAYS_PROXY_HTTP_RE` in `web/src/lib/net-proxy.ts`.
pub const DATA_HOSTS: [&str; 2] = [
    // Derivatives data: `capi.` for the page's liquidation and volume-profile feeds (web/src/lib/frvp-feed.ts),
    // `wss.` for the order-book stream (web/src/lib/book-depth-stream.ts). Refuses a browser's own call.
    "coinglass.com",
    // Derivatives data the page asks for through `/proxy/http` (web/src/lib/net-proxy.ts, ALWAYS_PROXY_HTTP_RE).
    "derivativesmonkey.com",
];

/// A port that is allowed besides the scheme's own, and the hosts it is allowed on:
/// Binance's spot stream is `wss://stream.binance.com:9443/ws` (web/src/engine/streams.ts:239).
const EXTRA_PORTS: [(u16, &str); 1] = [(9443, "binance.com")];

/// Why a call was refused.
pub type Refused = &'static str;

/// Whether `host` is `domain` or a name under it, whole labels only.
fn under(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
}

/// Whether the page may be given a call to `host`.
pub fn host_allowed(host: &str) -> bool {
    is_exchange_host(host) || DATA_HOSTS.iter().any(|d| under(host, d))
}

/// Whether a call to `url` may be made: `https` (or, for a socket, `wss`), a named allowed
/// host, no credentials, and the default port. A redirect's target is held to the same.
pub fn check_url(url: &Url, socket: bool) -> Result<(), Refused> {
    let scheme = if socket { "wss" } else { "https" };
    if url.scheme() != scheme {
        return Err("only secure calls are made");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("an address with credentials is not called");
    }
    let Some(host) = url.domain() else {
        return Err("only named hosts are called");
    };
    if !host_allowed(host) {
        return Err("that host is not one the server calls");
    }
    match url.port() {
        None => Ok(()),
        Some(port) if EXTRA_PORTS.iter().any(|(p, d)| *p == port && under(host, d)) => Ok(()),
        Some(_) => Err("that port is not one the server calls"),
    }
}

/// Whether `ip` is an address on the public internet: not unspecified, loopback, private,
/// link-local, shared (CGNAT), reserved for documentation or benchmarking, multicast or
/// broadcast. An address that carries an IPv4 one inside (mapped, NAT64, 6to4) is
/// judged by that.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                   // 0.0.0.0/8, "this network"
        || a == 10                             // private
        || (a == 100 && (64..=127).contains(&b)) // 100.64.0.0/10, carrier-grade NAT
        || a == 127                            // loopback
        || (a == 169 && b == 254)              // link-local
        || (a == 172 && (16..=31).contains(&b)) // private
        || (a == 192 && b == 0 && c == 0)      // 192.0.0.0/24, protocol assignments
        || (a == 192 && b == 0 && c == 2)      // documentation
        || (a == 192 && b == 168)              // private
        || (a == 198 && (b == 18 || b == 19))  // benchmarking
        || (a == 198 && b == 51 && c == 100)   // documentation
        || (a == 203 && b == 0 && c == 113)    // documentation
        || a >= 224) // multicast, reserved, broadcast
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let s = ip.segments();
    // ::/96 (v4-compatible, and :: and ::1 with it) and 64:ff9b::/96 (NAT64) carry an IPv4 address.
    if s[..6] == [0, 0, 0, 0, 0, 0] || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return public_v4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8));
    }
    // 2002::/16 (6to4) carries one in its second and third groups.
    if s[0] == 0x2002 {
        return public_v4(Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8));
    }
    !((s[0] & 0xff00) == 0xff00                  // ff00::/8, multicast
        || (s[0] & 0xfe00) == 0xfc00             // fc00::/7, unique local
        || (s[0] & 0xffc0) == 0xfe80             // fe80::/10, link-local
        || (s[0] & 0xffc0) == 0xfec0             // fec0::/10, site-local (deprecated)
        || (s[0] == 0x2001 && s[1] == 0x0db8)    // documentation
        || (s[0] == 0x2001 && s[1] == 0)         // Teredo
        || (s[0] == 0x0100 && s[1..4] == [0, 0, 0])) // 100::/64, discard-only
}

/// How many redirects are followed, at most.
const MOST_REDIRECTS: usize = 5;

/// The redirect rule of a call made for a page: only to where a call could have gone.
/// A refused redirect is an error, not the 3xx itself, which a page would follow.
fn redirects() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() >= MOST_REDIRECTS {
            attempt.error("too many redirects")
        } else if let Err(why) = check_url(attempt.url(), false) {
            attempt.error(why)
        } else {
            attempt.follow()
        }
    })
}

/// A client for calls made for a page, from `builder` (which brings its resolver): the
/// redirect rule above, and twenty seconds to the last byte.
pub fn client_with(builder: reqwest::ClientBuilder) -> reqwest::Result<reqwest::Client> {
    builder.user_agent("muara-local/0.9.1").timeout(Duration::from_secs(20)).redirect(redirects()).build()
}

/// Whether a socket to `host` is one whose address is banned for sending more than five
/// messages a second (Binance's): what a page sends up it is paced.
pub fn paced_host(host: &str) -> bool {
    under(host, "binance.com") || under(host, "binance.vision")
}

/// What an answer passed on for a page may not do on this origin: run anything. A page that
/// opened the address itself would get a sandboxed, scriptless document, and one an upstream
/// calls HTML (or SVG or XML, which can carry script too) is a download, not a page.
pub const PASSED_ON_POLICY: &str = "sandbox; default-src 'none'";

/// Whether a browser would render `content_type` as a document that can run script.
fn is_document_type(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(kind.as_str(), "text/html" | "application/xhtml+xml" | "image/svg+xml" | "text/xml" | "application/xml") || kind.ends_with("+xml")
}

/// The headers every answer passed on from another host carries: the policy above, no sniffing,
/// and, for a type a browser would render as a document, `attachment`. The page's own calls read
/// JSON and bytes with `fetch`, which none of this touches.
pub fn harden(res: &mut Response) {
    let document = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(is_document_type);
    let h = res.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(PASSED_ON_POLICY));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if document {
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    }
}

/// What `read_capped` gave up on.
pub enum Capped {
    TooLarge,
    Broke(String),
}

/// `up`'s body, if it is no more than `max` bytes. It is counted as it arrives (after
/// any decompression), so an answer of any size never sits in memory.
pub async fn read_capped(mut up: reqwest::Response, max: usize) -> Result<Bytes, Capped> {
    if up.content_length().is_some_and(|n| n > max as u64) {
        return Err(Capped::TooLarge);
    }
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = up.chunk().await.map_err(|e| Capped::Broke(e.to_string()))? {
        if body.len() + chunk.len() > max {
            return Err(Capped::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(body))
}

/// Whether `path` — the part after `/data`, no query — is a file the page reads:
/// `/<venue>/<SYMBOL>/manifest.json` or `/<venue>/<SYMBOL>/<base>/<period>.tdc.gz`
/// (`web/src/engine/history.ts:344,352`). Every part is made of letters, digits, `_`, `.`
/// and `-`, and none starts with a dot, so nothing climbs out and no dotfile is named.
pub fn data_path_allowed(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else { return false };
    let part = |s: &str| !s.is_empty() && !s.starts_with('.') && !s.contains("..") && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    let parts: Vec<&str> = rest.split('/').collect();
    match parts[..] {
        // `rec/<venue>/<SYMBOL>/index.json`: what the recorder holds for a pair
        // (`docs/recorder-api.md`).
        ["rec", venue, symbol, "index.json"] => part(venue) && part(symbol),
        ["rec", venue, symbol, kind, file] => part(venue) && part(symbol) && matches!(kind, "book" | "trades" | "orders") && file.strip_suffix(".tdc.gz").is_some_and(day_part),
        [venue, symbol, "manifest.json"] => part(venue) && part(symbol),
        [venue, symbol, base, file] => part(venue) && part(symbol) && part(base) && file.strip_suffix(".tdc.gz").is_some_and(part),
        _ => false,
    }
}

/// A day file's name: exactly `YYYY-MM-DD`.
fn day_part(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes.iter().enumerate().all(|(i, b)| if i == 4 || i == 7 { true } else { b.is_ascii_digit() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn an_exchange_or_data_host_passes_the_guard() {
        for ok in [
            "https://fapi.binance.com/fapi/v1/klines?symbol=BTCUSDT",
            "https://api.hyperliquid.xyz/info",
            "https://capi.coinglass.com/api/x",
            "https://derivativesmonkey.com/a",
            "https://api.prod.nado.xyz/archive/v1",
            "https://stream.binance.com:9443/ws",
        ] {
            assert_eq!(check_url(&url(ok), false), Ok(()), "{ok}");
        }
        assert_eq!(check_url(&url("wss://stream.binance.com:9443/ws"), true), Ok(()));
        assert_eq!(check_url(&url("wss://wss.coinglass.com/"), true), Ok(()));
    }

    #[test]
    fn loopback_private_and_unlisted_hosts_are_refused() {
        for refused in [
            "http://127.0.0.1:3306/",
            "https://127.0.0.1/",
            "https://10.0.0.1/",
            "https://[::1]/",
            "https://localhost/",
            "https://example.com/",
            "https://binance.com.evil.example/",
            "https://notbinance.com/",
            "https://api.binance.com@evil.example/",
            "https://user:pw@api.binance.com/",
            "https://api.binance.com:8443/",
            "https://api.bybit.com:9443/",
            "http://api.binance.com/",
            "https://api.binance.com./",
        ] {
            assert!(check_url(&url(refused), false).is_err(), "{refused}");
        }
        for refused in ["ws://stream.binance.com/ws", "wss://127.0.0.1/ws", "wss://evil.example/ws", "https://api.binance.com/"] {
            assert!(check_url(&url(refused), true).is_err(), "{refused}");
        }
    }

    #[test]
    fn only_public_addresses_are_connected_to() {
        for private in [
            "0.0.0.0", "10.1.2.3", "100.64.0.1", "100.127.255.255", "127.0.0.1", "169.254.169.254", "172.16.0.1", "172.31.255.255",
            "192.0.0.1", "192.168.1.110", "198.18.0.1", "224.0.0.1", "239.255.255.255", "240.0.0.1", "255.255.255.255",
            "::", "::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1", "64:ff9b::7f00:1", "2002:7f00:1::1", "fe80::1", "fec0::1", "fc00::1", "fd12:3456::1",
            "ff02::1", "2001:db8::1",
        ] {
            assert!(!is_public_ip(ip(private)), "{private}");
        }
        for public in ["1.1.1.1", "8.8.8.8", "100.63.255.255", "100.128.0.1", "172.15.0.1", "172.32.0.1", "13.114.0.1", "2606:4700::1111", "::ffff:8.8.8.8", "2002:0808:0808::1"] {
            assert!(is_public_ip(ip(public)), "{public}");
        }
    }

    #[test]
    fn only_binance_sockets_are_paced() {
        for paced in ["stream.binance.com", "fstream.binance.com", "binance.com", "data-stream.binance.vision"] {
            assert!(paced_host(paced), "{paced}");
        }
        for free in ["stream.bybit.com", "ws.okx.com", "notbinance.com", "binance.com.evil.example", "wss.coinglass.com"] {
            assert!(!paced_host(free), "{free}");
        }
    }

    #[test]
    fn a_document_type_is_a_download_and_every_answer_is_sandboxed() {
        for (ct, document) in [
            ("text/html", true),
            ("text/html; charset=utf-8", true),
            ("TEXT/HTML", true),
            ("application/xhtml+xml", true),
            ("image/svg+xml", true),
            ("application/xml", true),
            ("application/atom+xml", true),
            ("application/json", false),
            ("application/octet-stream", false),
            ("text/plain", false),
        ] {
            let mut res = Response::new(axum::body::Body::empty());
            res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
            harden(&mut res);
            let h = res.headers();
            assert_eq!(h.get(header::CONTENT_SECURITY_POLICY).unwrap(), PASSED_ON_POLICY, "{ct}");
            assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff", "{ct}");
            assert_eq!(h.get(header::CONTENT_DISPOSITION).is_some_and(|v| v == "attachment"), document, "{ct}");
        }
    }

    #[test]
    fn only_a_markets_manifest_and_partitions_are_served() {
        for ok in [
            "/binance-perp/BTCUSDT/manifest.json",
            "/okx-perp/BTC-USDT-SWAP/manifest.json",
            "/kraken-perp/PF_XBTUSD/1m/2026-09.tdc.gz",
            "/binance-perp/BTCUSDT/1h/2026.tdc.gz",
            "/binance-spot/ETHUSDT/1m/2026-09-12.tdc.gz",
        ] {
            assert!(data_path_allowed(ok), "{ok}");
        }
        for refused in [
            "/muara-store.json",
            "/tradoor-store.json",
            "/",
            "",
            "/logos/abc.png",
            "/../x",
            "/binance-perp/../muara-store.json",
            "/binance-perp/BTCUSDT/../../muara-store.json",
            "/binance-perp/BTCUSDT/manifest.json/",
            "/binance-perp/BTCUSDT/manifest.json/x",
            "/binance-perp/BTCUSDT/1m/manifest.json",
            "/binance-perp/BTCUSDT/1m/2026.tdc",
            "/binance-perp/BTCUSDT/1m/.tdc.gz",
            "/binance-perp/BTCUSDT/1m/..tdc.gz",
            "/.hidden/BTCUSDT/manifest.json",
            "/binance-perp/.env/manifest.json",
            "/binance-perp/BTCUSDT/1m/%2e%2e%2f.tdc.gz",
            "/binance-perp/BTC USDT/manifest.json",
            "/binance-perp/BTCUSDT/1m/a/2026.tdc.gz",
            "/binance-perp//manifest.json",
            "//BTCUSDT/manifest.json",
        ] {
            assert!(!data_path_allowed(refused), "{refused}");
        }
    }

    /// A server that answers every call with `reply`, as raw HTTP, and counts the calls.
    fn serve(reply: impl Fn(u16) -> Vec<u8> + Send + 'static) -> (std::net::SocketAddr, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(&reply(addr.port()));
            }
        });
        (addr, asked)
    }

    fn redirect_to(location: String) -> Vec<u8> {
        format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
    }

    /// The guarded client, made to reach the listed name `api.binance.com` at `addr`.
    fn client_for(addr: std::net::SocketAddr) -> reqwest::Client {
        client_with(reqwest::Client::builder().resolve_to_addrs("api.binance.com", &[addr])).unwrap()
    }

    #[tokio::test]
    async fn a_redirect_to_an_unlisted_host_is_refused() {
        for target in ["https://evil.example/x", "http://127.0.0.1:3306/", "https://10.0.0.1/", "http://api.binance.com/plain"] {
            let location = target.to_string();
            let (addr, asked) = serve(move |_| redirect_to(location.clone()));
            let res = client_for(addr).get(format!("http://api.binance.com:{}/start", addr.port())).send().await;
            let err = res.expect_err(target);
            assert!(err.is_redirect(), "{target}: {err}");
            assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "{target}: the target was never asked");
        }
    }

    #[tokio::test]
    async fn an_answer_over_the_cap_is_refused_while_it_is_read() {
        let big = vec![b'x'; MAX_BODY + 1];
        let big_reply = move |_| [format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", big.len()).into_bytes(), big.clone()].concat();
        let (addr, _) = serve(big_reply);
        let up = reqwest::Client::new().get(format!("http://{addr}/")).send().await.unwrap();
        assert!(matches!(read_capped(up, MAX_BODY).await, Err(Capped::TooLarge)), "its length is declared and too large");

        // No length declared: the count is what stops it.
        let chunked = move |_| {
            let mut out = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
            let chunk = vec![b'y'; 1024 * 1024];
            for _ in 0..(MAX_BODY / chunk.len() + 1) {
                out.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                out.extend_from_slice(&chunk);
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(b"0\r\n\r\n");
            out
        };
        let (addr, _) = serve(chunked);
        let up = reqwest::Client::new().get(format!("http://{addr}/")).send().await.unwrap();
        assert!(matches!(read_capped(up, MAX_BODY).await, Err(Capped::TooLarge)), "no length declared");

        let (addr, _) = serve(|_| b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec());
        let up = reqwest::Client::new().get(format!("http://{addr}/")).send().await.unwrap();
        assert_eq!(read_capped(up, MAX_BODY).await.ok().as_deref(), Some(&b"ok"[..]));
    }
}
