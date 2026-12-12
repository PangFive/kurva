mod admin;
mod catalog;
mod feeds;
mod dns;
mod gex;
mod guard;
mod idx;
mod liquidations;
mod logos;
mod recorder;
mod recorder_engine;
mod relay_cache;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::ws::{Message as ClientMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as UpstreamMsg;
use tower_http::services::{ServeDir, ServeFile};
use muara_venues::binance;

use crate::catalog::Catalog;
use crate::feeds::{
    FeedKlineQuery, FeedLiqHeatQuery, FeedObHeatQuery, FeedOrderFlowQuery, FeedClient, LargeTradesQuery, MarketDerivedQuery, MarketListQuery,
};
use crate::dns::Doh;
use crate::gex::{GexQuery, GexStore};
use crate::liquidations::LiquidationStore;
use crate::relay_cache::{Kept, Pace, Relay, MAX_BODY, MAX_UP_MESSAGE};

#[derive(Parser)]
#[command(about = "Muara local standalone server with DoH exchange proxy")]
struct Cli {
    #[arg(long, env = "HOST", default_value = "127.0.0.1")]
    host: std::net::IpAddr,
    #[arg(long, env = "PORT", default_value = "3456")]
    port: u16,
    #[arg(long, env = "MUARA_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,
    #[arg(long, env = "MUARA_WEB_DIR", default_value = "./web/dist")]
    web_dir: PathBuf,
    /// The password Settings → Admin signs in with; empty turns the admin off.
    #[arg(long, env = "MUARA_ADMIN_PASSWORD", default_value = "")]
    admin_password: String,
    /// Bytes of recordings allowed before recording pauses.
    #[arg(long, env = "MUARA_RECORD_MAX_BYTES", default_value_t = 67_108_864)]
    record_max_bytes: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct StoreData {
    next_id: i64,
    workspaces: HashMap<String, HashMap<String, StoredWorkspace>>,
    drawings: HashMap<String, Vec<Value>>,
    alerts: HashMap<String, Vec<Value>>,
    alert_log: HashMap<String, Vec<Value>>,
    scripts: HashMap<String, Vec<Value>>,
    favourites: HashMap<String, Vec<String>>,
    journal: HashMap<String, Vec<Value>>,
    reviews: HashMap<String, HashMap<String, Value>>,
    training: HashMap<String, TrainingAccount>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredWorkspace {
    name: String,
    doc: Value,
    version: i32,
    updated_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
struct TrainingAccount {
    run: i64,
    wallet: f64,
    started_at: i64,
    start: f64,
    leverage: HashMap<String, i64>,
    positions: Vec<Value>,
    orders: Vec<Value>,
    trades: Vec<Value>,
}

impl Default for TrainingAccount {
    fn default() -> Self {
        let mut leverage = HashMap::new();
        leverage.insert("BTCUSDT".into(), 20);
        leverage.insert("ETHUSDT".into(), 20);
        leverage.insert("SOLUSDT".into(), 20);
        Self {
            run: 1,
            wallet: 100_000.0,
            started_at: now_ms(),
            start: 100_000.0,
            leverage,
            positions: Vec::new(),
            orders: Vec::new(),
            trades: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct AppState {
    doh: Arc<Doh>,
    http: reqwest::Client,
    /// The client for calls a page asks for (`/proxy/http`, `/api/relay/rest`): public addresses only, guarded redirects.
    proxy_http: reqwest::Client,
    catalog: Arc<Catalog>,
    liq: Arc<LiquidationStore>,
    logos: Arc<logos::Logos>,
    gex: Arc<GexStore>,
    feeds: Arc<FeedClient>,
    idx: Arc<idx::IdxFeed>,
    relay: Arc<Relay>,
    admin: Arc<admin::Admin>,
    recorder: Arc<recorder::Recorder>,
    store_path: PathBuf,
    store: Arc<Mutex<StoreData>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn owner_id(headers: &HeaderMap) -> String {
    headers
        .get("x-muara-owner")
        .or_else(|| headers.get("x-tradoor-owner"))
        .and_then(|v| v.to_str().ok())
        .filter(|s| (4..=128).contains(&s.len()))
        .unwrap_or("local-default-owner")
        .to_string()
}

fn load_store(path: &PathBuf) -> StoreData {
    if let Ok(bytes) = std::fs::read(path) {
        if let Ok(mut s) = serde_json::from_slice::<StoreData>(&bytes) {
            if s.next_id <= 0 {
                s.next_id = 1;
            }
            return s;
        }
    }
    StoreData {
        next_id: 1,
        ..Default::default()
    }
}

async fn persist_store(state: &AppState) {
    let data = state.store.lock().await.clone();
    if let Some(dir) = state.store_path.parent() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&data) {
        let _ = tokio::fs::write(&state.store_path, bytes).await;
    }
}

fn alloc_id(s: &mut StoreData) -> i64 {
    let id = s.next_id.max(1);
    s.next_id = id + 1;
    id
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    let cli = Cli::parse();

    let doh = Doh::new()?;
    let http = reqwest::Client::builder()
        .dns_resolver(doh.resolver())
        .user_agent("muara-local/0.9.1")
        .timeout(Duration::from_secs(20))
        .build()?;
    let page_http = guard::client_with(reqwest::Client::builder().dns_resolver(doh.public_resolver()))?;

    let catalog = Arc::new(Catalog::new(binance::SPOT_REST.to_string(), &doh)?);
    catalog.keep_fresh();

    let liq = LiquidationStore::new(http.clone(), Arc::clone(&doh));
    liq.keep_live();
    let logos = Arc::new(logos::Logos::new(http.clone(), cli.data_dir.clone()));
    let gex = Arc::new(GexStore::new(http.clone()));
    let feeds = Arc::new(FeedClient::new(http.clone()));
    let idx = idx::IdxFeed::start(Arc::clone(&doh));
    let relay = Relay::new(&doh)?;

    let store_path = cli.data_dir.join("muara-store.json");
    let legacy_store = cli.data_dir.join("tradoor-store.json");
    let initial_store = if store_path.exists() {
        load_store(&store_path)
    } else if legacy_store.exists() {
        load_store(&legacy_store)
    } else {
        StoreData::default()
    };
    let store = Arc::new(Mutex::new(initial_store));

    let recorder = recorder::Recorder::load(&cli.data_dir, cli.record_max_bytes);
    recorder.set_doh(Arc::clone(&doh));
    recorder.keep_pruning();
    let admin = admin::Admin::new(Some(cli.admin_password.clone()));
    let config = recorder.config().await;
    if config.pairs.iter().any(|p| !p.kinds.is_empty()) {
        if let Err(why) = recorder.save(config).await {
            tracing::warn!(why = %why, "the saved recording config was refused");
        }
    }

    let state = AppState {
        doh,
        http,
        proxy_http: page_http,
        catalog,
        liq,
        logos,
        gex,
        feeds,
        idx,
        relay,
        admin,
        recorder,
        store_path,
        store,
    };

    let api = Router::new()
        .route("/health", get(health))
        .route("/presence", post(|| async { Json(json!({ "online": 1 })) }))
        .route("/announcement", get(|| async { Json(json!({ "announcement": null })) }))
        .route("/messenger", get(|| async { Json(json!({ "messages": [], "gone": [], "online": 1 })) }).post(messenger_noop))
        .route("/catalog", get(catalog_wire))
        .route("/markets", get(markets))
        .route("/history", get(|| async { Json(json!({ "markets": [] })) }))
        .route("/econ", get(|| async { Json(json!({ "events": [], "pending": 0 })) }))
        .route("/account", get(|| async { Json(json!({ "telegram": false, "bot": null, "account": { "name": "Local Trader", "since": 1700000000000i64, "devices": 1, "username": "local" } })) }))
        .route("/account/favourites", get(fav_list))
        .route("/account/favourites/{kind}", put(fav_add).delete(fav_remove))
        .route("/telegram", get(|| async { Json(json!({ "enabled": false, "bot": null, "chats": [] })) }))
        .route("/workspaces", get(ws_list))
        .route("/workspaces/{id}", get(ws_get).put(ws_put).delete(ws_delete))
        .route("/drawings", get(drawings_list).post(drawings_create).delete(drawings_clear))
        .route("/drawings/{id}", delete(drawings_delete).patch(drawings_patch))
        .route("/alerts", get(alerts_list).post(alerts_create).delete(alerts_clear))
        .route("/alerts/restart", post(alerts_restart))
        .route("/alerts/log", delete(alerts_clear_log))
        .route("/alerts/{id}", delete(alerts_delete).patch(alerts_patch))
        .route("/scripts", get(scripts_list).post(scripts_create))
        .route("/scripts/{id}", put(scripts_update).delete(scripts_delete))
        .route("/community", get(community_list))
        .route("/community/{id}", get(community_one))
        .route("/journal", get(journal_list).post(journal_create))
        .route("/journal/sync", post(|| async { Json(json!({ "ok": true })) }))
        .route("/journal/reviews", get(reviews_list))
        .route("/journal/reviews/{week}", put(reviews_put))
        .route("/journal/{id}", axum::routing::patch(journal_patch).delete(journal_delete))
        .route("/training", get(training_state))
        .route("/training/orders", post(training_order))
        .route("/training/orders/{id}", delete(training_cancel))
        .route("/training/positions/{symbol}/close", post(training_close))
        .route("/training/positions/{symbol}/reverse", post(training_reverse))
        .route("/training/positions/{symbol}", axum::routing::patch(training_exits))
        .route("/training/leverage/{symbol}", put(training_leverage))
        .route("/training/reset", post(training_reset))
        .route("/training/trades", get(training_trades))
        .route("/open-interest", get(open_interest))
        .route("/liquidations/{ticker}", get(liquidations))
        .route("/gex", get(gex_levels))
        .route("/feeds/kline", get(feed_kline))
        .route("/feeds/liq-heatmap", get(feed_liq_heatmap))
        .route("/feeds/liquidity-heatmap", get(feed_liquidity_heatmap))
        .route("/feeds/orderflow", get(feed_orderflow))
        .route("/feeds/market-list", get(feed_market_list))
        .route("/feeds/large-trades", get(|State(state): State<AppState>, Query(q): Query<LargeTradesQuery>| async move { Json(state.feeds.large_trades(q).await) }))
        .route("/feeds/market-derived", get(feed_market_derived))
        .route("/logo", get(|State(state): State<AppState>, Query(q): Query<logos::LogoQuery>| async move { state.logos.get(&q.url).await }))
        .route("/feeds/market-exchanges", get(|State(state): State<AppState>| async move { Json(state.feeds.market_exchanges().await) }))
        .route("/flow", get(|| async { Json(json!({ "watching": false, "markets": [], "events": [] })) }))
        .route("/flow/minutes", get(|| async { Json(json!({ "market": "", "thresholdUsd": 100000, "minutes": [] })) }))
        .route("/signals", get(|| async { Json(json!({ "scannedAt": null, "bar": null, "markets": 0, "nextAt": 0, "timeframe": "4h", "notify": false, "notifyTouch": false, "notifyLimits": false, "telegram": false, "linked": false, "signals": [], "ended": [], "touches": [], "endedTouches": [] })) }))
        .route("/signals/stats", get(|| async { Json(json!({ "version": 1, "windowBars": 24, "backtest": null, "live": { "since": null, "open": 0, "groups": [] }, "higher": { "since": null, "open": 0, "groups": [] }, "limits": { "since": 0, "open": 0, "groups": [] }, "recent": [], "touches": { "replayed": [], "live": { "since": null, "open": 0, "groups": [] }, "recent": [] } })) }))
        .route("/footprint/markets", get(|| async { Json(json!({ "markets": [], "keptDays": 0 })) }))
        .route("/index/latest", get(|| async { Json(json!({ "indices": [] })) }))
        .route("/index/candles", get(|| async { Json(json!({ "candles": [] })) }))
        .route("/idx/candles", get(idx::candles))
        .route("/idx/latest", get(idx::latest))
        .route("/idx/quote", get(idx::quote))
        .route("/relay/rest", get(relay_rest).post(relay_rest_post))
        .route("/relay/ws", get(relay_ws))
        .route("/admin/session", get(admin::session))
        .route("/admin/login", post(admin::login))
        .route("/admin/logout", post(admin::logout))
        .route("/admin/recorder", get(admin::recorder).put(admin::save))
        .route("/admin/recorder/preview", post(admin::preview))
        .route("/admin/recorder/prune", post(admin::prune))
        .with_state(state.clone());

    let data = data_router(&cli.data_dir);
    let index = ServeFile::new(cli.web_dir.join("index.html"))
        .precompressed_br()
        .precompressed_gzip();
    let static_web = ServeDir::new(&cli.web_dir)
        .precompressed_br()
        .precompressed_gzip()
        .fallback(index);

    let app = Router::new()
        .route("/proxy/http", axum::routing::any(proxy_http))
        .route("/proxy/ws", get(proxy_ws))
        .route("/data/rec/{venue}/{symbol}/index.json", get(admin::index))
        .nest("/api", api)
        .nest("/data", data)
        .fallback_service(static_web)
        .layer(middleware::from_fn(cors_and_headers))
        .with_state(state);

    let addr = SocketAddr::new(cli.host, cli.port);
    println!("Muara (DoH Local Server) running at http://{}:{}/", cli.host, cli.port);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// `/data`: a market's manifest and its partitions, and nothing else of the data directory —
/// not the store (every owner's workspaces, alerts and journal), not a dotfile. What is
/// served is named in `guard::data_path_allowed`.
fn data_router<S: Clone + Send + Sync + 'static>(dir: &std::path::Path) -> Router<S> {
    Router::new().fallback_service(ServeDir::new(dir)).layer(middleware::from_fn(data_only))
}

async fn data_only(req: Request, next: Next) -> Response {
    // Nested under `/data`, the path here is what follows it.
    if guard::data_path_allowed(req.uri().path()) {
        next.run(req).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn cors_and_headers(req: Request, next: Next) -> Response {
    if req.method() == Method::OPTIONS {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NO_CONTENT;
        let h = r.headers_mut();
        h.insert("access-control-allow-origin", HeaderValue::from_static("*"));
        h.insert("access-control-allow-methods", HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"));
        h.insert("access-control-allow-headers", HeaderValue::from_static("*"));
        return r;
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert("access-control-allow-origin", HeaderValue::from_static("*"));
    h.insert("access-control-expose-headers", HeaderValue::from_static("*"));
    res
}

async fn health() -> impl IntoResponse {
    Json(json!({ "ok": true, "db": true, "doh": true }))
}

async fn messenger_noop() -> impl IntoResponse {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": "Local standalone mode" })))
}

async fn markets(State(state): State<AppState>) -> Response {
    let body = state.catalog.get().await;
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        body.as_ref().clone(),
    )
        .into_response()
}

async fn catalog_wire(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let wire = state.catalog.wire().await;
    let takes_br = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|e| e.trim().starts_with("br")));
    let kept = [
        (header::CONTENT_TYPE, "application/json"),
        (header::VARY, "accept-encoding"),
        (header::CACHE_CONTROL, "public, max-age=300"),
    ];
    if takes_br && !wire.brotli.is_empty() {
        (kept, [(header::CONTENT_ENCODING, "br")], wire.brotli).into_response()
    } else {
        (kept, wire.json).into_response()
    }
}

// ------------------------------------------------------------------ DoH HTTP & WS Proxy

#[derive(Deserialize)]
struct UrlQuery {
    url: String,
}

async fn proxy_http(
    State(state): State<AppState>,
    method: Method,
    Query(q): Query<UrlQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    proxy_call(&state.proxy_http, method, &q.url, &headers, body).await
}

/// A call for a page: held to `guard::check_url`, then made with `client`.
async fn proxy_call(client: &reqwest::Client, method: Method, raw: &str, headers: &HeaderMap, body: axum::body::Bytes) -> Response {
    match vet(raw) {
        Ok(parsed) => forward(client, method, parsed, headers, body).await,
        Err(refused) => refused,
    }
}

/// `raw` as a call a page may ask for, or the answer that refuses it.
fn vet(raw: &str) -> Result<reqwest::Url, Response> {
    let Ok(parsed) = reqwest::Url::parse(raw) else {
        return Err((StatusCode::BAD_REQUEST, Json(json!({ "error": "Invalid URL" }))).into_response());
    };
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err((StatusCode::BAD_REQUEST, Json(json!({ "error": "Unsupported scheme" }))).into_response());
    }
    guard::check_url(&parsed, false).map_err(|why| (StatusCode::FORBIDDEN, Json(json!({ "error": why }))).into_response())?;
    Ok(parsed)
}

fn refusal(raw: &str) -> Option<Response> {
    vet(raw).err()
}

/// `url`, called as the page would have, and its answer handed back — at most `MAX_BODY` of it.
async fn forward(client: &reqwest::Client, method: Method, url: reqwest::Url, headers: &HeaderMap, body: axum::body::Bytes) -> Response {
    let rmethod = reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let mut req = client
        .request(rmethod, url)
        .header(header::ACCEPT, "*/*");
    if host.ends_with("coinglass.com") {
        req = req
            .header("Origin", "https://legend.coinglass.com")
            .header("Referer", "https://legend.coinglass.com/");
    } else if host.ends_with("derivativesmonkey.com") {
        req = req
            .header("Origin", "https://www.derivativesmonkey.com")
            .header("Referer", "https://www.derivativesmonkey.com/");
    }
    for name in ["cache-ts-v2", "encryption", "language"] {
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok()) {
            req = req.header(name, val);
        }
    }
    if let Some(ct) = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
        req = req.header(header::CONTENT_TYPE, ct);
    }
    if !body.is_empty() && (method == Method::POST || method == Method::PUT) {
        req = req.body(body);
    }
    match req.send().await {
        Ok(up) => {
            let status = StatusCode::from_u16(up.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = up
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/json; charset=utf-8")
                .to_string();
            let extra_headers: Vec<(&'static str, HeaderValue)> = ["v", "user", "time", "cache-ts-v2", "encryption"]
                .into_iter()
                .filter_map(|k| up.headers().get(k).cloned().map(|v| (k, v)))
                .collect();
            let bytes = match guard::read_capped(up, MAX_BODY).await {
                Ok(bytes) => bytes,
                Err(guard::Capped::TooLarge) => {
                    return (StatusCode::BAD_GATEWAY, Json(json!({ "error": "the answer was too large to pass on" }))).into_response();
                }
                Err(guard::Capped::Broke(e)) => {
                    return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("the answer broke off: {e}") }))).into_response();
                }
            };
            let mut resp = Response::new(Body::from(bytes));
            *resp.status_mut() = status;
            if let Ok(v) = HeaderValue::from_str(&ct) {
                resp.headers_mut().insert(header::CONTENT_TYPE, v);
            }
            for (k, v) in extra_headers {
                resp.headers_mut().insert(k, v);
            }
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            // Whatever the upstream calls its answer, opened as a page here it runs nothing.
            guard::harden(&mut resp);
            resp
        }
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// `GET /api/relay/rest?url=…`: `proxy_http`'s answer, kept two seconds so that
/// everyone who asks the same call meanwhile gets it from one trip to the exchange.
async fn relay_rest(State(state): State<AppState>, Query(q): Query<UrlQuery>) -> Response {
    // A call that would be refused is not given a place in the cache.
    if let Some(refused) = refusal(&q.url) {
        return refused;
    }
    let relay = state.relay.clone();
    // GET and POST calls keep apart: a POST's key starts "POST ".
    let key = format!("GET {}", q.url);
    let kept = relay
        .through(key, || async move {
            let res = proxy_http(State(state), Method::GET, Query(q), HeaderMap::new(), axum::body::Bytes::new()).await;
            let (status, content_type) = (
                res.status(),
                res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string),
            );
            match axum::body::to_bytes(res.into_body(), MAX_BODY).await {
                Ok(body) => Kept::new(status, content_type, body),
                Err(_) => Kept::bad_gateway("the exchange's answer was too large to relay"),
            }
        })
        .await;
    let mut res = kept.into_response();
    guard::harden(&mut res);
    res
}

/// `POST /api/relay/rest?url=…`: the one POST relayed — Nado's candles, which refuse a
/// page's own POST. Nothing else is sent on, whatever the host.
async fn relay_rest_post(State(state): State<AppState>, Query(q): Query<UrlQuery>, body: axum::body::Bytes) -> Response {
    let Ok(url) = reqwest::Url::parse(&q.url) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Invalid URL" }))).into_response();
    };
    if !relay_cache::allowed_post(&url, &body) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "only the exchanges' market data calls are relayed" }))).into_response();
    }
    let relay = state.relay.clone();
    let key = format!("POST {url} {}", String::from_utf8_lossy(&body));
    let kept = relay
        .through(key, || post_upstream(&relay.post_http, url, body))
        .await;
    let mut res = kept.into_response();
    guard::harden(&mut res);
    res
}

