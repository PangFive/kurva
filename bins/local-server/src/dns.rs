//! Name lookups that get past ISP blocklists.
//!
//! Some networks answer the exchanges' names with a block page — Indonesia's
//! list covers Binance and Bybit — while the exchanges themselves answer fine:
//! only the lookup lies. Exchange names are therefore looked up over HTTPS at
//! Cloudflare, then Google, reached by address so no local resolver is asked.
//! Every other name goes to the system as usual.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::guard;

/// Names under these are looked up over HTTPS.
const EXCHANGE_DOMAINS: [&str; 28] = [
    "binance.com",
    "binance.vision",
    "bybit.com",
    "okx.com",
    "bitget.com",
    "hyperliquid.xyz",
    "kraken.com",
    "elliot.ai",
    "deribit.com",
    "gateio.ws",
    "hbdm.com",
    "bitfinex.com",
    "asterdex.com",
    "huobi.pro",
    "coinbase.com",
    "bitstamp.net",
    "bingx.com",
    "blofin.com",
    "bitunix.com",
    "upbit.com",
    "bithumb.com",
    "kucoin.com",
    "crypto.com",
    "hashkey.com",
    "mexc.com",
    "orderly.org",
    "nado.xyz",
    "poloniex.com",
];
/// A stream address that starts with this is a token call to make first: KuCoin's sockets
/// are reached only through an address and token its API hands out.
pub const BULLET: &str = "bullet:";
/// DNS-over-HTTPS endpoints, by address: asking a resolver for their names would defeat the point.
const ENDPOINTS: [&str; 2] = ["https://1.1.1.1/dns-query", "https://8.8.8.8/resolve"];

pub fn is_exchange_host(host: &str) -> bool {
    EXCHANGE_DOMAINS.iter().any(|d| host == *d || host.strip_suffix(d).is_some_and(|rest| rest.ends_with('.')))
}

pub struct Doh {
    http: reqwest::Client,
    cache: Mutex<HashMap<String, (Vec<IpAddr>, Instant)>>,
}