/// The relayed POST, made with `client`; the exchange's answer, or a 502 where it cannot be
/// had — and no more than `MAX_BODY` of it is read, however it is sent.
async fn post_upstream(client: &reqwest::Client, url: reqwest::Url, body: axum::body::Bytes) -> Kept {
    // Nado's archive refuses a call whose Accept-Encoding names no compression; this names one and takes none.
    let up = match client
        .post(url)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT_ENCODING, "gzip;q=0, identity")
        .body(body)
        .send()
        .await
    {
        Ok(up) => up,
        Err(e) => return Kept::bad_gateway(&format!("the exchange could not be reached: {e}")),
    };
    let status = StatusCode::from_u16(up.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = up.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string);
    match guard::read_capped(up, MAX_BODY).await {
        Ok(bytes) => Kept::new(status, content_type, bytes),
        Err(guard::Capped::TooLarge) => Kept::bad_gateway("the exchange's answer was too large to relay"),
        Err(guard::Capped::Broke(e)) => Kept::bad_gateway(&format!("the exchange's answer broke off: {e}")),
    }
}

async fn proxy_ws(
    State(state): State<AppState>,
    Query(q): Query<UrlQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let url = match reqwest::Url::parse(&q.url) {
        Ok(url) if matches!(url.scheme(), "ws" | "wss") => url,
        _ => return (StatusCode::BAD_REQUEST, "Invalid WS URL").into_response(),
    };
    if let Err(why) = guard::check_url(&url, true) {
        return (StatusCode::FORBIDDEN, why).into_response();
    }
    let doh = state.doh.clone();
    // What the page sends up a Binance socket is paced, as on the relay (Binance bans an address
    // whose sockets send more than five messages a second); every host's up messages are capped.
    // Only public addresses are connected to.
    let paced = url.host_str().is_some_and(guard::paced_host);
    capped(upgrade).on_upgrade(move |socket| async move {
        if let Ok(upstream) = doh.connect_ws_public(url.as_str()).await {
            pipe_frames(socket, upstream, paced).await;
        }
    })
}

/// `upgrade`, refusing a message or frame from the page larger than a subscribe frame
/// (`MAX_UP_MESSAGE`): what a page sends up any socket is held to it.
fn capped(upgrade: WebSocketUpgrade) -> WebSocketUpgrade {
    upgrade.max_message_size(MAX_UP_MESSAGE).max_frame_size(MAX_UP_MESSAGE)
}

#[derive(Deserialize)]
struct VenueQuery {
    venue: String,
}

async fn relay_ws(
    State(state): State<AppState>,
    Query(q): Query<VenueQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(url) = relay_cache::stream_url(&q.venue) else {
        return (StatusCode::BAD_REQUEST, "Unknown venue").into_response();
    };
    let doh = state.doh.clone();
    let target = url.to_string();
    // Binance bans an address whose sockets send more than five messages a second: what
    // the page sends up a Binance stream is paced. Every venue's up messages are capped
    // at a subscribe frame's size.
    let paced = relay_cache::is_paced(&q.venue);
    capped(upgrade).on_upgrade(move |socket| pipe_ws(socket, doh, target, paced))
}

/// Up messages waiting to go to the exchange, at most.
const UP_QUEUED: usize = 128;

/// Frames both ways until either side closes. What goes up to the exchange is queued to a
/// task of its own, so that waiting to send never stops what comes down; with `paced`, that
/// task sends at most `UP_PER_SECOND` messages a second. A page that queues more than
/// `UP_QUEUED` unsent is cut off.
async fn pipe_ws(client: WebSocket, doh: Arc<Doh>, url: String, paced: bool) {
    let Ok(upstream) = doh.connect_ws(&url).await else {
        return;
    };
    pipe_frames(client, upstream, paced).await;
}