impl Doh {
    pub fn new() -> anyhow::Result<Arc<Self>> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(5)).build()?;
        Ok(Arc::new(Self { http, cache: Mutex::new(HashMap::new()) }))
    }

    /// `host`'s addresses: over HTTPS for an exchange, from the system otherwise.
    pub async fn lookup(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        if host.parse::<IpAddr>().is_ok() || !is_exchange_host(host) {
            return system(host).await;
        }
        if let Some(ips) = self.cache.lock().ok().and_then(|c| c.get(host).filter(|(_, until)| *until > Instant::now()).map(|(ips, _)| ips.clone())) {
            return Ok(ips);
        }
        for endpoint in ENDPOINTS {
            let Ok(url) = reqwest::Url::parse_with_params(endpoint, &[("name", host), ("type", "A")]) else { continue };
            let Ok(res) = self.http.get(url).header("accept", "application/dns-json").send().await else { continue };
            let Ok(bytes) = res.bytes().await else { continue };
            let Ok(body) = serde_json::from_slice::<Value>(&bytes) else { continue };
            let answers = body["Answer"].as_array().cloned().unwrap_or_default();
            let ips: Vec<IpAddr> = answers.iter().filter(|a| a["type"] == 1).filter_map(|a| a["data"].as_str()?.parse().ok()).collect();
            if ips.is_empty() {
                continue;
            }
            let ttl = answers.iter().filter_map(|a| a["TTL"].as_u64()).min().unwrap_or(60).clamp(30, 600);
            if let Ok(mut cache) = self.cache.lock() {
                cache.insert(host.to_string(), (ips.clone(), Instant::now() + Duration::from_secs(ttl)));
            }
            return Ok(ips);
        }
        // Both endpoints unreachable: the system's answer is still better than none.
        system(host).await
    }

    /// A reqwest resolver that looks names up this way.
    pub fn resolver(self: &Arc<Self>) -> Arc<Resolver> {
        Arc::new(Resolver(self.clone()))
    }

    /// The same, but it gives back only public addresses (`guard::is_public_ip`): for the
    /// client that makes calls for a page, so that a name can never lead to the machine itself
    /// or its network. A name with none is an error.
    pub fn public_resolver(self: &Arc<Self>) -> Arc<PublicResolver> {
        Arc::new(PublicResolver(self.clone()))
    }

    /// A WebSocket to `url`, its host looked up this way. A `bullet:` address is
    /// asked for the socket's own first.
    pub async fn connect_ws(&self, url: &str) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
        self.connect_ws_with_origin(url, None).await
    }

    /// A WebSocket to `url` with an optional `Origin` header (needed by feeds
    /// such as TradingView that enforce a browser origin during the handshake).
    pub async fn connect_ws_with_origin(
        &self,
        url: &str,
        origin: Option<&str>,
    ) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
        self.connect_ws_inner(url, origin, false).await
    }

    /// A WebSocket to `url` for a page's call: only a public address is connected to, whatever
    /// the name turns out to be, and `bullet:` is not taken. The caller has held `url` to
    /// `guard::check_url`.
    pub async fn connect_ws_public(&self, url: &str) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
        self.connect_ws_inner(url, None, true).await
    }

    async fn connect_ws_inner(
        &self,
        url: &str,
        origin: Option<&str>,
        public_only: bool,
    ) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::http::HeaderValue;

        if public_only && url.starts_with(BULLET) {
            anyhow::bail!("a page may not ask for a bullet call");
        }
        let address;
        let url = match url.strip_prefix(BULLET) {
            Some(bullet) => {
                address = self.socket_address(bullet).await?;
                address.as_str()
            }
            None => url,
        };
        let uri: Uri = url.parse()?;
        let host = uri.host().ok_or_else(|| anyhow::anyhow!("{url} has no host"))?;
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("wss") { 443 } else { 80 });
        let mut ips = self.lookup(host).await.map_err(|e| anyhow::anyhow!("looking up {host}: {e}"))?;
        if public_only {
            ips.retain(|ip| guard::is_public_ip(*ip));
        }
        let mut last = None;
        for ip in ips {
            match tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(SocketAddr::new(ip, port))).await {
                Ok(Ok(stream)) => {
                    let mut req = url.into_client_request()?;
                    if let Some(orig) = origin {
                        req.headers_mut().insert("Origin", HeaderValue::from_str(orig)?);
                        req.headers_mut().insert(
                            "User-Agent",
                            HeaderValue::from_static(
                                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36",
                            ),
                        );
                    }
                    let (ws, _) = tokio_tungstenite::client_async_tls_with_config(req, stream, None, None).await?;
                    return Ok(ws);
                }
                Ok(Err(e)) => last = Some(e.to_string()),
                Err(_) => last = Some(format!("connecting to {ip} timed out")),
            }
        }
        anyhow::bail!("could not reach {host}: {}", last.unwrap_or_else(|| "no addresses".into()))
    }
}

impl Doh {
    /// KuCoin's socket address and token, from a POST to `bullet`.
    async fn socket_address(&self, bullet: &str) -> anyhow::Result<String> {
        let parsed = reqwest::Url::parse(bullet)?;
        let host = parsed.host_str().ok_or_else(|| anyhow::anyhow!("{bullet} has no host"))?;
        if !is_exchange_host(host) {
            anyhow::bail!("{host} is no exchange");
        }
        let ips = self.lookup(host).await.map_err(|e| anyhow::anyhow!("looking up {host}: {e}"))?;
        let addrs: Vec<SocketAddr> = ips.into_iter().map(|ip| SocketAddr::new(ip, 443)).collect();
        let res = bullet_client(host, &addrs)?.post(parsed).send().await?;
        if !res.status().is_success() {
            anyhow::bail!("{bullet} answered {}", res.status());
        }
        checked_socket(&res.text().await?).ok_or_else(|| anyhow::anyhow!("no exchange socket address in {bullet}'s answer"))
    }
}

/// The client for a `bullet:` call: it follows no redirect, so the host asked cannot send the
/// call on to another, and it reaches `host` at `addrs`.
fn bullet_client(host: &str, addrs: &[SocketAddr]) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, addrs)
        .build()
}

/// The socket address in a `bullet:` answer, if it is a secure address on an exchange's own host.
fn checked_socket(answer: &str) -> Option<String> {
    let address = muara_venues::kucoin::socket_address(answer)?;
    let url = reqwest::Url::parse(&address).ok()?;
    (url.scheme() == "wss" && url.host_str().is_some_and(is_exchange_host)).then_some(address)
}