/// `pipe_ws`'s frames, once `upstream` is connected.
async fn pipe_frames(client: WebSocket, upstream: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, paced: bool) {
    let (mut u_tx, mut u_rx) = upstream.split();
    let (mut c_tx, mut c_rx) = client.split();
    let (up, mut queued) = tokio::sync::mpsc::channel::<UpstreamMsg>(UP_QUEUED);
    let writer = tokio::spawn(async move {
        let mut pace = Pace::default();
        while let Some(msg) = queued.recv().await {
            if paced {
                tokio::time::sleep(pace.wait(Instant::now())).await;
            }
            if u_tx.send(msg).await.is_err() {
                break;
            }
        }
        let _ = u_tx.close().await;
    });
    loop {
        tokio::select! {
            frame = c_rx.next() => match frame {
                Some(Ok(ClientMsg::Text(t))) => {
                    if up.try_send(UpstreamMsg::text(t.as_str())).is_err() { break; }
                }
                Some(Ok(ClientMsg::Binary(b))) => {
                    if up.try_send(UpstreamMsg::binary(b)).is_err() { break; }
                }
                Some(Ok(ClientMsg::Ping(_) | ClientMsg::Pong(_))) => {}
                _ => break,
            },
            frame = u_rx.next() => match frame {
                Some(Ok(UpstreamMsg::Text(t))) => {
                    if c_tx.send(ClientMsg::text(t.as_str())).await.is_err() { break; }
                }
                Some(Ok(UpstreamMsg::Binary(b))) => {
                    if c_tx.send(ClientMsg::binary(b)).await.is_err() { break; }
                }
                Some(Ok(UpstreamMsg::Ping(_) | UpstreamMsg::Pong(_) | UpstreamMsg::Frame(_))) => {}
                _ => break,
            }
        }
    }
    // Nothing queued is worth sending to a page that has gone.
    writer.abort();
    let _ = c_tx.close().await;
}

// ------------------------------------------------------------------ Live Open Interest & Liquidations (DoH)

#[derive(Deserialize)]
struct OiQuery {
    coin: String,
    step: Option<i64>,
    from: Option<i64>,
}

async fn open_interest(State(state): State<AppState>, Query(q): Query<OiQuery>) -> Json<Value> {
    let step = q.step.unwrap_or(300_000);
    let period = match step {
        s if s <= 300_000 => "5m",
        s if s <= 900_000 => "15m",
        s if s <= 1_800_000 => "30m",
        _ => "1h",
    };
    let sym = format!("{}USDT", q.coin.to_uppercase());
    let url = format!("https://fapi.binance.com/futures/data/openInterestHist?symbol={sym}&period={period}&limit=500");
    let mut time = Vec::new();
    let mut open = Vec::new();
    let mut high = Vec::new();
    let mut low = Vec::new();
    let mut close = Vec::new();
    if let Ok(resp) = state.http.get(&url).send().await {
        if let Ok(arr) = resp.json::<Vec<Value>>().await {
            let min_t = q.from.unwrap_or(0);
            for item in arr {
                let ts = item.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
                if ts < min_t {
                    continue;
                }
                let oi = item
                    .get("sumOpenInterest")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0);
                if oi > 0.0 {
                    time.push(ts);
                    open.push(oi);
                    high.push(oi);
                    low.push(oi);
                    close.push(oi);
                }
            }
        }
    }
    Json(json!({ "time": time, "open": open, "high": high, "low": low, "close": close }))
}

async fn liquidations(State(state): State<AppState>, Path(ticker): Path<String>) -> Json<Value> {
    Json(state.liq.query(&ticker).await)
}

async fn gex_levels(State(state): State<AppState>, Query(q): Query<GexQuery>) -> Json<Value> {
    Json(state.gex.query(q).await)
}

async fn feed_kline(State(state): State<AppState>, Query(q): Query<FeedKlineQuery>) -> Json<Value> {
    Json(state.feeds.kline(q).await)
}

async fn feed_market_list(State(state): State<AppState>, Query(q): Query<MarketListQuery>) -> Json<Value> {
    Json(state.feeds.market_list(q).await)
}

async fn feed_market_derived(State(state): State<AppState>, Query(q): Query<MarketDerivedQuery>) -> Json<Value> {
    Json(state.feeds.market_derived(q).await)
}

async fn feed_liq_heatmap(
    State(state): State<AppState>,
    Query(q): Query<FeedLiqHeatQuery>,
) -> Json<Value> {
    Json(state.feeds.liq_heatmap(q).await)
}

async fn feed_liquidity_heatmap(
    State(state): State<AppState>,
    Query(q): Query<FeedObHeatQuery>,
) -> Response {
    let binary = q.format.as_deref() == Some("bin");
    let include_mids = q.mids.as_deref().is_some_and(|m| matches!(m, "1" | "true"));
    let v = state.feeds.liquidity_heatmap(q).await;
    if binary {
        let body = crate::feeds::heatmap_bytes(&v, include_mids);
        return ([(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, "no-store")], body).into_response();
    }
    Json(v).into_response()
}

async fn feed_orderflow(
    State(state): State<AppState>,
    Query(q): Query<FeedOrderFlowQuery>,
) -> Response {
    // As the JSON the feed client keeps: no parsing it again for each answer.
    let body = state.feeds.orderflow(q).await;
    ([(header::CONTENT_TYPE, "application/json")], Body::from(axum::body::Bytes::copy_from_slice(&body))).into_response()
}

// ------------------------------------------------------------------ Workspaces & Favourites

async fn fav_list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let kinds = s.favourites.get(&owner).cloned().unwrap_or_default();
    Json(json!({ "kinds": kinds }))
}

async fn fav_add(State(state): State<AppState>, headers: HeaderMap, Path(kind): Path<String>) -> StatusCode {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        let list = s.favourites.entry(owner).or_default();
        if !list.contains(&kind) {
            list.push(kind);
        }
    }
    persist_store(&state).await;
    StatusCode::NO_CONTENT
}

async fn fav_remove(State(state): State<AppState>, headers: HeaderMap, Path(kind): Path<String>) -> StatusCode {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.favourites.get_mut(&owner) {
            list.retain(|k| k != &kind);
        }
    }
    persist_store(&state).await;
    StatusCode::NO_CONTENT
}

async fn ws_list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let mut layouts = Vec::new();
    if let Some(map) = s.workspaces.get(&owner) {
        for (id, w) in map {
            if id != "default" {
                layouts.push(json!({
                    "id": id,
                    "name": w.name,
                    "version": w.version,
                    "updatedAt": w.updated_at
                }));
            }
        }
    }
    Json(json!({ "layouts": layouts, "max": 20 }))
}

async fn ws_get(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    if let Some(w) = s.workspaces.get(&owner).and_then(|m| m.get(&id)) {
        return Json(json!({ "id": id, "name": w.name, "doc": w.doc, "version": w.version })).into_response();
    }
    (StatusCode::NOT_FOUND, Json(json!({ "error": format!("workspace '{id}' not found") }))).into_response()
}

#[derive(Deserialize)]
struct WsPut {
    name: String,
    doc: Value,
    version: i32,
}

async fn ws_put(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<WsPut>,
) -> Response {
    let owner = owner_id(&headers);
    let (status, payload) = {
        let mut s = state.store.lock().await;
        let map = s.workspaces.entry(owner).or_default();
        if let Some(cur) = map.get_mut(&id) {
            if cur.version == body.version || body.version == 0 {
                cur.name = body.name;
                cur.doc = body.doc;
                cur.version += 1;
                cur.updated_at = now_ms();
                (StatusCode::OK, json!({ "version": cur.version }))
            } else {
                (
                    StatusCode::CONFLICT,
                    json!({ "error": "workspace changed", "doc": cur.doc, "version": cur.version }),
                )
            }
        } else {
            let v = 1;
            map.insert(
                id,
                StoredWorkspace {
                    name: body.name,
                    doc: body.doc,
                    version: v,
                    updated_at: now_ms(),
                },
            );
            (StatusCode::CREATED, json!({ "version": v }))
        }
    };
    persist_store(&state).await;
    (status, Json(payload)).into_response()
}

async fn ws_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Json<Value> {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        if let Some(map) = s.workspaces.get_mut(&owner) {
            map.remove(&id);
        }
    }
    persist_store(&state).await;
    Json(json!({ "id": id }))
}

// ------------------------------------------------------------------ Drawings

#[derive(Deserialize)]
struct DrawingScope {
    market: String,
    timeframe: String,
    chart: Option<String>,
    /// The workspace the drawings belong to; none for the training chart's.
    ws: Option<String>,
}