async fn system(host: &str) -> Result<Vec<IpAddr>, String> {
    tokio::net::lookup_host((host, 0)).await.map(|addrs| addrs.map(|a| a.ip()).collect()).map_err(|e| e.to_string())
}

pub struct Resolver(Arc<Doh>);

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let doh = self.0.clone();
        let host = name.as_str().to_string();
        Box::pin(async move {
            let ips = doh.lookup(&host).await.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            Ok(Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0))) as Addrs)
        })
    }
}

pub struct PublicResolver(Arc<Doh>);

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let doh = self.0.clone();
        let host = name.as_str().to_string();
        Box::pin(async move {
            let ips = doh.lookup(&host).await.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let public: Vec<IpAddr> = ips.into_iter().filter(|ip| guard::is_public_ip(*ip)).collect();
            if public.is_empty() {
                return Err(format!("{host} has no public address").into());
            }
            Ok(Box::new(public.into_iter().map(|ip| SocketAddr::new(ip, 0))) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_public_resolver_refuses_a_name_that_leads_home() {
        // `localhost` is looked up by the system and answers loopback only.
        let resolver = Doh::new().unwrap().public_resolver();
        let err = resolver.resolve("localhost".parse().unwrap()).await.err().expect("no public address");
        assert!(err.to_string().contains("no public address"), "{err}");
    }

    #[tokio::test]
    async fn a_page_s_socket_never_connects_to_this_machine() {
        let doh = Doh::new().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let err = doh.connect_ws_public(&format!("ws://localhost:{port}/")).await.err().expect("refused");
        assert!(err.to_string().contains("could not reach"), "{err}");
        assert!(listener.set_nonblocking(true).is_ok());
        assert!(listener.accept().is_err(), "nothing connected to the local listener");
        let err = doh.connect_ws_public("bullet:https://api.kucoin.com/x").await.err().expect("refused");
        assert!(err.to_string().contains("bullet"), "{err}");
    }

    #[test]
    fn only_exchange_names_go_over_https() {
        assert!(is_exchange_host("fapi.binance.com") && is_exchange_host("data-api.binance.vision") && is_exchange_host("stream.bybit.com") && is_exchange_host("bybit.com"));
        assert!(!is_exchange_host("notbinance.com"), "a suffix must be a whole label");
        assert!(!is_exchange_host("github.com") && !is_exchange_host("localhost"));
    }

    #[test]
    fn the_new_exchanges_names_go_over_https() {
        for host in ["fapi.bitunix.com", "api.upbit.com", "ws-api.bithumb.com", "api-futures.kucoin.com", "stream.crypto.com", "stream-glb.hashkey.com", "contract.mexc.com", "api.orderly.org", "api.prod.nado.xyz", "ws.poloniex.com"] {
            assert!(is_exchange_host(host), "{host}");
        }
        assert!(!is_exchange_host("notkucoin.com"));
    }

    #[test]
    fn a_bullet_answer_must_name_an_exchange_socket() {
        let answer = |endpoint: &str| format!(r#"{{"code":"200000","data":{{"token":"t0k","instanceServers":[{{"endpoint":"{endpoint}"}}]}}}}"#);
        assert_eq!(
            checked_socket(&answer("wss://ws-api-spot.kucoin.com/")).as_deref(),
            Some("wss://ws-api-spot.kucoin.com/?token=t0k&connectId=muara")
        );
        assert!(checked_socket(&answer("wss://evil.example/")).is_none(), "another host");
        assert!(checked_socket(&answer("wss://kucoin.com.evil.example/")).is_none(), "a lookalike host");
        assert!(checked_socket(&answer("ws://ws-api-spot.kucoin.com/")).is_none(), "not secure");
        assert!(checked_socket("not json").is_none());
    }

    #[tokio::test]
    async fn the_bullet_client_refuses_a_redirect() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let reply = format!("HTTP/1.1 302 Found\r\nLocation: http://{addr}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        let client = bullet_client("127.0.0.1", &[addr]).unwrap();
        let res = client.post(format!("http://{addr}/api/v1/bullet-public")).send().await.unwrap();
        assert_eq!(res.status(), reqwest::StatusCode::FOUND, "the redirect is the answer, not followed");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "the second address was never asked");
    }
}