/// The workspace a drawing was made in. One from before workspaces had ids is the first's.
fn drawing_ws(d: &Value) -> &str {
    d.get("_ws").and_then(Value::as_str).unwrap_or("main")
}

/// Whether a stored drawing is in `q`'s scope: its market, its kind of chart, and its workspace.
fn in_scope(d: &Value, q: &DrawingScope, chart: &str) -> bool {
    d.get("market").and_then(Value::as_str) == Some(&q.market)
        && d.get("_chart").and_then(Value::as_str).unwrap_or("candles") == chart
        && (chart == "training" || drawing_ws(d) == q.ws.as_deref().unwrap_or("main"))
}

async fn drawings_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DrawingScope>,
) -> Json<Value> {
    let owner = owner_id(&headers);
    let chart = q.chart.as_deref().unwrap_or("candles");
    let s = state.store.lock().await;
    let drawings: Vec<Value> = s
        .drawings
        .get(&owner)
        .map(|list| {
            list.iter().filter(|d| in_scope(d, &q, chart)).cloned()
                .collect()
        })
        .unwrap_or_default();
    Json(json!({ "count": drawings.len(), "drawings": drawings }))
}

async fn drawings_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DrawingScope>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let owner = owner_id(&headers);
    let chart = q.chart.unwrap_or_else(|| "candles".into());
    let drawing = {
        let mut s = state.store.lock().await;
        let id = alloc_id(&mut s);
        let d = json!({
            "id": id,
            "market": q.market,
            "timeframe": q.timeframe,
            "_chart": chart,
            "_ws": q.ws.clone().unwrap_or_else(|| "main".into()),
            "kind": body.get("kind").cloned().unwrap_or(json!("trendline")),
            "points": body.get("points").cloned().unwrap_or(json!([])),
            "style": body.get("style").cloned().unwrap_or(json!({})),
            "label": body.get("label").cloned().unwrap_or(Value::Null),
            "createdAt": now_ms(),
        });
        s.drawings.entry(owner).or_default().push(d.clone());
        d
    };
    persist_store(&state).await;
    (StatusCode::CREATED, Json(json!({ "drawing": drawing })))
}

async fn drawings_patch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> Response {
    let owner = owner_id(&headers);
    let mut updated = None;
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.drawings.get_mut(&owner) {
            if let Some(d) = list.iter_mut().find(|x| x.get("id").and_then(Value::as_i64) == Some(id)) {
                if let Some(obj) = d.as_object_mut() {
                    if let Some(pts) = body.get("points") {
                        obj.insert("points".into(), pts.clone());
                    }
                    if let Some(st) = body.get("style") {
                        obj.insert("style".into(), st.clone());
                    }
                    if let Some(lb) = body.get("label") {
                        obj.insert("label".into(), lb.clone());
                    }
                }
                updated = Some(d.clone());
            }
        }
    }
    persist_store(&state).await;
    match updated {
        Some(drawing) => Json(json!({ "drawing": drawing })).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "drawing not found" }))).into_response(),
    }
}

async fn drawings_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> Json<Value> {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.drawings.get_mut(&owner) {
            list.retain(|d| d.get("id").and_then(Value::as_i64) != Some(id));
        }
    }
    persist_store(&state).await;
    Json(json!({ "id": id }))
}

async fn drawings_clear(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DrawingScope>,
) -> Json<Value> {
    let owner = owner_id(&headers);
    let chart = q.chart.as_deref().unwrap_or("candles");
    let mut deleted = 0;
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.drawings.get_mut(&owner) {
            let before = list.len();
            list.retain(|d| !in_scope(d, &q, chart));
            deleted = before - list.len();
        }
    }
    persist_store(&state).await;
    Json(json!({ "deleted": deleted }))
}

// ------------------------------------------------------------------ Alerts

async fn alerts_list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let alerts = s.alerts.get(&owner).cloned().unwrap_or_default();
    let log = s.alert_log.get(&owner).cloned().unwrap_or_default();
    Json(json!({ "alerts": alerts, "log": log }))
}

async fn alerts_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let owner = owner_id(&headers);
    let alert = {
        let mut s = state.store.lock().await;
        let id = alloc_id(&mut s);
        let a = json!({
            "id": id,
            "market": body.get("market").cloned().unwrap_or(json!("")),
            "condition": body.get("condition").cloned().unwrap_or(json!("crossing")),
            "price": body.get("price").cloned().unwrap_or(json!(0.0)),
            "message": body.get("message").cloned().unwrap_or(Value::Null),
            "active": true,
            "createdAt": now_ms(),
            "triggeredAt": Value::Null,
            "triggerPrice": Value::Null,
            "startPrice": body.get("atPrice").cloned().unwrap_or(Value::Null),
            "style": body.get("style").cloned().unwrap_or(json!({})),
        });
        s.alerts.entry(owner).or_default().insert(0, a.clone());
        a
    };
    persist_store(&state).await;
    (StatusCode::CREATED, Json(json!({ "alert": alert })))
}

async fn alerts_patch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> Response {
    let owner = owner_id(&headers);
    let mut out_alert = None;
    let mut out_log = None;
    {
        let mut s = state.store.lock().await;
        let mut log_entry = None;
        if let Some(list) = s.alerts.get_mut(&owner) {
            if let Some(a) = list.iter_mut().find(|x| x.get("id").and_then(Value::as_i64) == Some(id)) {
                if let Some(obj) = a.as_object_mut() {
                    if let Some(trig) = body.get("triggered") {
                        let val = trig.get("value").cloned().unwrap_or(json!(0.0));
                        let now = now_ms();
                        obj.insert("active".into(), json!(false));
                        obj.insert("triggeredAt".into(), json!(now));
                        obj.insert("triggerPrice".into(), val.clone());
                        log_entry = Some(json!({
                            "id": now,
                            "alertId": id,
                            "market": obj.get("market").cloned().unwrap_or(json!("")),
                            "condition": obj.get("condition").cloned().unwrap_or(json!("crossing")),
                            "price": obj.get("price").cloned().unwrap_or(json!(0.0)),
                            "message": obj.get("message").cloned().unwrap_or(Value::Null),
                            "time": now,
                            "value": val,
                            "startPrice": obj.get("startPrice").cloned().unwrap_or(Value::Null),
                        }));
                    } else {
                        for k in ["price", "condition", "message", "active", "style"] {
                            if let Some(v) = body.get(k) {
                                obj.insert(k.into(), v.clone());
                            }
                        }
                    }
                }
                out_alert = Some(a.clone());
            }
        }
        if let Some(le) = log_entry {
            s.alert_log.entry(owner).or_default().insert(0, le.clone());
            out_log = Some(le);
        }
    }
    persist_store(&state).await;
    match out_alert {
        Some(alert) => Json(json!({ "alert": alert, "log": out_log })).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "alert not found" }))).into_response(),
    }
}

async fn alerts_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> StatusCode {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.alerts.get_mut(&owner) {
            list.retain(|a| a.get("id").and_then(Value::as_i64) != Some(id));
        }
    }
    persist_store(&state).await;
    StatusCode::NO_CONTENT
}

async fn alerts_clear(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let mut deleted = 0;
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.alerts.get_mut(&owner) {
            deleted = list.len();
            list.clear();
        }
    }
    persist_store(&state).await;
    Json(json!({ "deleted": deleted }))
}

async fn alerts_restart(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let mut restarted = 0;
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.alerts.get_mut(&owner) {
            for a in list.iter_mut() {
                if let Some(obj) = a.as_object_mut() {
                    if obj.get("active").and_then(Value::as_bool) == Some(false) {
                        obj.insert("active".into(), json!(true));
                        restarted += 1;
                    }
                }
            }
        }
    }
    persist_store(&state).await;
    Json(json!({ "restarted": restarted }))
}

async fn alerts_clear_log(State(state): State<AppState>, headers: HeaderMap) -> StatusCode {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        s.alert_log.remove(&owner);
    }
    persist_store(&state).await;
    StatusCode::NO_CONTENT
}

// ------------------------------------------------------------------ Frost Scripts

async fn scripts_list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let scripts = s.scripts.get(&owner).cloned().unwrap_or_default();
    Json(json!({ "scripts": scripts, "username": "local" }))
}

async fn scripts_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let owner = owner_id(&headers);
    let source = body.get("source").and_then(Value::as_str).unwrap_or("").to_string();
    let src_chk = source.clone();
    let checks = tokio::task::spawn_blocking(move || muara_frost_script::describe(&src_chk).is_ok())
        .await
        .unwrap_or(false);
    let script = {
        let mut s = state.store.lock().await;
        let id = format!("fs{}", alloc_id(&mut s) + 100000);
        let sc = json!({
            "id": id,
            "name": body.get("name").cloned().unwrap_or(json!("Untitled")),
            "source": source,
            "checks": checks,
            "updated": now_ms(),
            "created": now_ms(),
            "removed": false,
            "why": Value::Null,
            "public": body.get("public").and_then(Value::as_bool).unwrap_or(false),
            "about": body.get("about").cloned().unwrap_or(json!("")),
            "preview": body.get("preview").cloned().unwrap_or(Value::Null),
        });
        s.scripts.entry(owner).or_default().insert(0, sc.clone());
        sc
    };
    persist_store(&state).await;
    (StatusCode::CREATED, Json(script))
}

async fn scripts_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let owner = owner_id(&headers);
    let source = body.get("source").and_then(Value::as_str).unwrap_or("").to_string();
    let src_chk = source.clone();
    let checks = tokio::task::spawn_blocking(move || muara_frost_script::describe(&src_chk).is_ok())
        .await
        .unwrap_or(false);
    let mut found = None;
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.scripts.get_mut(&owner) {
            if let Some(sc) = list.iter_mut().find(|x| x.get("id").and_then(Value::as_str) == Some(&id)) {
                if let Some(obj) = sc.as_object_mut() {
                    if let Some(n) = body.get("name") { obj.insert("name".into(), n.clone()); }
                    obj.insert("source".into(), json!(source));
                    obj.insert("checks".into(), json!(checks));
                    obj.insert("updated".into(), json!(now_ms()));
                    if let Some(p) = body.get("public") { obj.insert("public".into(), p.clone()); }
                    if let Some(a) = body.get("about") { obj.insert("about".into(), a.clone()); }
                    if let Some(pv) = body.get("preview") { obj.insert("preview".into(), pv.clone()); }
                }
                found = Some(sc.clone());
            }
        }
    }
    persist_store(&state).await;
    match found {
        Some(sc) => Json(sc).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "script not found" }))).into_response(),
    }
}

async fn scripts_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> StatusCode {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.scripts.get_mut(&owner) {
            list.retain(|x| x.get("id").and_then(Value::as_str) != Some(&id));
        }
    }
    persist_store(&state).await;
    StatusCode::NO_CONTENT
}

async fn community_list(State(state): State<AppState>) -> Json<Value> {
    let s = state.store.lock().await;
    let mut out = Vec::new();
    for list in s.scripts.values() {
        for sc in list {
            if sc.get("public").and_then(Value::as_bool) == Some(true) {
                out.push(json!({
                    "id": sc.get("id"),
                    "name": sc.get("name"),
                    "username": "local",
                    "updated": sc.get("updated"),
                    "created": sc.get("created"),
                    "about": sc.get("about"),
                    "preview": sc.get("preview"),
                }));
            }
        }
    }
    Json(json!({ "scripts": out }))
}

async fn community_one(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let s = state.store.lock().await;
    for list in s.scripts.values() {
        if let Some(sc) = list.iter().find(|x| x.get("id").and_then(Value::as_str) == Some(&id)) {
            return Json(sc.clone()).into_response();
        }
    }
    (StatusCode::NOT_FOUND, Json(json!({ "error": "script not found" }))).into_response()
}

// ------------------------------------------------------------------ Journal

async fn journal_list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let trades = s.journal.get(&owner).cloned().unwrap_or_default();
    Json(json!({ "trades": trades }))
}

async fn journal_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let owner = owner_id(&headers);
    let trade = {
        let mut s = state.store.lock().await;
        let id = alloc_id(&mut s);
        let now = now_ms();
        let entry = body.get("entry").and_then(Value::as_f64).unwrap_or(0.0);
        let stop = body.get("stop").and_then(Value::as_f64).unwrap_or(0.0);
        let target = body.get("target").and_then(Value::as_f64).unwrap_or(0.0);
        let qty = body.get("qty").and_then(Value::as_f64).unwrap_or(0.0);
        let t = json!({
            "id": id,
            "drawingId": Value::Null,
            "tracked": false,
            "market": body.get("market").cloned().unwrap_or(json!("binance-perp:BTCUSDT")),
            "side": body.get("side").cloned().unwrap_or(json!("long")),
            "timeframe": body.get("timeframe").cloned().unwrap_or(json!("1h")),
            "startAt": body.get("startAt").cloned().unwrap_or(json!(now)),
            "entry": entry,
            "stop": stop,
            "target": target,
            "risk": (entry - stop).abs() * qty,
            "qty": qty,
            "leverage": body.get("leverage").cloned().unwrap_or(json!(1)),
            "status": body.get("status").cloned().unwrap_or(json!("open")),
            "openedAt": now,
            "closedAt": body.get("closedAt").cloned().unwrap_or(Value::Null),
            "exit": body.get("exit").cloned().unwrap_or(Value::Null),
            "fees": 0.0,
            "auto": true,
            "strategy": body.get("strategy").cloned().unwrap_or(json!("")),
            "notes": body.get("notes").cloned().unwrap_or(json!("")),
            "createdAt": now,
            "updatedAt": now,
            "legs": [],
            "fills": [],
        });
        s.journal.entry(owner).or_default().insert(0, t.clone());
        t
    };
    persist_store(&state).await;
    (StatusCode::CREATED, Json(json!({ "trade": trade })))
}

async fn journal_patch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> Response {
    let owner = owner_id(&headers);
    let mut found = None;
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.journal.get_mut(&owner) {
            if let Some(t) = list.iter_mut().find(|x| x.get("id").and_then(Value::as_i64) == Some(id)) {
                if let (Some(obj), Some(patch)) = (t.as_object_mut(), body.as_object()) {
                    for (k, v) in patch {
                        obj.insert(k.clone(), v.clone());
                    }
                    obj.insert("updatedAt".into(), json!(now_ms()));
                }
                found = Some(t.clone());
            }
        }
    }
    persist_store(&state).await;
    match found {
        Some(trade) => Json(json!({ "trade": trade })).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "trade not found" }))).into_response(),
    }
}

async fn journal_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> Json<Value> {
    let owner = owner_id(&headers);
    {
        let mut s = state.store.lock().await;
        if let Some(list) = s.journal.get_mut(&owner) {
            list.retain(|x| x.get("id").and_then(Value::as_i64) != Some(id));
        }
    }
    persist_store(&state).await;
    Json(json!({ "id": id }))
}

async fn reviews_list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let reviews: Vec<Value> = s
        .reviews
        .get(&owner)
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    Json(json!({ "reviews": reviews }))
}

async fn reviews_put(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(week): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let owner = owner_id(&headers);
    let rev = json!({ "week": week, "answers": body.get("answers").cloned().unwrap_or(json!({})), "savedAt": now_ms() });
    {
        let mut s = state.store.lock().await;
        s.reviews.entry(owner).or_default().insert(week, rev.clone());
    }
    persist_store(&state).await;
    Json(rev)
}

// ------------------------------------------------------------------ Training (Paper Trading)

async fn fetch_binance_quotes(http: &reqwest::Client) -> Value {
    let mut map = serde_json::Map::new();
    if let Ok(resp) = http
        .get("https://fapi.binance.com/fapi/v1/premiumIndex")
        .send()
        .await
    {
        if let Ok(arr) = resp.json::<Vec<Value>>().await {
            for item in arr {
                let Some(sym) = item.get("symbol").and_then(Value::as_str) else { continue };
                if !matches!(sym, "BTCUSDT" | "ETHUSDT" | "SOLUSDT") {
                    continue;
                }
                let mark = item.get("markPrice").and_then(Value::as_str).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let rate = item.get("lastFundingRate").and_then(Value::as_str).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let next = item.get("nextFundingTime").and_then(Value::as_i64).unwrap_or(0);
                map.insert(sym.to_string(), json!({
                    "last": mark,
                    "mark": mark,
                    "funding": rate,
                    "nextFunding": next,
                    "at": now_ms()
                }));
            }
        }
    }
    Value::Object(map)
}

fn training_json(acc: &TrainingAccount, quotes: Value) -> Value {
    json!({
        "run": acc.run,
        "wallet": acc.wallet,
        "startedAt": acc.started_at,
        "start": acc.start,
        "leverage": acc.leverage,
        "maxLeverage": 100,
        "maker": 0.0002,
        "taker": 0.0005,
        "mmr": { "BTCUSDT": 0.004, "ETHUSDT": 0.005, "SOLUSDT": 0.005 },
        "positions": acc.positions,
        "orders": acc.orders,
        "quotes": quotes,
    })
}

async fn training_state(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let mut s = state.store.lock().await;
    let acc = s.training.entry(owner).or_default();
    Json(training_json(acc, quotes))
}

async fn training_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let symbol = body.get("symbol").and_then(Value::as_str).unwrap_or("BTCUSDT").to_string();
    let side_in = body.get("side").and_then(Value::as_str).unwrap_or("buy");
    let qty = body.get("qty").and_then(Value::as_f64).unwrap_or(0.0);
    let tp = body.get("tp").cloned().unwrap_or(Value::Null);
    let sl = body.get("sl").cloned().unwrap_or(Value::Null);
    let px = quotes
        .get(&symbol)
        .and_then(|q| q.get("mark"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    let res = {
        let mut s = state.store.lock().await;
        let acc = s.training.entry(owner).or_default();
        if px > 0.0 && qty > 0.0 {
            let lev = *acc.leverage.get(&symbol).unwrap_or(&20) as f64;
            let margin = (px * qty) / lev;
            if acc.wallet >= margin {
                acc.wallet -= margin;
                let side = if side_in == "buy" { "long" } else { "short" };
                let liq = if side == "long" { px * (1.0 - 0.9 / lev) } else { px * (1.0 + 0.9 / lev) };
                acc.positions.push(json!({
                    "symbol": symbol,
                    "side": side,
                    "qty": qty,
                    "entry": px,
                    "leverage": lev as i64,
                    "margin": margin,
                    "tp": tp,
                    "sl": sl,
                    "liquidation": liq,
                    "openedAt": now_ms(),
                    "realized": 0.0,
                    "fees": px * qty * 0.0005,
                    "funding": 0.0
                }));
            }
        }
        training_json(acc, quotes)
    };
    persist_store(&state).await;
    Json(res)
}

async fn training_cancel(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> Json<Value> {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let res = {
        let mut s = state.store.lock().await;
        let acc = s.training.entry(owner).or_default();
        acc.orders.retain(|o| o.get("id").and_then(Value::as_i64) != Some(id));
        training_json(acc, quotes)
    };
    persist_store(&state).await;
    Json(res)
}

async fn training_close(State(state): State<AppState>, headers: HeaderMap, Path(symbol): Path<String>) -> Json<Value> {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let px = quotes.get(&symbol).and_then(|q| q.get("mark")).and_then(Value::as_f64).unwrap_or(0.0);
    let res = {
        let mut s = state.store.lock().await;
        let id = alloc_id(&mut s);
        let acc = s.training.entry(owner).or_default();
        if let Some(pos_idx) = acc.positions.iter().position(|p| p.get("symbol").and_then(Value::as_str) == Some(&symbol)) {
            let p = acc.positions.remove(pos_idx);
            let entry = p.get("entry").and_then(Value::as_f64).unwrap_or(px);
            let qty = p.get("qty").and_then(Value::as_f64).unwrap_or(0.0);
            let margin = p.get("margin").and_then(Value::as_f64).unwrap_or(0.0);
            let side = p.get("side").and_then(Value::as_str).unwrap_or("long");
            let exit = if px > 0.0 { px } else { entry };
            let pnl = if side == "long" { (exit - entry) * qty } else { (entry - exit) * qty };
            acc.wallet += (margin + pnl).max(0.0);
            acc.trades.insert(0, json!({
                "id": id,
                "symbol": symbol,
                "side": side,
                "qty": qty,
                "entry": entry,
                "exit": exit,
                "leverage": p.get("leverage").cloned().unwrap_or(json!(20)),
                "margin": margin,
                "pnl": pnl,
                "fees": 0.0,
                "funding": 0.0,
                "openedAt": p.get("openedAt").cloned().unwrap_or(json!(now_ms())),
                "closedAt": now_ms(),
            }));
        }
        training_json(acc, quotes)
    };
    persist_store(&state).await;
    Json(res)
}

async fn training_reverse(State(state): State<AppState>, headers: HeaderMap, Path(symbol): Path<String>) -> Json<Value> {
    training_close(State(state), headers, Path(symbol)).await
}

async fn training_exits(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(symbol): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let res = {
        let mut s = state.store.lock().await;
        let acc = s.training.entry(owner).or_default();
        if let Some(p) = acc.positions.iter_mut().find(|p| p.get("symbol").and_then(Value::as_str) == Some(&symbol)) {
            if let Some(obj) = p.as_object_mut() {
                if let Some(tp) = body.get("tp") { obj.insert("tp".into(), tp.clone()); }
                if let Some(sl) = body.get("sl") { obj.insert("sl".into(), sl.clone()); }
            }
        }
        training_json(acc, quotes)
    };
    persist_store(&state).await;
    Json(res)
}

async fn training_leverage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(symbol): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let lev = body.get("leverage").and_then(Value::as_i64).unwrap_or(20).clamp(1, 100);
    let res = {
        let mut s = state.store.lock().await;
        let acc = s.training.entry(owner).or_default();
        acc.leverage.insert(symbol, lev);
        training_json(acc, quotes)
    };
    persist_store(&state).await;
    Json(res)
}

async fn training_reset(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let res = {
        let mut s = state.store.lock().await;
        let next_run = s.training.get(&owner).map_or(1, |a| a.run + 1);
        let mut fresh = TrainingAccount::default();
        fresh.run = next_run;
        s.training.insert(owner, fresh.clone());
        training_json(&fresh, quotes)
    };
    persist_store(&state).await;
    Json(res)
}

async fn training_trades(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let trades = s.training.get(&owner).map(|a| a.trades.clone()).unwrap_or_default();
    Json(json!({ "trades": trades }))
}

#[cfg(test)]
mod relay_pipe_tests {
    use super::*;
    use tokio::net::TcpListener;

    /// An exchange that sends "tick" every 50 ms and notes when each text frame from the relay arrives.
    async fn fake_exchange() -> (String, Arc<std::sync::Mutex<Vec<Instant>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let got = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = got.clone();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (mut tx, mut rx) = ws.split();
            let mut tick = tokio::time::interval(Duration::from_millis(50));
            loop {
                tokio::select! {
                    _ = tick.tick() => { if tx.send(UpstreamMsg::text("tick")).await.is_err() { break; } }
                    m = rx.next() => match m {
                        Some(Ok(UpstreamMsg::Text(_))) => seen.lock().unwrap().push(Instant::now()),
                        Some(Ok(_)) => {}
                        _ => break,
                    },
                }
            }
        });
        (url, got)
    }

    /// A relay in front of `upstream`, as `pipe_ws` runs it; the address a page connects to.
    async fn relay_in_front_of(upstream: String, paced: bool) -> String {
        let doh = Doh::new().unwrap();
        let app = Router::new().route(
            "/ws",
            get(move |upgrade: WebSocketUpgrade| {
                let (doh, upstream) = (doh.clone(), upstream.clone());
                async move { upgrade.on_upgrade(move |socket| pipe_ws(socket, doh, upstream, paced)) }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("ws://{addr}/ws")
    }

    /// A page that sends twenty frames at once, then reads for `window`: how many ticks reached it.
    async fn ticks_while_sending_twenty(relay: &str, window: Duration) -> usize {
        let (mut page, _) = tokio_tungstenite::connect_async(relay).await.unwrap();
        for i in 0..20 {
            page.send(UpstreamMsg::text(format!("{{\"method\":\"SUBSCRIBE\",\"id\":{i}}}"))).await.unwrap();
        }
        let start = Instant::now();
        let mut ticks = 0;
        while let Some(left) = window.checked_sub(start.elapsed()) {
            match tokio::time::timeout(left, page.next()).await {
                Ok(Some(Ok(UpstreamMsg::Text(t)))) if t.as_str() == "tick" => ticks += 1,
                Ok(Some(Ok(_))) => {}
                _ => break,
            }
        }
        ticks
    }

    #[tokio::test]
    async fn binance_up_frames_are_paced_while_down_messages_keep_flowing() {
        let (exchange, got) = fake_exchange().await;
        let relay = relay_in_front_of(exchange, true).await;
        let ticks = ticks_while_sending_twenty(&relay, Duration::from_millis(900)).await;
        // 900 ms of a tick every 50 ms is about eighteen; a relay that stops reading the exchange while it waits shows a few.
        assert!(ticks >= 10, "the page got {ticks} ticks in 900 ms: the paced sending froze what comes down");
        assert_eq!(got.lock().unwrap().len(), 5, "five went up at once, the rest wait for their second");
    }

    #[tokio::test]
    async fn other_venues_up_frames_are_not_paced() {
        let (exchange, got) = fake_exchange().await;
        let relay = relay_in_front_of(exchange, false).await;
        let ticks = ticks_while_sending_twenty(&relay, Duration::from_millis(600)).await;
        assert!(ticks >= 6, "ticks reached the page: {ticks}");
        assert_eq!(got.lock().unwrap().len(), 20, "all twenty went up within the window");
    }
}

#[cfg(test)]
mod open_door_tests {
    use super::*;
    use std::io::{Read, Write};
    use tokio::net::TcpListener;

    /// A scratch data directory with a store, a dotfile and one market's files in it.
    fn data_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muara-door-{}-{}", std::process::id(), now_ms()));
        let market = dir.join("binance-perp").join("BTCUSDT");
        std::fs::create_dir_all(market.join("1m")).unwrap();
        std::fs::write(dir.join("muara-store.json"), "{\"workspaces\":{\"secret-owner\":{}}}").unwrap();
        std::fs::write(dir.join("tradoor-store.json"), "{}").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        std::fs::write(market.join("manifest.json"), "{\"market\":\"BTCUSDT\"}").unwrap();
        std::fs::write(market.join("1m").join("2026-09.tdc.gz"), [0x1f, 0x8b, 1, 2, 3]).unwrap();
        dir
    }

    /// The server as `main` mounts it, `/data` only; its address.
    async fn serve_data(dir: &std::path::Path) -> String {
        let app = Router::new().nest("/data", data_router(dir));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    /// A raw GET, so that a path is sent exactly as written (a client would tidy `..` away).
    async fn raw_get(base: &str, path: &str) -> (u16, Vec<u8>) {
        let base = base.to_string();
        let path = path.to_string();
        tokio::task::spawn_blocking(move || {
            let mut stream = std::net::TcpStream::connect(base.trim_start_matches("http://")).unwrap();
            write!(stream, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).unwrap();
            let text = String::from_utf8_lossy(&raw).to_string();
            let status = text.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            let body = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| raw[i + 4..].to_vec()).unwrap_or_default();
            (status, body)
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn data_serves_a_market_s_files_and_not_the_store() {
        let dir = data_dir();
        let base = serve_data(&dir).await;
        assert_eq!(raw_get(&base, "/data/muara-store.json").await.0, 404, "the store is not served");
        assert_eq!(raw_get(&base, "/data/tradoor-store.json").await.0, 404, "the legacy store is not served");
        assert_eq!(raw_get(&base, "/data/.env").await.0, 404, "a dotfile is not served");
        assert_eq!(raw_get(&base, "/data/").await.0, 404);
        assert_eq!(raw_get(&base, "/data/../x").await.0, 404);
        assert_eq!(raw_get(&base, "/data/binance-perp/BTCUSDT/../../muara-store.json").await.0, 404);
        assert_eq!(raw_get(&base, "/data/binance-perp/BTCUSDT/%2e%2e/%2e%2e/muara-store.json").await.0, 404);
        assert_eq!(raw_get(&base, "/data/binance-perp/BTCUSDT/1m/..%2f..%2f..%2fmuara-store.json").await.0, 404);
        assert_eq!(raw_get(&base, "/data/binance-perp/BTCUSDT").await.0, 404, "a directory is not listed");
        let (status, body) = raw_get(&base, "/data/binance-perp/BTCUSDT/manifest.json").await;
        assert_eq!((status, body.as_slice()), (200, &b"{\"market\":\"BTCUSDT\"}"[..]), "a manifest is still served");
        let (status, body) = raw_get(&base, "/data/binance-perp/BTCUSDT/1m/2026-09.tdc.gz?v=abc123").await;
        assert_eq!((status, body.as_slice()), (200, &[0x1f, 0x8b, 1, 2, 3][..]), "a partition is still served");
        assert_eq!(raw_get(&base, "/data/binance-perp/ETHUSDT/manifest.json").await.0, 404, "a market that is not archived is a plain 404");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `/proxy/http` as `proxy_call` runs it, in front of `client`; its address.
    async fn serve_proxy(client: reqwest::Client) -> String {
        let app = Router::new().route(
            "/proxy/http",
            axum::routing::any(move |method: Method, Query(q): Query<UrlQuery>, headers: HeaderMap, body: axum::body::Bytes| {
                let client = client.clone();
                async move { proxy_call(&client, method, &q.url, &headers, body).await }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    /// What a page's call for `target` through `/proxy/http` is answered with.
    async fn proxied_status(base: &str, target: &str) -> u16 {
        let url = reqwest::Url::parse_with_params(&format!("{base}/proxy/http"), &[("url", target)]).unwrap();
        reqwest::get(url).await.unwrap().status().as_u16()
    }

    /// A server on this machine that notes whether anything reached it.
    fn lair() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = reached.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ninside");
            }
        });
        (port, reached)
    }

    #[tokio::test]
    async fn the_proxy_refuses_this_machine_its_network_and_unlisted_hosts() {
        let doh = Doh::new().unwrap();
        let base = serve_proxy(guard::client_with(reqwest::Client::builder().dns_resolver(doh.public_resolver())).unwrap()).await;
        let (port, reached) = lair();
        assert_eq!(proxied_status(&base, &format!("http://127.0.0.1:{port}/")).await, 403, "loopback by address");
        assert_eq!(proxied_status(&base, &format!("https://127.0.0.1:{port}/")).await, 403);
        assert_eq!(proxied_status(&base, &format!("http://localhost:{port}/")).await, 403, "loopback by name");
        assert_eq!(proxied_status(&base, "https://10.0.0.1/").await, 403, "private network");
        assert_eq!(proxied_status(&base, "https://192.168.1.110/").await, 403);
        assert_eq!(proxied_status(&base, "https://[::1]/").await, 403);
        assert_eq!(proxied_status(&base, "https://example.com/").await, 403, "a public host that is not listed");
        assert_eq!(proxied_status(&base, "https://api.binance.com.evil.example/").await, 403, "a lookalike");
        assert_eq!(proxied_status(&base, "https://api.binance.com:3306/").await, 403, "another port");
        assert_eq!(proxied_status(&base, "ftp://api.binance.com/").await, 400);
        assert_eq!(proxied_status(&base, "not a url").await, 400);
        assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing reached the local server");
    }

    #[tokio::test]
    async fn a_name_that_resolves_home_is_refused_at_the_connection() {
        // The guard on the address, after the name is looked up: `localhost` answers loopback only, whatever host was asked.
        let (port, reached) = lair();
        let client = guard::client_with(reqwest::Client::builder().dns_resolver(Doh::new().unwrap().public_resolver())).unwrap();
        let err = client.get(format!("http://localhost:{port}/")).send().await.expect_err("no public address");
        assert!(err.is_connect() || err.is_request(), "{err}");
        assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing reached the local server");
    }

    #[tokio::test]
    async fn an_answer_over_eight_megabytes_is_a_bad_gateway() {
        let big = vec![b'x'; MAX_BODY + 1];
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                // No length declared: only the count stops it.
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(&big);
            }
        });
        let url = reqwest::Url::parse(&format!("http://{addr}/")).unwrap();
        let res = forward(&reqwest::Client::new(), Method::GET, url, &HeaderMap::new(), axum::body::Bytes::new()).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("too large"), "{}", String::from_utf8_lossy(&body));
    }

    #[tokio::test]
    async fn an_answer_within_the_cap_is_passed_on() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]");
            }
        });
        let url = reqwest::Url::parse(&format!("http://{addr}/")).unwrap();
        let res = forward(&reqwest::Client::new(), Method::GET, url, &HeaderMap::new(), axum::body::Bytes::new()).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(axum::body::to_bytes(res.into_body(), 64).await.unwrap().as_ref(), b"[]");
    }
}
