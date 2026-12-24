mod admin;
mod admission;
mod alert_watch;
mod alerts;
mod book_history;
mod catalog;
mod feeds;
mod dns;
mod gex;
mod options_feed;
mod options_flow;
mod guard;
mod idx;
mod liquidations;
mod logos;
mod messenger;
mod recorded_flow;
mod recorder;
mod recorder_engine;
mod relay_cache;
mod rule_watch;
mod store;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{Message as ClientMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::handler::Handler;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as UpstreamMsg;
use tower_http::services::{ServeDir, ServeFile};
use muara_venues::binance;

use crate::admission::{as_feed_caller, Admission, Busy, Caller, MAX_WORKSPACES_PER_OWNER};
use crate::catalog::Catalog;
use crate::feeds::{
    FeedKlineQuery, FeedLiqHeatQuery, FeedObHeatQuery, FeedOrderFlowQuery, FeedClient, LargeTradesQuery, MarketDerivedQuery, MarketListQuery,
};
use crate::dns::Doh;
use crate::gex::{GexQuery, GexStore};
use crate::options_feed::{pack_options_heatmap_bin, OptionsHeatQuery, OptionsStore};
use crate::liquidations::LiquidationStore;
use crate::relay_cache::{Kept, Pace, Relay, MAX_BODY, MAX_UP_MESSAGE};
use crate::store::{
    alloc_id, json_exceeds_depth, load_store_with_legacy, now_ms, CommitError, StoreData, StoreFile, StoredWorkspace,
    TrainingAccount, MAX_JSON_DEPTH,
};
#[cfg(test)]
use crate::store::{MAX_ALERT_BYTES, MAX_ALERT_LOG_PER_OWNER, MAX_OTHER_ALERTS_PER_OWNER, MAX_PRICE_ALERTS_PER_OWNER};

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
    /// Bytes of recordings allowed before recording pauses (4 GB). Recording also
    /// pauses under 512 MB of free disk, whatever this says.
    #[arg(long, env = "MUARA_RECORD_MAX_BYTES", default_value_t = 4 * 1024 * 1024 * 1024)]
    record_max_bytes: u64,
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
    options: Arc<OptionsStore>,
    feeds: Arc<FeedClient>,
    idx: Arc<idx::IdxFeed>,
    relay: Arc<Relay>,
    admin: Arc<admin::Admin>,
    recorder: Arc<recorder::Recorder>,
    store_file: Arc<StoreFile>,
    store: Arc<Mutex<StoreData>>,
    admission: Arc<Admission>,
    addr_key: Arc<alerts::AddrKey>,
    messenger: Arc<messenger::Messenger>,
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

/// Change `owner`'s data and keep it; the file follows within a second (`StoreFile`).
/// `change` returning `Err` answers with that and keeps nothing. A change the store
/// could not read back is undone and answers 500. A disk that fails later takes
/// nothing back: it shows in `/api/health`. A change that leaves the owner's data
/// as it was is answered and not saved.
/// For changes that add nothing: deleting and stopping are never refused.
async fn save<T>(state: &AppState, owner: &str, change: impl FnOnce(&mut StoreData) -> Result<T, Response>) -> Result<T, Response> {
    save_for(state, owner, None, change).await
}

/// `save` for a change that may add data or a new owner: held to `Admission`.
async fn save_added<T>(state: &AppState, who: &Caller, change: impl FnOnce(&mut StoreData) -> Result<T, Response>) -> Result<T, Response> {
    save_by(state, who, |s| state.admission.write(s, who, change)).await
}

/// `save` for a change that `who` was charged for inside `change`: a save that
/// fails gives the charge back.
async fn save_by<T>(state: &AppState, who: &Caller, change: impl FnOnce(&mut StoreData) -> Result<T, Response>) -> Result<T, Response> {
    save_for(state, &who.owner, Some(who), change).await
}

async fn save_for<T>(state: &AppState, owner: &str, who: Option<&Caller>, change: impl FnOnce(&mut StoreData) -> Result<T, Response>) -> Result<T, Response> {
    match state.store_file.commit(&state.store, owner, change).await {
        Ok(out) => {
            alerts::note_seen(state, owner).await;
            Ok(out)
        }
        Err(CommitError::Refused(answer)) => Err(answer),
        Err(CommitError::Save(e)) => {
            if let Some(who) = who {
                state.admission.refund(who);
            }
            let path = state.store_file.path().display();
            tracing::error!(path = %path, error = %e, "failed to persist store");
            eprintln!("failed to persist store {path}: {e}");
            Err(save_failed(&e))
        }
    }
}

fn save_failed(e: &std::io::Error) -> Response {
    use std::io::ErrorKind::{QuotaExceeded, StorageFull};
    let (status, why) = if matches!(e.kind(), StorageFull | QuotaExceeded) {
        (StatusCode::INSUFFICIENT_STORAGE, "the server's disk is full; the change was not saved")
    } else {
        (StatusCode::INTERNAL_SERVER_ERROR, "the server could not save; the change was not saved")
    };
    (status, Json(json!({ "error": why }))).into_response()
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
    let logos_http = logos::client_with(reqwest::Client::builder().dns_resolver(doh.public_resolver()))?;
    let logos = Arc::new(logos::Logos::new(logos_http, cli.data_dir.clone()));
    let gex = Arc::new(GexStore::new(http.clone()));
    let options = Arc::new(OptionsStore::new(http.clone(), &cli.data_dir));
    let feeds = Arc::new(FeedClient::new(http.clone()));
    let idx = idx::IdxFeed::start(Arc::clone(&doh));
    let relay = Relay::new(&doh)?;

    let store_path = cli.data_dir.join("muara-store.json");
    let legacy_store = cli.data_dir.join("tradoor-store.json");
    let mut initial_store = load_store_with_legacy(&store_path, &legacy_store).map_err(|e| {
        tracing::error!(
            path = %store_path.display(),
            error = %e,
            "refusing to start because store could not be loaded safely"
        );
        anyhow::anyhow!(
            "refusing to start because store {} could not be loaded safely: {e}",
            store_path.display()
        )
    })?;
    let addr_key = Arc::new(alerts::AddrKey::load_or_create(&cli.data_dir)?);
    alerts::hide_stored_addrs(&mut initial_store, &addr_key, &store_path);
    let store = Arc::new(Mutex::new(initial_store));
    let store_file = Arc::new(StoreFile::new(store_path));

    let recorder = recorder::Recorder::load(&cli.data_dir, cli.record_max_bytes);
    recorder.set_doh(Arc::clone(&doh));
    recorder.attach_catalog(Arc::clone(&catalog));
    recorder.keep_pruning();
    let admin = start_admin(&recorder, cli.admin_password.clone()).await;
    options.start_background_recorder(Arc::clone(&doh), Arc::clone(&recorder));
    let messenger = messenger::Messenger::load(&cli.data_dir);

    let state = AppState {
        doh,
        http,
        proxy_http: page_http,
        catalog,
        liq,
        logos,
        gex,
        options,
        feeds,
        idx,
        relay,
        admin,
        recorder: Arc::clone(&recorder),
        store_file,
        store,
        admission: Arc::default(),
        addr_key,
        messenger,
    };

    let store_keep = (Arc::clone(&state.store_file), Arc::clone(&state.store));
    alerts::keep_expiring(state.clone());
    let (watched, watched_file, watched_doh) = (Arc::clone(&state.store), Arc::clone(&state.store_file), Arc::clone(&state.doh));
    let (ruled, ruled_file, ruled_http) = (Arc::clone(&state.store), Arc::clone(&state.store_file), state.http.clone());
    let app = app(state, &cli.data_dir, &cli.web_dir);

    let addr = SocketAddr::new(cli.host, cli.port);
    println!("Muara (DoH Local Server) running at http://{}:{}/", cli.host, cli.port);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    // Watched once the port is ours, so a second start on the same store fires nothing.
    let watcher = alert_watch::spawn(watched, watched_file, watched_doh, alert_watch::Timings::default());
    let rules = rule_watch::spawn(ruled, ruled_file, ruled_http, rule_watch::Timings::default());
    // They stop first: what they still have to keep goes out with the last save.
    let shutdown = async move {
        let how = shutdown_signal().await;
        tokio::join!(watcher.stop(), rules.stop());
        how
    };
    serve(listener, app, recorder, Some(store_keep), shutdown).await?;
    Ok(())
}

/// The admin guard, with the recorder started from its saved config only when a
/// password is set: without one nothing records.
async fn start_admin(recorder: &Arc<recorder::Recorder>, password: String) -> Arc<admin::Admin> {
    let admin = admin::Admin::new(Some(password));
    recorder.start_saved(admin.configured()).await;
    admin
}

/// Every route the server answers, with its headers.
fn app(state: AppState, data_dir: &std::path::Path, web_dir: &std::path::Path) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/presence", post(messenger::presence_ping))
        .route("/announcement", get(|| async { Json(json!({ "announcement": null })) }))
        .route(
            "/messenger",
            get(messenger::read).post(messenger::send.layer(DefaultBodyLimit::max(messenger::MAX_BODY))),
        )
        .route("/messenger/{id}/report", post(messenger::report))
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
        .route("/alerts", get(alerts::list).post(alerts::create).delete(alerts::clear))
        .route("/alerts/restart", post(alerts::restart))
        .route("/alerts/log", delete(alerts::clear_log))
        .route("/alerts/{id}", delete(alerts::delete).patch(alerts::patch.layer(DefaultBodyLimit::max(alerts::MAX_PATCH_BODY))))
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
        .route("/options/heatmap", get(options_heatmap))
        .route("/feeds/kline", get(feed_kline))
        .route("/feeds/liq-heatmap", get(feed_liq_heatmap))
        .route("/feeds/liquidity-heatmap", get(feed_liquidity_heatmap))
        .route("/feeds/orderflow", get(feed_orderflow))
        .route("/book-history", get(book_history::route))
        .route("/recorded/orderflow", get(recorded_flow::orderflow))
        .route("/recorded/large-trades", get(recorded_flow::large_trades))
        .route("/feeds/market-list", get(feed_market_list))
        .route("/feeds/large-trades", get(feed_large_trades))
        .route("/feeds/market-derived", get(feed_market_derived))
        .route("/logo", get(|State(state): State<AppState>, Query(q): Query<logos::LogoQuery>| async move { state.logos.get(&q.url).await }))
        .route("/feeds/market-exchanges", get(feed_market_exchanges))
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
        .route(
            "/relay/rest",
            get(relay_rest).post(relay_rest_post.layer(DefaultBodyLimit::max(relay_cache::MAX_POST))),
        )
        .route("/relay/ws", get(relay_ws))
        .route("/admin/session", get(admin::session))
        .route("/admin/login", post(admin::login))
        .route("/admin/logout", post(admin::logout))
        .route("/admin/recorder", get(admin::recorder).put(admin::save))
        .route("/admin/recorder/preview", post(admin::preview))
        .route("/admin/recorder/prune", post(admin::prune))
        .route("/admin/options-recorder", get(admin::options_recorder).put(admin::save_options_recorder))
        .route("/admin/options-recorder/prune", post(admin::prune_options_recorder))
        .layer(middleware::from_fn_with_state(state.clone(), write_rate))
        .with_state(state.clone());

    let data = data_router(data_dir);
    let index = ServeFile::new(web_dir.join("index.html"))
        .precompressed_br()
        .precompressed_gzip();
    let static_web = ServeDir::new(&web_dir)
        .precompressed_br()
        .precompressed_gzip()
        .fallback(index);

    Router::new()
        .route("/proxy/http", axum::routing::any(proxy_http))
        .route("/proxy/ws", get(proxy_ws))
        .route("/data/rec/{venue}/{symbol}/index.json", get(admin::index))
        .nest("/api", api)
        .nest("/data", data)
        .fallback_service(static_web)
        .layer(middleware::from_fn(cors_and_headers))
        .with_state(state)
}

/// The routes that save to the store, which one address may call only so often.
/// Not `PATCH /alerts/{id}`: it is a stop, a trigger report or an edit, and only
/// an edit counts, which `alerts::patch` asks once it has read the body. A stop
/// turned away would leave an alert running that its owner wants stopped.
fn is_store_write(method: &Method, path: &str) -> bool {
    if !matches!(*method, Method::POST | Method::PUT | Method::PATCH) {
        return false;
    }
    let path = path.strip_prefix("/api").unwrap_or(path);
    let area = path.trim_start_matches('/').split('/').next().unwrap_or("");
    if *method == Method::PATCH && area == "alerts" {
        return false;
    }
    matches!(area, "account" | "workspaces" | "drawings" | "alerts" | "scripts" | "journal" | "training") && path != "/journal/sync"
}

/// Hold an address that is not this machine to `MAX_WRITES_PER_WINDOW` store
/// writes a minute: past it, 429 before the request is read or the store touched.
async fn write_rate(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let peer = req.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0);
    if let Some(peer) = peer.filter(|_| is_store_write(req.method(), req.uri().path())) {
        if !admin::is_local(req.headers(), peer) && !state.admission.allow_write(admission::rate_key(admin::caller(req.headers(), peer))) {
            return admission::too_many_saves();
        }
    }
    next.run(req).await
}

/// How a shutdown was asked for, which says how much time there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shutdown {
    /// Ctrl-C, SIGTERM: a supervisor waits 10 s before it kills.
    Graceful,
    /// The console is closing, the user logs off or Windows shuts down: the system ends
    /// the process about 5 s after, so the store is saved first.
    #[cfg_attr(not(windows), allow(dead_code))] // Only Windows signals ask for it.
    Hurried,
}

impl From<()> for Shutdown {
    fn from((): ()) -> Self {
        Self::Graceful
    }
}

/// What a shutdown may take, in order: the drain (open requests, the recorder) and the
/// store's save each have their own time, so a request that will not finish cannot
/// leave the save without any.
#[derive(Clone, Copy)]
struct WindDown {
    /// Save the store before the drain too, for when the process may be cut short.
    flush_first: Option<Duration>,
    /// The longest the drain takes.
    drain: Duration,
    /// All of it, counted from the start: the final save gets what is left of it...
    total: Duration,
    /// ...and never less than this.
    flush_min: Duration,
}

impl WindDown {
    fn of(how: Shutdown) -> Self {
        match how {
            // Under the 10 s a supervisor waits before it kills.
            Shutdown::Graceful => Self { flush_first: None, drain: Duration::from_secs(7), total: Duration::from_secs(9), flush_min: Duration::from_secs(2) },
            Shutdown::Hurried => Self {
                flush_first: Some(Duration::from_secs(2)),
                drain: Duration::from_millis(1500),
                total: Duration::from_millis(4500),
                flush_min: Duration::from_millis(500),
            },
        }
    }
}

/// Run the drain, then the final save, each under its own limit; the save always runs.
async fn wind_down<D, F, Fut>(plan: WindDown, drain: D, flush: F)
where
    D: std::future::Future<Output = ()>,
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let started = Instant::now();
    if let Some(first) = plan.flush_first {
        if tokio::time::timeout(first, flush()).await.is_err() {
            tracing::warn!("the first save at shutdown took too long");
        }
    }
    if tokio::time::timeout(plan.drain, drain).await.is_err() {
        tracing::warn!("the drain at shutdown took too long; closing anyway");
    }
    // The last requests are answered: what they changed goes to disk before the process ends.
    let left = plan.total.saturating_sub(started.elapsed()).max(plan.flush_min);
    if tokio::time::timeout(left, flush()).await.is_err() {
        tracing::warn!("the final save at shutdown took too long; closing anyway");
    }
}

/// Serve `app` until `shutdown` resolves, then take no more requests and have the
/// recorder and the store write what they still hold.
async fn serve<S: Into<Shutdown>>(
    listener: tokio::net::TcpListener,
    app: Router,
    recorder: Arc<recorder::Recorder>,
    store: Option<(Arc<StoreFile>, Arc<Mutex<StoreData>>)>,
    shutdown: impl std::future::Future<Output = S>,
) -> std::io::Result<()> {
    let (drain, drained) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            let _ = drained.await;
        })
        .into_future();
    tokio::pin!(server);
    let how = tokio::select! {
        res = &mut server => return res,
        how = shutdown => how.into(),
    };
    let _ = drain.send(());
    let flush = || async {
        if let Some((file, data)) = &store {
            if let Err(e) = file.flush(data).await {
                tracing::error!(error = %e, "the store could not be saved at shutdown");
                eprintln!("the store could not be saved at shutdown: {e}");
            }
        }
    };
    wind_down(
        WindDown::of(how),
        async {
            let _ = tokio::join!(recorder.stop_all(), &mut server);
        },
        flush,
    )
    .await;
    Ok(())
}

/// Ctrl-C, or the SIGTERM a restart sends; on Windows also Ctrl-Break and the
/// console closing, the user logging off, the system shutting down.
async fn shutdown_signal() -> Shutdown {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
        Shutdown::Graceful
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut term) => {
                term.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
        Shutdown::Graceful
    };
    #[cfg(windows)]
    let terminate = windows_shutdown();
    #[cfg(not(any(unix, windows)))]
    let terminate = std::future::pending::<Shutdown>();
    tokio::select! {
        how = ctrl_c => how,
        how = terminate => how,
    }
}

/// The ways Windows ends a process other than Ctrl-C. For close, logoff and shutdown
/// `tokio` holds the system's handler until the process ends, which the system does
/// after a few seconds: `Shutdown::Hurried`.
#[cfg(windows)]
async fn windows_shutdown() -> Shutdown {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff, ctrl_shutdown};
    let brk = async {
        match ctrl_break() {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    let close = async {
        match ctrl_close() {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    let logoff = async {
        match ctrl_logoff() {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    let shutdown = async {
        match ctrl_shutdown() {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        () = brk => Shutdown::Graceful,
        () = close => Shutdown::Hurried,
        () = logoff => Shutdown::Hurried,
        () = shutdown => Shutdown::Hurried,
    }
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
    let path = req.uri().path();
    let is_admin = path == "/api/admin" || path.starts_with("/api/admin/");
    if req.method() == Method::OPTIONS {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NO_CONTENT;
        if !is_admin {
            let h = r.headers_mut();
            h.insert("access-control-allow-origin", HeaderValue::from_static("*"));
            h.insert("access-control-allow-methods", HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"));
            h.insert("access-control-allow-headers", HeaderValue::from_static("*"));
        }
        return r;
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if is_admin {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else {
        h.insert("access-control-allow-origin", HeaderValue::from_static("*"));
        h.insert("access-control-expose-headers", HeaderValue::from_static("*"));
    }
    res
}

/// `store` is "failing" while the last save of the store file failed: what was
/// answered since waits in memory and goes to disk once the disk takes it.
async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let store = if state.store_file.is_failing() { "failing" } else { "ok" };
    Json(json!({ "ok": true, "db": true, "doh": true, "store": store }))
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
    venues: Option<String>,
}

const DEFAULT_OI_VENUES: [&str; 5] = ["binance-usdt", "bybit-usdt", "okx-usdt", "binance-usd", "okx-usd"];
const OI_MAX_BUCKETS: usize = 500;
const BYBIT_OI_PAGE_LIMIT: usize = 200;
const OKX_OI_PAGE_LIMIT: usize = 100;
const OI_MAX_PAGES: usize = 8;

struct OiEndpoints {
    binance_usdt: String,
    binance_usd: String,
    bybit: String,
    okx: String,
}

impl Default for OiEndpoints {
    fn default() -> Self {
        Self {
            binance_usdt: "https://fapi.binance.com".into(),
            binance_usd: "https://dapi.binance.com".into(),
            bybit: "https://api.bybit.com".into(),
            okx: "https://www.okx.com".into(),
        }
    }
}

#[derive(Clone, Copy)]
struct OiPeriod {
    binance: &'static str,
    bybit: &'static str,
    okx: &'static str,
    ms: i64,
}

fn oi_period(step: i64) -> OiPeriod {
    match step {
        s if s <= 300_000 => OiPeriod { binance: "5m", bybit: "5min", okx: "5m", ms: 300_000 },
        s if s <= 900_000 => OiPeriod { binance: "15m", bybit: "15min", okx: "15m", ms: 900_000 },
        s if s <= 1_800_000 => OiPeriod { binance: "30m", bybit: "30min", okx: "30m", ms: 1_800_000 },
        _ => OiPeriod { binance: "1h", bybit: "1h", okx: "1H", ms: 3_600_000 },
    }
}

fn parse_oi_venues(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return DEFAULT_OI_VENUES.iter().map(|s| (*s).to_string()).collect();
    };
    let mut out = Vec::new();
    for token in raw.split(',') {
        let v = token.trim().to_ascii_lowercase();
        if !v.is_empty() && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

fn oi_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        .filter(|n| n.is_finite() && *n > 0.0)
}

fn oi_i64(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
}

async fn fetch_venue_oi(
    http: &reqwest::Client,
    endpoints: &OiEndpoints,
    venue: &str,
    coin: &str,
    period: OiPeriod,
    min_t: i64,
) -> Option<std::collections::BTreeMap<i64, f64>> {
    // Track (raw_ts, oi) per aligned bucket so newest sample wins regardless of exchange ordering.
    let mut by_bucket: std::collections::BTreeMap<i64, (i64, f64)> = std::collections::BTreeMap::new();
    let push = |map: &mut std::collections::BTreeMap<i64, (i64, f64)>, ts: i64, oi: f64| {
        if ts < min_t {
            return;
        }
        let bucket = ts.div_euclid(period.ms) * period.ms;
        match map.get_mut(&bucket) {
            Some((prev_ts, prev_oi)) if ts >= *prev_ts => {
                *prev_ts = ts;
                *prev_oi = oi;
            }
            None => {
                map.insert(bucket, (ts, oi));
            }
            _ => {}
        }
    };

    match venue {
        "binance-usdt" => {
            let url = format!(
                "{}/futures/data/openInterestHist?symbol={coin}USDT&period={}&limit=500",
                endpoints.binance_usdt, period.binance
            );
            let resp = http.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let arr = resp.json::<Vec<Value>>().await.ok()?;
            for item in arr {
                let (Some(ts), Some(oi)) = (item.get("timestamp").and_then(oi_i64), item.get("sumOpenInterest").and_then(oi_f64)) else {
                    continue;
                };
                push(&mut by_bucket, ts, oi);
            }
        }
        "binance-usd" => {
            let url = format!(
                "{}/futures/data/openInterestHist?pair={coin}USD&contractType=PERPETUAL&period={}&limit=500",
                endpoints.binance_usd, period.binance
            );
            let resp = http.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let arr = resp.json::<Vec<Value>>().await.ok()?;
            for item in arr {
                // On Binance COIN-M (`dapi`), `sumOpenInterestValue` is in base coins (`sumOpenInterest` is contracts).
                let (Some(ts), Some(oi)) = (item.get("timestamp").and_then(oi_i64), item.get("sumOpenInterestValue").and_then(oi_f64)) else {
                    continue;
                };
                push(&mut by_bucket, ts, oi);
            }
        }
        "bybit-usdt" => {
            let base_url = format!(
                "{}/v5/market/open-interest?category=linear&symbol={coin}USDT&intervalTime={}&limit={BYBIT_OI_PAGE_LIMIT}",
                endpoints.bybit, period.bybit
            );
            let mut cursor: Option<String> = None;
            for _ in 0..OI_MAX_PAGES {
                let Ok(mut url) = reqwest::Url::parse(&base_url) else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                if let Some(ref c) = cursor {
                    url.query_pairs_mut().append_pair("cursor", c);
                }
                let Ok(resp) = http.get(url).send().await else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                if !resp.status().is_success() {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                }
                let Ok(body) = resp.json::<Value>().await else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                if body.get("retCode").and_then(Value::as_i64) != Some(0) {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                }
                let Some(list) = body.pointer("/result/list").and_then(Value::as_array) else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                let before_len = by_bucket.len();
                let mut oldest_ts: Option<i64> = None;
                for item in list {
                    let (Some(ts), Some(oi)) = (item.get("timestamp").and_then(oi_i64), item.get("openInterest").and_then(oi_f64)) else {
                        continue;
                    };
                    oldest_ts = Some(oldest_ts.map_or(ts, |o| o.min(ts)));
                    push(&mut by_bucket, ts, oi);
                }
                if by_bucket.len() >= OI_MAX_BUCKETS || by_bucket.len() == before_len {
                    break;
                }
                if oldest_ts.is_some_and(|o| o <= min_t) {
                    break;
                }
                let next_cursor = body
                    .pointer("/result/nextPageCursor")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if next_cursor.is_none() || next_cursor == cursor {
                    break;
                }
                cursor = next_cursor;
            }
        }
        "okx-usdt" | "okx-usd" => {
            let suffix = if venue == "okx-usdt" { "USDT-SWAP" } else { "USD-SWAP" };
            let base_url = format!(
                "{}/api/v5/rubik/stat/contracts/open-interest-history?instId={coin}-{suffix}&period={}&limit={OKX_OI_PAGE_LIMIT}",
                endpoints.okx, period.okx
            );
            let mut end: Option<i64> = None;
            for _ in 0..OI_MAX_PAGES {
                let Ok(mut url) = reqwest::Url::parse(&base_url) else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                if let Some(e) = end {
                    url.query_pairs_mut().append_pair("end", &e.to_string());
                }
                let Ok(resp) = http.get(url).send().await else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                if !resp.status().is_success() {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                }
                let Ok(body) = resp.json::<Value>().await else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                if body.get("code").and_then(Value::as_str) != Some("0") {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                }
                let Some(rows) = body.get("data").and_then(Value::as_array) else {
                    if by_bucket.is_empty() {
                        return None;
                    }
                    break;
                };
                let before_len = by_bucket.len();
                let mut oldest_ts: Option<i64> = None;
                for row in rows {
                    let Some(arr) = row.as_array() else { continue };
                    if arr.len() < 3 {
                        continue;
                    }
                    // OKX open-interest-history row: [ts, oi_contracts, oi_ccy (base coins), oi_usd].
                    let (Some(ts), Some(oi)) = (oi_i64(&arr[0]), oi_f64(&arr[2])) else {
                        continue;
                    };
                    oldest_ts = Some(oldest_ts.map_or(ts, |o| o.min(ts)));
                    push(&mut by_bucket, ts, oi);
                }
                if by_bucket.len() >= OI_MAX_BUCKETS || rows.len() < OKX_OI_PAGE_LIMIT || by_bucket.len() == before_len {
                    break;
                }
                let Some(oldest) = oldest_ts else { break };
                if oldest <= min_t {
                    break;
                }
                let next_end = oldest.saturating_sub(1);
                if end.is_some_and(|prev| next_end >= prev) || next_end < min_t {
                    break;
                }
                end = Some(next_end);
            }
        }
        _ => return None,
    }

    while by_bucket.len() > OI_MAX_BUCKETS {
        by_bucket.pop_first();
    }
    if by_bucket.is_empty() {
        return None;
    }
    Some(by_bucket.into_iter().map(|(k, (_, v))| (k, v)).collect())
}

async fn query_open_interest(http: &reqwest::Client, endpoints: &OiEndpoints, q: OiQuery) -> Value {
    let coin: String = q.coin.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    let requested = parse_oi_venues(q.venues.as_deref());
    if coin.is_empty() || requested.is_empty() {
        return json!({
            "time": [],
            "open": [],
            "high": [],
            "low": [],
            "close": [],
            "venues": [],
            "requested": requested,
            "missing": requested,
        });
    }
    let period = oi_period(q.step.unwrap_or(300_000));
    let min_t = q.from.unwrap_or(0);

    let results = futures_util::future::join_all(requested.iter().map(|venue| {
        let coin = coin.clone();
        async move { (venue.clone(), fetch_venue_oi(http, endpoints, venue, &coin, period, min_t).await) }
    }))
    .await;

    let mut included_names = Vec::new();
    let mut included_series = Vec::new();
    let mut missing = Vec::new();
    for (venue, series) in results {
        match series {
            Some(map) if !map.is_empty() => {
                included_names.push(venue);
                included_series.push(map);
            }
            _ => missing.push(venue),
        }
    }

    let mut time = Vec::new();
    let mut open = Vec::new();
    let mut high = Vec::new();
    let mut low = Vec::new();
    let mut close = Vec::new();

    if let Some((first, rest)) = included_series.split_first() {
        // Intersect aligned timestamps across all included venues so differing lookback
        // depths never inject artificial step-function jumps into the aggregated series.
        for (&ts, &first_oi) in first {
            let mut sum = first_oi;
            let mut complete = true;
            for other in rest {
                if let Some(&v) = other.get(&ts) {
                    sum += v;
                } else {
                    complete = false;
                    break;
                }
            }
            if complete && sum > 0.0 {
                time.push(ts);
                open.push(sum);
                high.push(sum);
                low.push(sum);
                close.push(sum);
            }
        }
    }

    json!({
        "time": time,
        "open": open,
        "high": high,
        "low": low,
        "close": close,
        "venues": included_names,
        "requested": requested,
        "missing": missing,
    })
}

async fn open_interest(State(state): State<AppState>, Query(q): Query<OiQuery>) -> Json<Value> {
    Json(query_open_interest(&state.http, &OiEndpoints::default(), q).await)
}

async fn liquidations(State(state): State<AppState>, Path(ticker): Path<String>) -> Json<Value> {
    Json(state.liq.query(&ticker).await)
}

async fn gex_levels(State(state): State<AppState>, Query(q): Query<GexQuery>) -> Json<Value> {
    Json(state.gex.query(q).await)
}

async fn options_heatmap(State(state): State<AppState>, Query(q): Query<OptionsHeatQuery>) -> Response {
    let resp = state.options.query(&q).await;
    if q.format.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("bin")) {
        let bytes = pack_options_heatmap_bin(resp.step, resp.spot, &resp.columns);
        let venues = resp.venues_used.join(",");
        let dealer_pct = format!("{:.1}", resp.dealer_pct);
        return (
            [
                (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                (header::CACHE_CONTROL, "no-store".to_string()),
                (
                    header::HeaderName::from_static("x-options-venues"),
                    venues,
                ),
                (
                    header::HeaderName::from_static("x-options-dealer-pct"),
                    dealer_pct,
                ),
            ],
            bytes,
        )
            .into_response();
    }
    Json(OptionsStore::to_json(&resp)).into_response()
}

// The feed routes below answer from what is held where they can; a read that has to go to the data
// providers is counted against the caller (`UpstreamLimiter`) and answers 429 `busy` when over.

async fn feed_kline(State(state): State<AppState>, who: Caller, Query(q): Query<FeedKlineQuery>) -> Result<Json<Value>, Busy> {
    Ok(Json(as_feed_caller(&who, state.feeds.kline(q)).await?))
}

async fn feed_market_list(State(state): State<AppState>, who: Caller, Query(q): Query<MarketListQuery>) -> Result<Json<Value>, Busy> {
    Ok(Json(as_feed_caller(&who, state.feeds.market_list(q)).await?))
}

async fn feed_market_derived(State(state): State<AppState>, who: Caller, Query(q): Query<MarketDerivedQuery>) -> Result<Json<Value>, Busy> {
    Ok(Json(as_feed_caller(&who, state.feeds.market_derived(q)).await?))
}

async fn feed_large_trades(State(state): State<AppState>, who: Caller, Query(q): Query<LargeTradesQuery>) -> Result<Json<Value>, Busy> {
    Ok(Json(as_feed_caller(&who, state.feeds.large_trades(q)).await?))
}

async fn feed_market_exchanges(State(state): State<AppState>, who: Caller) -> Result<Json<Value>, Busy> {
    Ok(Json(as_feed_caller(&who, state.feeds.market_exchanges()).await?))
}

async fn feed_liq_heatmap(
    State(state): State<AppState>,
    who: Caller,
    Query(q): Query<FeedLiqHeatQuery>,
) -> Result<Json<Value>, Busy> {
    Ok(Json(as_feed_caller(&who, state.feeds.liq_heatmap(q)).await?))
}

async fn feed_liquidity_heatmap(
    State(state): State<AppState>,
    who: Caller,
    headers: HeaderMap,
    Query(q): Query<FeedObHeatQuery>,
) -> Response {
    let binary = q.format.as_deref() == Some("bin");
    let include_mids = q.mids.as_deref().is_some_and(|m| matches!(m, "1" | "true"));
    if binary {
        let accept = headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok());
        let (enc, body) = match as_feed_caller(&who, state.feeds.liquidity_heatmap_bin(q, include_mids, accept)).await {
            Ok(v) => v,
            Err(busy) => return busy.into_response(),
        };
        let mut resp = (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CACHE_CONTROL, "no-store"),
                (header::VARY, "Accept-Encoding"),
            ],
            body.to_vec(),
        )
            .into_response();
        if let Some(enc) = enc {
            if let Ok(val) = HeaderValue::from_str(enc) {
                resp.headers_mut().insert(header::CONTENT_ENCODING, val);
            }
        }
        return resp;
    }
    let v = match as_feed_caller(&who, state.feeds.liquidity_heatmap(q)).await {
        Ok(v) => v,
        Err(busy) => return busy.into_response(),
    };
    Json(v).into_response()
}

async fn feed_orderflow(
    State(state): State<AppState>,
    who: Caller,
    Query(q): Query<FeedOrderFlowQuery>,
) -> Response {
    // As the JSON the feed client keeps: no parsing it again for each answer.
    let body = match as_feed_caller(&who, state.feeds.orderflow(q)).await {
        Ok(body) => body,
        Err(busy) => return busy.into_response(),
    };
    ([(header::CONTENT_TYPE, "application/json")], Body::from(axum::body::Bytes::copy_from_slice(&body))).into_response()
}

// ------------------------------------------------------------------ Workspaces & Favourites

async fn fav_list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let s = state.store.lock().await;
    let kinds = s.favourites.get(&owner).cloned().unwrap_or_default();
    Json(json!({ "kinds": kinds }))
}

fn bad_depth_response() -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": format!("JSON nesting exceeds maximum depth of {MAX_JSON_DEPTH}") })),
    )
}

async fn fav_add(State(state): State<AppState>, who: Caller, Path(kind): Path<String>) -> Response {
    let owner = who.owner.clone();
    let saved = save_added(&state, &who, |s| {
        let list = s.favourites.entry(owner).or_default();
        if !list.contains(&kind) {
            list.push(kind);
        }
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(answer) => answer,
    }
}

async fn fav_remove(State(state): State<AppState>, headers: HeaderMap, Path(kind): Path<String>) -> Response {
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        if let Some(list) = s.favourites.get_mut(&owner) {
            list.retain(|k| k != &kind);
        }
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(answer) => answer,
    }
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
    Json(json!({ "layouts": layouts, "max": MAX_WORKSPACES_PER_OWNER }))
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
    who: Caller,
    Path(id): Path<String>,
    Json(body): Json<WsPut>,
) -> Response {
    // WsPut itself is 1 level of JSON object around `doc`, so cap `doc` at MAX_JSON_DEPTH - 1.
    if json_exceeds_depth(&body.doc, MAX_JSON_DEPTH - 1) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let saved = save_added(&state, &who, |s| {
        let map = s.workspaces.entry(owner).or_default();
        if let Some(cur) = map.get_mut(&id) {
            if cur.version == body.version || body.version == 0 {
                cur.name = body.name;
                cur.doc = body.doc;
                cur.version += 1;
                cur.updated_at = now_ms();
                Ok((StatusCode::OK, json!({ "version": cur.version })))
            } else {
                Err((
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "workspace changed", "doc": cur.doc, "version": cur.version })),
                )
                    .into_response())
            }
        } else {
            if id != "default" && map.keys().filter(|key| *key != "default").count() >= MAX_WORKSPACES_PER_OWNER {
                return Err((
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({ "error": format!("workspace limit reached ({MAX_WORKSPACES_PER_OWNER} per owner)") })),
                )
                    .into_response());
            }
            let v = 1;
            map.insert(
                id,
                StoredWorkspace {
                    name: body.name,
                    doc: body.doc,
                    version: v,
                    updated_at: now_ms(),
                    ..Default::default()
                },
            );
            Ok((StatusCode::CREATED, json!({ "version": v })))
        }
    })
    .await;
    match saved {
        Ok((status, payload)) => (status, Json(payload)).into_response(),
        Err(answer) => answer,
    }
}

async fn ws_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        if let Some(map) = s.workspaces.get_mut(&owner) {
            map.remove(&id);
        }
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => Json(json!({ "id": id })).into_response(),
        Err(answer) => answer,
    }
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
    who: Caller,
    Query(q): Query<DrawingScope>,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let chart = q.chart.unwrap_or_else(|| "candles".into());
    let saved = save_added(&state, &who, |s| {
        let id = alloc_id(s);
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
        Ok(d)
    })
    .await;
    match saved {
        Ok(drawing) => (StatusCode::CREATED, Json(json!({ "drawing": drawing }))).into_response(),
        Err(answer) => answer,
    }
}

async fn drawings_patch(
    State(state): State<AppState>,
    who: Caller,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let saved = save_added(&state, &who, |s| {
        let found = s
            .drawings
            .get_mut(&owner)
            .and_then(|list| list.iter_mut().find(|x| x.get("id").and_then(Value::as_i64) == Some(id)));
        let Some(d) = found else {
            return Err((StatusCode::NOT_FOUND, Json(json!({ "error": "drawing not found" }))).into_response());
        };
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
        Ok(d.clone())
    })
    .await;
    match saved {
        Ok(drawing) => Json(json!({ "drawing": drawing })).into_response(),
        Err(answer) => answer,
    }
}

async fn drawings_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> Response {
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        if let Some(list) = s.drawings.get_mut(&owner) {
            list.retain(|d| d.get("id").and_then(Value::as_i64) != Some(id));
        }
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => Json(json!({ "id": id })).into_response(),
        Err(answer) => answer,
    }
}

async fn drawings_clear(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DrawingScope>,
) -> Response {
    let owner = owner_id(&headers);
    let chart = q.chart.as_deref().unwrap_or("candles");
    let saved = save(&state, &owner, |s| {
        let mut deleted = 0;
        if let Some(list) = s.drawings.get_mut(&owner) {
            let before = list.len();
            list.retain(|d| !in_scope(d, &q, chart));
            deleted = before - list.len();
        }
        Ok(deleted)
    })
    .await;
    match saved {
        Ok(deleted) => Json(json!({ "deleted": deleted })).into_response(),
        Err(answer) => answer,
    }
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
    who: Caller,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let source = body.get("source").and_then(Value::as_str).unwrap_or("").to_string();
    let src_chk = source.clone();
    let checks = tokio::task::spawn_blocking(move || muara_frost_script::describe(&src_chk).is_ok())
        .await
        .unwrap_or(false);
    let saved = save_added(&state, &who, |s| {
        let id = format!("fs{}", alloc_id(s) + 100000);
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
        Ok(sc)
    })
    .await;
    match saved {
        Ok(script) => (StatusCode::CREATED, Json(script)).into_response(),
        Err(answer) => answer,
    }
}

async fn scripts_update(
    State(state): State<AppState>,
    who: Caller,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let source = body.get("source").and_then(Value::as_str).unwrap_or("").to_string();
    let src_chk = source.clone();
    let checks = tokio::task::spawn_blocking(move || muara_frost_script::describe(&src_chk).is_ok())
        .await
        .unwrap_or(false);
    let saved = save_added(&state, &who, |s| {
        let found = s
            .scripts
            .get_mut(&owner)
            .and_then(|list| list.iter_mut().find(|x| x.get("id").and_then(Value::as_str) == Some(&id)));
        let Some(sc) = found else {
            return Err((StatusCode::NOT_FOUND, Json(json!({ "error": "script not found" }))).into_response());
        };
        if let Some(obj) = sc.as_object_mut() {
            if let Some(n) = body.get("name") { obj.insert("name".into(), n.clone()); }
            obj.insert("source".into(), json!(source));
            obj.insert("checks".into(), json!(checks));
            obj.insert("updated".into(), json!(now_ms()));
            if let Some(p) = body.get("public") { obj.insert("public".into(), p.clone()); }
            if let Some(a) = body.get("about") { obj.insert("about".into(), a.clone()); }
            if let Some(pv) = body.get("preview") { obj.insert("preview".into(), pv.clone()); }
        }
        Ok(sc.clone())
    })
    .await;
    match saved {
        Ok(sc) => Json(sc).into_response(),
        Err(answer) => answer,
    }
}

async fn scripts_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        if let Some(list) = s.scripts.get_mut(&owner) {
            list.retain(|x| x.get("id").and_then(Value::as_str) != Some(&id));
        }
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(answer) => answer,
    }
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
    who: Caller,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let saved = save_added(&state, &who, |s| {
        let id = alloc_id(s);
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
        Ok(t)
    })
    .await;
    match saved {
        Ok(trade) => (StatusCode::CREATED, Json(json!({ "trade": trade }))).into_response(),
        Err(answer) => answer,
    }
}

async fn journal_patch(
    State(state): State<AppState>,
    who: Caller,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let saved = save_added(&state, &who, |s| {
        let found = s
            .journal
            .get_mut(&owner)
            .and_then(|list| list.iter_mut().find(|x| x.get("id").and_then(Value::as_i64) == Some(id)));
        let Some(t) = found else {
            return Err((StatusCode::NOT_FOUND, Json(json!({ "error": "trade not found" }))).into_response());
        };
        if let (Some(obj), Some(patch)) = (t.as_object_mut(), body.as_object()) {
            for (k, v) in patch {
                obj.insert(k.clone(), v.clone());
            }
            obj.insert("updatedAt".into(), json!(now_ms()));
        }
        Ok(t.clone())
    })
    .await;
    match saved {
        Ok(trade) => Json(json!({ "trade": trade })).into_response(),
        Err(answer) => answer,
    }
}

async fn journal_delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> Response {
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        if let Some(list) = s.journal.get_mut(&owner) {
            list.retain(|x| x.get("id").and_then(Value::as_i64) != Some(id));
        }
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => Json(json!({ "id": id })).into_response(),
        Err(answer) => answer,
    }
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
    who: Caller,
    Path(week): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let rev = json!({ "week": week, "answers": body.get("answers").cloned().unwrap_or(json!({})), "savedAt": now_ms() });
    let saved = save_added(&state, &who, |s| {
        s.reviews.entry(owner).or_default().insert(week, rev.clone());
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => Json(rev).into_response(),
        Err(answer) => answer,
    }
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
    let s = state.store.lock().await;
    let acc = s.training.get(&owner).cloned().unwrap_or_default();
    Json(training_json(&acc, quotes))
}

async fn training_order(
    State(state): State<AppState>,
    who: Caller,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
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

    let saved = save_added(&state, &who, |s| {
        // An order that opens nothing leaves the account as it is, or as it is not:
        // it takes no new owner's place.
        let (lev, wallet) = match s.training.get(&owner) {
            Some(acc) => (*acc.leverage.get(&symbol).unwrap_or(&20) as f64, acc.wallet),
            None => {
                let new = TrainingAccount::default();
                (*new.leverage.get(&symbol).unwrap_or(&20) as f64, new.wallet)
            }
        };
        let margin = (px * qty) / lev;
        if !(px > 0.0 && qty > 0.0) || wallet < margin {
            return Err(match s.training.get(&owner) {
                Some(acc) => Json(training_json(acc, quotes)).into_response(),
                None => untouched_account(quotes),
            });
        }
        let acc = s.training.entry(owner).or_default();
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
        Ok(training_json(acc, quotes))
    })
    .await;
    training_answer(saved)
}

fn training_answer(saved: Result<Value, Response>) -> Response {
    match saved {
        Ok(account) => Json(account).into_response(),
        Err(answer) => answer,
    }
}

/// A new account's view, for a change that finds nothing to change: it is
/// answered without saving, so it creates no owner.
fn untouched_account(quotes: Value) -> Response {
    Json(training_json(&TrainingAccount::default(), quotes)).into_response()
}

async fn training_cancel(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> Response {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let saved = save(&state, &owner, |s| {
        let Some(acc) = s.training.get_mut(&owner) else { return Err(untouched_account(quotes)) };
        acc.orders.retain(|o| o.get("id").and_then(Value::as_i64) != Some(id));
        Ok(training_json(acc, quotes))
    })
    .await;
    training_answer(saved)
}

async fn training_close(State(state): State<AppState>, headers: HeaderMap, Path(symbol): Path<String>) -> Response {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let px = quotes.get(&symbol).and_then(|q| q.get("mark")).and_then(Value::as_f64).unwrap_or(0.0);
    let saved = save(&state, &owner, |s| {
        if !s.training.contains_key(&owner) {
            return Err(untouched_account(quotes));
        }
        let held = s.training.get(&owner).is_some_and(|acc| acc.positions.iter().any(|p| p.get("symbol").and_then(Value::as_str) == Some(&symbol)));
        let id = if held { alloc_id(s) } else { 0 };
        let Some(acc) = s.training.get_mut(&owner) else { return Err(untouched_account(quotes)) };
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
        Ok(training_json(acc, quotes))
    })
    .await;
    training_answer(saved)
}

async fn training_reverse(State(state): State<AppState>, headers: HeaderMap, Path(symbol): Path<String>) -> Response {
    training_close(State(state), headers, Path(symbol)).await
}

async fn training_exits(
    State(state): State<AppState>,
    who: Caller,
    Path(symbol): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let quotes = fetch_binance_quotes(&state.http).await;
    let saved = save_added(&state, &who, |s| {
        let Some(acc) = s.training.get_mut(&owner) else { return Err(untouched_account(quotes)) };
        if let Some(p) = acc.positions.iter_mut().find(|p| p.get("symbol").and_then(Value::as_str) == Some(&symbol)) {
            if let Some(obj) = p.as_object_mut() {
                if let Some(tp) = body.get("tp") { obj.insert("tp".into(), tp.clone()); }
                if let Some(sl) = body.get("sl") { obj.insert("sl".into(), sl.clone()); }
            }
        }
        Ok(training_json(acc, quotes))
    })
    .await;
    training_answer(saved)
}

async fn training_leverage(
    State(state): State<AppState>,
    who: Caller,
    Path(symbol): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    let owner = who.owner.clone();
    let quotes = fetch_binance_quotes(&state.http).await;
    let lev = body.get("leverage").and_then(Value::as_i64).unwrap_or(20).clamp(1, 100);
    let saved = save_added(&state, &who, |s| {
        let acc = s.training.entry(owner).or_default();
        acc.leverage.insert(symbol, lev);
        Ok(training_json(acc, quotes))
    })
    .await;
    training_answer(saved)
}

async fn training_reset(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let owner = owner_id(&headers);
    let quotes = fetch_binance_quotes(&state.http).await;
    let saved = save(&state, &owner, |s| {
        let Some(account) = s.training.get_mut(&owner) else { return Err(untouched_account(quotes)) };
        let next_run = account.run + 1;
        *account = TrainingAccount { run: next_run, ..TrainingAccount::default() };
        Ok(training_json(account, quotes))
    })
    .await;
    training_answer(saved)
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
pub(crate) mod open_door_tests {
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

    /// The real router over a scratch directory, with nothing started that dials out.
    fn state(dir: &std::path::Path, password: &str) -> AppState {
        let doh = Doh::new().unwrap();
        let http = reqwest::Client::new();
        AppState {
            proxy_http: http.clone(),
            catalog: Arc::new(Catalog::new(binance::SPOT_REST.to_string(), &doh).unwrap()),
            liq: LiquidationStore::new(http.clone(), Arc::clone(&doh)),
            logos: Arc::new(logos::Logos::new(http.clone(), dir.to_path_buf())),
            gex: Arc::new(GexStore::new(http.clone())),
            options: Arc::new(OptionsStore::new(http.clone(), dir)),
            feeds: Arc::new(FeedClient::new(http.clone())),
            idx: idx::IdxFeed::start(Arc::clone(&doh)),
            relay: Relay::new(&doh).unwrap(),
            admin: admin::Admin::new(Some(password.to_string())),
            recorder: recorder::Recorder::load(dir, u64::MAX),
            store_file: Arc::new(StoreFile::new(dir.join("muara-store.json"))),
            store: Arc::new(Mutex::new(StoreData::new())),
            admission: Arc::default(),
            addr_key: Arc::new(alerts::AddrKey::load_or_create(dir).unwrap()),
            messenger: messenger::Messenger::load(dir),
            doh,
            http,
        }
    }

    pub(crate) fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muara-app-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn serving(dir: &std::path::Path, password: &str) -> SocketAddr {
        let app = app(state(dir, password), dir, dir);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap() });
        addr
    }

    #[tokio::test]
    async fn admin_routes_carry_no_wildcard_cors_header() {
        let dir = scratch("cors");
        let addr = serving(&dir, "secret").await;
        let client = reqwest::Client::new();
        let admin_get = client.get(format!("http://{addr}/api/admin/session")).send().await.unwrap();
        assert_eq!(admin_get.status(), StatusCode::OK);
        assert!(admin_get.headers().get("access-control-allow-origin").is_none(), "admin GET must not carry ACAO *");
        assert_eq!(admin_get.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()), Some("no-store"));

        let admin_opt = client.request(reqwest::Method::OPTIONS, format!("http://{addr}/api/admin/login")).send().await.unwrap();
        assert!(admin_opt.headers().get("access-control-allow-origin").is_none(), "admin OPTIONS must not carry ACAO *");

        let public_get = client.get(format!("http://{addr}/api/health")).send().await.unwrap();
        assert_eq!(public_get.headers().get("access-control-allow-origin").and_then(|v| v.to_str().ok()), Some("*"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn relay_rest_post_enforces_body_limit_at_route_layer() {
        let dir = scratch("body");
        let addr = serving(&dir, "").await;
        let client = reqwest::Client::new();
        // A host the relay refuses: a body within the limit reaches the handler and goes no further.
        let url = format!("http://{addr}/api/relay/rest?url=https%3A%2F%2Fexample.com%2F");
        let small = client.post(&url).body(vec![b'a'; relay_cache::MAX_POST]).send().await.unwrap();
        assert_eq!(small.status(), StatusCode::FORBIDDEN);
        let over = client.post(&url).body(vec![b'a'; relay_cache::MAX_POST + 1]).send().await.unwrap();
        assert_eq!(over.status(), StatusCode::PAYLOAD_TOO_LARGE, "oversized relay POST rejected before buffering");
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn login(addr: SocketAddr, tunneled_from: Option<&str>, password: &str) -> StatusCode {
        let mut request = reqwest::Client::new()
            .post(format!("http://{addr}/api/admin/login"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({ "password": password }).to_string());
        if let Some(ip) = tunneled_from {
            request = request.header("cf-connecting-ip", ip);
        }
        request.send().await.unwrap().status()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_login_burst_is_limited_and_strangers_cannot_lock_the_local_admin_out() {
        let dir = scratch("login");
        let addr = serving(&dir, "secret").await;

        let burst: Vec<_> = (0..40).map(|_| tokio::spawn(login(addr, Some("198.51.100.1"), "guess"))).collect();
        let mut wrong = 0;
        for one in burst {
            wrong += usize::from(one.await.unwrap() == StatusCode::UNAUTHORIZED);
        }
        assert_eq!(wrong, 5, "a burst gets no more tries than one at a time");

        for ip in ["198.51.100.2", "198.51.100.3", "198.51.100.4"] {
            for _ in 0..5 {
                assert_eq!(login(addr, Some(ip), "guess").await, StatusCode::UNAUTHORIZED);
            }
        }
        assert_eq!(login(addr, Some("203.0.113.9"), "secret").await, StatusCode::TOO_MANY_REQUESTS, "the global bucket is full");
        assert_eq!(login(addr, None, "secret").await, StatusCode::OK, "the local admin is exempt from it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn without_an_admin_password_the_wiring_records_nothing() {
        let dir = scratch("wiring");
        std::fs::create_dir_all(dir.join("rec")).unwrap();
        std::fs::write(dir.join("rec/config.json"), br#"{"pairs":[{"venue":"binance-perp","symbol":"BTCUSDT","kinds":["trades"]}]}"#).unwrap();
        let dials = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let exchange = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", exchange.local_addr().unwrap());
        let count = Arc::clone(&dials);
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = exchange.accept().await {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                held.push(socket);
            }
        });
        let recorder = recorder::Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(recorder_engine::TestHooks { trade_url: Some(url), ..Default::default() });

        let admin = start_admin(&recorder, String::new()).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!admin.configured());
        assert_eq!(dials.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing records without a password");

        // The same wiring with a password dials: the silence above was the password's doing.
        start_admin(&recorder, "secret".into()).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(dials.load(std::sync::atomic::Ordering::SeqCst), 1);
        recorder.stop_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_shutdown_stops_serving_and_flushes_what_the_recorder_holds() {
        let dir = scratch("shutdown");
        std::fs::create_dir_all(dir.join("rec")).unwrap();
        std::fs::write(dir.join("rec/config.json"), br#"{"pairs":[{"venue":"binance-perp","symbol":"BTCUSDT","kinds":["trades"]}]}"#).unwrap();
        let exchange = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", exchange.local_addr().unwrap());
        let (sent, was_sent) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (socket, _) = exchange.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            // Past the flush tick that fires as the stream opens.
            tokio::time::sleep(Duration::from_millis(150)).await;
            let frame = format!(r#"{{"e":"aggTrade","a":1,"p":"100000.0","q":"0.1","T":{},"m":false}}"#, now_ms());
            ws.send(UpstreamMsg::text(frame)).await.unwrap();
            let _ = sent.send(());
            while let Some(Ok(_)) = ws.next().await {}
        });
        let recorder = recorder::Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(recorder_engine::TestHooks {
            trade_url: Some(url),
            flush_every: Duration::from_secs(60),
            ..Default::default()
        });
        start_admin(&recorder, "secret".into()).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, Router::new(), Arc::clone(&recorder), None, async move {
            let _ = stopped.await;
        }));
        was_sent.await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let day = recorder.root().join("binance-perp/BTCUSDT/trades").join(format!("{}.tdc.gz", recorder::day_name(recorder::utc_day(now_ms()))));
        assert!(!day.exists(), "the print is still in memory");

        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap().unwrap();
        assert!(day.exists(), "shutdown writes the buffered print");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_store_is_saved_even_when_the_drain_never_ends() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let saves = Arc::new(AtomicU32::new(0));
        let save = || {
            let saves = Arc::clone(&saves);
            async move {
                saves.fetch_add(1, Ordering::SeqCst);
            }
        };
        // A request that will not finish used up the whole of the old single limit.
        let plan = WindDown { flush_first: None, drain: Duration::from_millis(50), total: Duration::from_millis(60), flush_min: Duration::from_millis(500) };
        let started = Instant::now();
        wind_down(plan, std::future::pending::<()>(), save).await;
        assert_eq!(saves.load(Ordering::SeqCst), 1, "the save ran after the drain gave up");
        assert!(started.elapsed() < Duration::from_secs(3));

        // And a save that never ends does not hold the process either.
        let plan = WindDown { flush_first: None, drain: Duration::from_millis(10), total: Duration::from_millis(100), flush_min: Duration::from_millis(50) };
        let started = Instant::now();
        wind_down(plan, async {}, || std::future::pending::<()>()).await;
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test]
    async fn a_hurried_shutdown_saves_before_it_drains_and_again_after() {
        let steps = Arc::new(std::sync::Mutex::new(Vec::new()));
        let note = |what: &'static str| {
            let steps = Arc::clone(&steps);
            async move { steps.lock().unwrap().push(what) }
        };
        let plan = WindDown::of(Shutdown::Hurried);
        assert!(plan.flush_first.is_some() && WindDown::of(Shutdown::Graceful).flush_first.is_none());
        assert!(plan.total <= Duration::from_secs(5), "inside what the system gives a closing console");
        wind_down(plan, note("drain"), || note("save")).await;
        assert_eq!(*steps.lock().unwrap(), ["save", "drain", "save"]);
        assert_eq!(Shutdown::from(()), Shutdown::Graceful);
    }

    #[test]
    fn the_recording_cap_defaults_to_four_gigabytes() {
        let command = <Cli as clap::CommandFactory>::command();
        let cap = command.get_arguments().find(|a| a.get_id() == "record_max_bytes").unwrap();
        assert_eq!(cap.get_default_values(), ["4294967296"]);
    }

    #[tokio::test]
    async fn open_interest_respects_requested_venues_and_never_returns_unlabelled_binance() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let binance_hits = Arc::new(AtomicUsize::new(0));
        let bybit_hits = Arc::new(AtomicUsize::new(0));
        let okx_hits = Arc::new(AtomicUsize::new(0));

        let b_hits = Arc::clone(&binance_hits);
        let y_hits = Arc::clone(&bybit_hits);
        let o_hits = Arc::clone(&okx_hits);

        let fake = Router::new()
            .route(
                "/futures/data/openInterestHist",
                get(move || {
                    let h = Arc::clone(&b_hits);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        Json(json!([
                            { "timestamp": 1_700_000_100_000i64, "sumOpenInterest": "100.0" },
                            { "timestamp": 1_700_000_400_000i64, "sumOpenInterest": "110.0" },
                            { "timestamp": 1_700_000_700_000i64, "sumOpenInterest": "120.0" }
                        ]))
                    }
                }),
            )
            .route(
                "/v5/market/open-interest",
                get(move || {
                    let h = Arc::clone(&y_hits);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        // Bybit returns newest-first and covers only the last 2 buckets.
                        Json(json!({
                            "retCode": 0,
                            "result": {
                                "list": [
                                    { "timestamp": "1700000700000", "openInterest": "55.0" },
                                    { "timestamp": "1700000400000", "openInterest": "50.0" }
                                ]
                            }
                        }))
                    }
                }),
            )
            .route(
                "/api/v5/rubik/stat/contracts/open-interest-history",
                get(move || {
                    let h = Arc::clone(&o_hits);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "code": "0",
                            "data": [
                                ["1700000700000", "999", "25.0", "2500000"],
                                ["1700000400000", "888", "20.0", "2000000"]
                            ]
                        }))
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
        let endpoints = OiEndpoints {
            binance_usdt: base.clone(),
            binance_usd: base.clone(),
            bybit: base.clone(),
            okx: base.clone(),
        };
        let http = reqwest::Client::new();

        // 1. Requesting ONLY bybit-usdt must NOT hit Binance and returns only Bybit data labelled as bybit-usdt.
        let bybit_only = query_open_interest(
            &http,
            &endpoints,
            OiQuery { coin: "BTC".into(), step: Some(300_000), from: None, venues: Some("bybit-usdt".into()) },
        )
        .await;
        assert_eq!(binance_hits.load(Ordering::SeqCst), 0, "venues=bybit-usdt must never query Binance");
        assert_eq!(bybit_hits.load(Ordering::SeqCst), 1);
        assert_eq!(bybit_only["venues"], json!(["bybit-usdt"]));
        assert_eq!(bybit_only["missing"], json!([]));
        assert_eq!(bybit_only["time"], json!([1_700_000_400_000i64, 1_700_000_700_000i64]));
        assert_eq!(bybit_only["close"], json!([50.0, 55.0]));

        // 2. Aggregating binance-usdt + bybit-usdt + okx-usdt + unsupported deribit-usd:
        //    sums the common aligned timestamps (no fake step jump at 1700000100000) and labels included & missing.
        let agg = query_open_interest(
            &http,
            &endpoints,
            OiQuery {
                coin: "BTC".into(),
                step: Some(300_000),
                from: None,
                venues: Some("binance-usdt,bybit-usdt,okx-usdt,deribit-usd".into()),
            },
        )
        .await;
        assert_eq!(agg["venues"], json!(["binance-usdt", "bybit-usdt", "okx-usdt"]));
        assert_eq!(agg["missing"], json!(["deribit-usd"]));
        assert_eq!(agg["time"], json!([1_700_000_400_000i64, 1_700_000_700_000i64]));
        assert_eq!(agg["close"], json!([180.0, 200.0]));
        assert_eq!(okx_hits.load(Ordering::SeqCst), 1);

        // 3. Requesting an unsupported venue alone returns empty series + explicit missing, never Binance.
        let before = binance_hits.load(Ordering::SeqCst);
        let dir = scratch("oi-route");
        let addr = serving(&dir, "").await;
        let resp: Value = http
            .get(format!("http://{addr}/api/open-interest?coin=BTC&step=300000&venues=deribit-usd"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(binance_hits.load(Ordering::SeqCst), before);
        assert_eq!(resp["time"], json!([]));
        assert_eq!(resp["venues"], json!([]));
        assert_eq!(resp["missing"], json!(["deribit-usd"]));

        // 4. Partial failure: binance-usdt + unreachable bybit-usdt explicitly labels included vs missing.
        let partial_endpoints = OiEndpoints {
            binance_usdt: base.clone(),
            binance_usd: base.clone(),
            bybit: format!("{base}/does-not-exist"),
            okx: base.clone(),
        };
        let partial = query_open_interest(
            &http,
            &partial_endpoints,
            OiQuery {
                coin: "BTC".into(),
                step: Some(300_000),
                from: None,
                venues: Some("binance-usdt,bybit-usdt".into()),
            },
        )
        .await;
        assert_eq!(partial["venues"], json!(["binance-usdt"]));
        assert_eq!(partial["missing"], json!(["bybit-usdt"]));
        assert_eq!(partial["close"], json!([100.0, 110.0, 120.0]));

        // 5. Failed bybit-usdt alone returns empty series and never falls back to Binance.
        let before_fail = binance_hits.load(Ordering::SeqCst);
        let failed_bybit = query_open_interest(
            &http,
            &partial_endpoints,
            OiQuery {
                coin: "BTC".into(),
                step: Some(300_000),
                from: None,
                venues: Some("bybit-usdt".into()),
            },
        )
        .await;
        assert_eq!(binance_hits.load(Ordering::SeqCst), before_fail, "failed bybit-usdt must never fall back to Binance");
        assert_eq!(failed_bybit["time"], json!([]));
        assert_eq!(failed_bybit["venues"], json!([]));
        assert_eq!(failed_bybit["missing"], json!(["bybit-usdt"]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn open_interest_pages_bybit_and_okx_to_match_binance_500_buckets() {
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};

        const STEP: i64 = 3_600_000;
        const BASE_TS: i64 = 472_000 * STEP;
        const TOTAL: usize = 550;

        let bybit_hits = Arc::new(AtomicUsize::new(0));
        let okx_hits = Arc::new(AtomicUsize::new(0));
        let y_hits = Arc::clone(&bybit_hits);
        let o_hits = Arc::clone(&okx_hits);

        let fake = Router::new()
            .route(
                "/futures/data/openInterestHist",
                get(|| async {
                    // Binance returns newest 500 buckets ascending (indices 50..550).
                    let rows: Vec<Value> = ((TOTAL - 500)..TOTAL)
                        .map(|i| {
                            json!({
                                "timestamp": BASE_TS + (i as i64) * STEP,
                                "sumOpenInterest": "100.0",
                                "sumOpenInterestValue": "10000000.0"
                            })
                        })
                        .collect();
                    Json(Value::Array(rows))
                }),
            )
            .route(
                "/v5/market/open-interest",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let h = Arc::clone(&y_hits);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        // Bybit returns newest-first pages of 200 using cursor (with chars needing URL encoding).
                        let offset: usize = params
                            .get("cursor")
                            .and_then(|c| c.strip_prefix("page:"))
                            .and_then(|c| c.strip_suffix("/a+b"))
                            .and_then(|n| n.parse().ok())
                            .unwrap_or(0);
                        let end_idx = TOTAL.saturating_sub(offset);
                        let start_idx = end_idx.saturating_sub(200);
                        let list: Vec<Value> = (start_idx..end_idx)
                            .rev()
                            .map(|i| {
                                json!({
                                    "timestamp": (BASE_TS + (i as i64) * STEP).to_string(),
                                    "openInterest": "50.0"
                                })
                            })
                            .collect();
                        let next_cursor = if start_idx > 0 {
                            format!("page:{}/a+b", offset + 200)
                        } else {
                            String::new()
                        };
                        Json(json!({
                            "retCode": 0,
                            "result": {
                                "list": list,
                                "nextPageCursor": next_cursor
                            }
                        }))
                    }
                }),
            )
            .route(
                "/api/v5/rubik/stat/contracts/open-interest-history",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let h = Arc::clone(&o_hits);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        // OKX returns newest-first pages of 100 with inclusive `end` timestamp.
                        let end_ts = params.get("end").and_then(|s| s.parse::<i64>().ok()).unwrap_or(i64::MAX);
                        let rows: Vec<Value> = (0..TOTAL)
                            .rev()
                            .map(|i| BASE_TS + (i as i64) * STEP)
                            .filter(|&ts| ts <= end_ts)
                            .take(100)
                            .map(|ts| json!([ts.to_string(), "99999", "25.0", "2500000"]))
                            .collect();
                        Json(json!({
                            "code": "0",
                            "data": rows
                        }))
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
        let endpoints = OiEndpoints {
            binance_usdt: base.clone(),
            binance_usd: base.clone(),
            bybit: base.clone(),
            okx: base.clone(),
        };
        let http = reqwest::Client::new();

        // 1. Without `from`: Bybit (3 pages of 200) and OKX (5 pages of 100) page back to match Binance's 500 buckets.
        let full = query_open_interest(
            &http,
            &endpoints,
            OiQuery {
                coin: "BTC".into(),
                step: Some(STEP),
                from: None,
                venues: Some("binance-usdt,bybit-usdt,okx-usdt".into()),
            },
        )
        .await;
        assert_eq!(full["venues"], json!(["binance-usdt", "bybit-usdt", "okx-usdt"]));
        assert_eq!(full["missing"], json!([]));
        let times = full["time"].as_array().unwrap();
        let closes = full["close"].as_array().unwrap();
        assert_eq!(times.len(), 500, "paged intersection must reach 500 buckets, got {}", times.len());
        assert_eq!(times[0], json!(BASE_TS + 50 * STEP));
        assert_eq!(times[499], json!(BASE_TS + 549 * STEP));
        assert!(closes.iter().all(|v| v.as_f64() == Some(175.0)), "each bucket must sum 100 + 50 + 25");
        assert_eq!(bybit_hits.load(Ordering::SeqCst), 3);
        assert_eq!(okx_hits.load(Ordering::SeqCst), 5);

        // 2. With `from` 150 buckets back: stops paging as soon as `from` is covered.
        bybit_hits.store(0, Ordering::SeqCst);
        okx_hits.store(0, Ordering::SeqCst);
        let from_ts = BASE_TS + 400 * STEP;
        let windowed = query_open_interest(
            &http,
            &endpoints,
            OiQuery {
                coin: "BTC".into(),
                step: Some(STEP),
                from: Some(from_ts),
                venues: Some("binance-usdt,bybit-usdt,okx-usdt".into()),
            },
        )
        .await;
        let w_times = windowed["time"].as_array().unwrap();
        assert_eq!(w_times.len(), 150);
        assert_eq!(w_times[0], json!(from_ts));
        assert_eq!(w_times[149], json!(BASE_TS + 549 * STEP));
        assert_eq!(bybit_hits.load(Ordering::SeqCst), 1, "1 Bybit page of 200 already covers 150 buckets");
        assert_eq!(okx_hits.load(Ordering::SeqCst), 2, "2 OKX pages of 100 cover 150 buckets");
    }

    #[tokio::test]
    async fn open_interest_inverse_venues_convert_to_base_coins() {
        use std::collections::HashMap;

        const STEP: i64 = 300_000;
        const T0: i64 = 1_700_000_400_000;
        const T1: i64 = 1_700_000_700_000;

        let fake = Router::new()
            .route(
                "/futures/data/openInterestHist",
                get(|Query(params): Query<HashMap<String, String>>| async move {
                    if params.get("pair").map(String::as_str) == Some("BTCUSD")
                        && params.get("contractType").map(String::as_str) == Some("PERPETUAL")
                    {
                        // Binance COIN-M (`dapi`): sumOpenInterest is contracts, sumOpenInterestValue is base coins.
                        Json(json!([
                            { "timestamp": T0, "sumOpenInterest": "500000", "sumOpenInterestValue": "500.0" },
                            { "timestamp": T1, "sumOpenInterest": "510000", "sumOpenInterestValue": "510.0" }
                        ]))
                    } else if params.get("symbol").map(String::as_str) == Some("BTCUSDT") {
                        // Binance USD-M (`fapi`): sumOpenInterest is base coins, sumOpenInterestValue is USD notional.
                        Json(json!([
                            { "timestamp": T0, "sumOpenInterest": "100.0", "sumOpenInterestValue": "10000000.0" },
                            { "timestamp": T1, "sumOpenInterest": "110.0", "sumOpenInterestValue": "11000000.0" }
                        ]))
                    } else {
                        Json(json!([]))
                    }
                }),
            )
            .route(
                "/api/v5/rubik/stat/contracts/open-interest-history",
                get(|Query(params): Query<HashMap<String, String>>| async move {
                    if params.get("instId").map(String::as_str) == Some("BTC-USD-SWAP") {
                        // OKX inverse: [ts, oi_contracts, oi_ccy (base coins), oi_usd].
                        Json(json!({
                            "code": "0",
                            "data": [
                                [T1.to_string(), "260000", "260.0", "26000000"],
                                [T0.to_string(), "250000", "250.0", "25000000"]
                            ]
                        }))
                    } else {
                        Json(json!({ "code": "0", "data": [] }))
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
        let endpoints = OiEndpoints {
            binance_usdt: base.clone(),
            binance_usd: base.clone(),
            bybit: base.clone(),
            okx: base.clone(),
        };
        let http = reqwest::Client::new();

        // binance-usd must pick sumOpenInterestValue (base coins), NOT sumOpenInterest (contracts).
        let busd = query_open_interest(
            &http,
            &endpoints,
            OiQuery { coin: "BTC".into(), step: Some(STEP), from: None, venues: Some("binance-usd".into()) },
        )
        .await;
        assert_eq!(busd["venues"], json!(["binance-usd"]));
        assert_eq!(busd["missing"], json!([]));
        assert_eq!(busd["close"], json!([500.0, 510.0]));

        // binance-usdt must pick sumOpenInterest (base coins), NOT sumOpenInterestValue (USD notional).
        let busdt = query_open_interest(
            &http,
            &endpoints,
            OiQuery { coin: "BTC".into(), step: Some(STEP), from: None, venues: Some("binance-usdt".into()) },
        )
        .await;
        assert_eq!(busdt["venues"], json!(["binance-usdt"]));
        assert_eq!(busdt["close"], json!([100.0, 110.0]));

        // okx-usd must pick arr[2] (oi_ccy base coins), NOT arr[1] (contracts) or arr[3] (USD).
        let ousd = query_open_interest(
            &http,
            &endpoints,
            OiQuery { coin: "BTC".into(), step: Some(STEP), from: None, venues: Some("okx-usd".into()) },
        )
        .await;
        assert_eq!(ousd["venues"], json!(["okx-usd"]));
        assert_eq!(ousd["missing"], json!([]));
        assert_eq!(ousd["close"], json!([250.0, 260.0]));

        // Combined inverse venues sum base coins cleanly.
        let both = query_open_interest(
            &http,
            &endpoints,
            OiQuery { coin: "BTC".into(), step: Some(STEP), from: None, venues: Some("binance-usd,okx-usd".into()) },
        )
        .await;
        assert_eq!(both["venues"], json!(["binance-usd", "okx-usd"]));
        assert_eq!(both["missing"], json!([]));
        assert_eq!(both["close"], json!([750.0, 770.0]));
    }

    #[tokio::test]
    async fn two_triggers_on_once_only_alert_give_one_log_entry() {
        let dir = scratch("alert-idempotent");
        let addr = serving(&dir, "").await;
        let client = reqwest::Client::new();
        let owner = "test-owner-idempotent";

        // Create a once-only alert.
        let created: Value = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({
                "market": "BTCUSDT",
                "condition": "crossing_up",
                "price": 100_000.0,
                "atPrice": 99_500.0,
                "message": "breakout"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = created["alert"]["id"].as_i64().unwrap();
        assert_eq!(created["alert"]["active"], json!(true));

        // First trigger succeeds and records one log entry.
        let first_res = client
            .patch(format!("http://{addr}/api/alerts/{id}"))
            .header("x-muara-owner", owner)
            .json(&json!({ "triggered": { "value": 100_123.0 } }))
            .send()
            .await
            .unwrap();
        assert_eq!(first_res.status(), StatusCode::OK);
        let first: Value = first_res.json().await.unwrap();
        assert_eq!(first["alert"]["active"], json!(false));
        assert_eq!(first["alert"]["triggerPrice"], json!(100_123.0));
        assert!(first["log"].is_object(), "first trigger must return a log entry");
        let first_triggered_at = first["alert"]["triggeredAt"].clone();

        // Second trigger on the already-fired alert is a no-op with the same response shape.
        let second_res = client
            .patch(format!("http://{addr}/api/alerts/{id}"))
            .header("x-muara-owner", owner)
            .json(&json!({ "triggered": { "value": 100_999.0 } }))
            .send()
            .await
            .unwrap();
        assert_eq!(second_res.status(), StatusCode::OK);
        let second: Value = second_res.json().await.unwrap();
        assert_eq!(second["alert"]["active"], json!(false));
        assert_eq!(second["alert"]["triggerPrice"], json!(100_123.0), "triggerPrice must remain from first trigger");
        assert_eq!(second["alert"]["triggeredAt"], first_triggered_at, "triggeredAt must remain from first trigger");
        assert!(second["log"].is_null(), "second trigger must not produce a log entry");

        // GET /api/alerts confirms strictly one log entry in the store.
        let listed: Value = client
            .get(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(listed["log"].as_array().unwrap().len(), 1);
        assert_eq!(listed["log"][0]["value"], json!(100_123.0));

        // Concurrent triggers from two tabs on a second alert also yield strictly one log entry.
        let created2: Value = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({ "market": "ETHUSDT", "condition": "crossing_down", "price": 3000.0 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id2 = created2["alert"]["id"].as_i64().unwrap();
        let (r1, r2) = tokio::join!(
            client
                .patch(format!("http://{addr}/api/alerts/{id2}"))
                .header("x-muara-owner", owner)
                .json(&json!({ "triggered": { "value": 2999.0 } }))
                .send(),
            client
                .patch(format!("http://{addr}/api/alerts/{id2}"))
                .header("x-muara-owner", owner)
                .json(&json!({ "triggered": { "value": 2998.0 } }))
                .send(),
        );
        let j1: Value = r1.unwrap().json().await.unwrap();
        let j2: Value = r2.unwrap().json().await.unwrap();
        let logs_returned = usize::from(j1["log"].is_object()) + usize::from(j2["log"].is_object());
        assert_eq!(logs_returned, 1, "concurrent triggers must produce exactly one log entry");

        let listed2: Value = client
            .get(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id2_logs: Vec<_> = listed2["log"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["alertId"].as_i64() == Some(id2))
            .collect();
        assert_eq!(id2_logs.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn alerts_keep_extra_json_fields_and_reject_oversized_payloads() {
        let dir = scratch("alert-extra-cap");
        let (addr, st) = serving_with_state(&dir, "").await;
        let client = reqwest::Client::new();
        let owner = "test-owner-extra";

        // 1. Extra fields round-trip on create, patch, GET, and disk reload.
        let create_res = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({
                "market": "binance-perp:BTCUSDT",
                "kind": "rule",
                "timeframe": "15m",
                "rule": { "v": 1, "rows": [{ "source": "close", "op": "greater", "target": "1" }], "note": 0.01 }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Value = create_res.json().await.unwrap();
        let id = created["alert"]["id"].as_i64().unwrap();
        assert_eq!(created["alert"]["kind"], json!("rule"));
        assert_eq!(created["alert"]["rule"], json!({ "v": 1, "rows": [{ "source": "close", "op": "greater", "target": "1" }], "note": 0.01 }));

        // Patching an extra field updates it while keeping other extra fields intact.
        let patch_res = client
            .patch(format!("http://{addr}/api/alerts/{id}"))
            .header("x-muara-owner", owner)
            .json(&json!({
                "rule": { "v": 1, "rows": [{ "source": "close", "op": "greater", "target": "2" }], "note": 0.02 },
                "cooldownSec": 300
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(patch_res.status(), StatusCode::OK);
        let patched: Value = patch_res.json().await.unwrap();
        assert_eq!(patched["alert"]["kind"], json!("rule"));
        assert_eq!(patched["alert"]["rule"]["note"], json!(0.02));
        assert_eq!(patched["alert"]["cooldownSec"], json!(300));

        // GET and reload from disk preserve the extra fields.
        let listed: Value = client
            .get(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(listed["alerts"][0]["kind"], json!("rule"));
        assert_eq!(listed["alerts"][0]["rule"]["note"], json!(0.02));
        assert_eq!(listed["alerts"][0]["cooldownSec"], json!(300));

        st.store_file.flush(&st.store).await.unwrap();
        let reloaded = crate::store::load_store(&dir.join("muara-store.json")).unwrap();
        assert_eq!(reloaded.alerts[owner][0]["kind"], json!("rule"));
        assert_eq!(reloaded.alerts[owner][0]["rule"]["note"], json!(0.02));
        assert_eq!(reloaded.alerts[owner][0]["cooldownSec"], json!(300));

        // 2. Oversized alert (> 16 KB) is rejected on create with 413.
        let big = "x".repeat(MAX_ALERT_BYTES + 128);
        let oversized_create = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({
                "market": "BTCUSDT",
                "kind": "rule",
                "rule": { "blob": big }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(oversized_create.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // 3. Oversized patch (> 16 KB combined) is rejected with 413 and leaves alert unchanged.
        let half = "y".repeat(10 * 1024);
        let ok_patch = client
            .patch(format!("http://{addr}/api/alerts/{id}"))
            .header("x-muara-owner", owner)
            .json(&json!({ "partA": half }))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_patch.status(), StatusCode::OK);

        let oversized_patch = client
            .patch(format!("http://{addr}/api/alerts/{id}"))
            .header("x-muara-owner", owner)
            .json(&json!({ "partB": half }))
            .send()
            .await
            .unwrap();
        assert_eq!(oversized_patch.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let after: Value = client
            .get(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(after["alerts"].as_array().unwrap().len(), 1, "oversized create was not stored");
        assert!(after["alerts"][0].get("partB").is_none(), "oversized patch did not mutate alert");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn nested_json_arrays(depth: usize) -> Value {
        let mut v = json!(1);
        for _ in 0..depth {
            v = Value::Array(vec![v]);
        }
        v
    }

    pub(crate) async fn serving_with_state(dir: &std::path::Path, password: &str) -> (SocketAddr, AppState) {
        let st = state(dir, password);
        let app = app(st.clone(), dir, dir);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap() });
        (addr, st)
    }

    /// Every feed route that can go to the data providers answers an address with nothing left of its
    /// budget 429 `busy`, with `Retry-After`, and still answers what the server holds. Nothing here dials out:
    /// a read that was not turned away would, so each asks as an address that has been drained.
    #[tokio::test]
    async fn feed_routes_that_reach_the_providers_answer_429_to_an_address_over_budget() {
        let dir = scratch("feed-budget");
        let (addr, st) = serving_with_state(&dir, "").await;
        let stranger = "198.51.100.77";
        let key = admission::rate_key(stranger.parse().unwrap());
        while st.feeds.upstream().admit_for(key, 1, std::time::Instant::now()).is_ok() {}
        st.feeds.hold_for_test("kline|BTCUSDT|1h|funding", json!({ "ok": true, "source": "feed", "kind": "funding" })).await;

        let client = reqwest::Client::new();
        let get = |path: &str| client.get(format!("http://{addr}/api/feeds/{path}")).header("cf-connecting-ip", stranger).send();
        for path in [
            "kline?symbol=BTCUSDT&interval=1h&kind=oi",
            "market-list",
            "market-exchanges",
            "market-derived?symbol=BTCUSDT&col=d_fr",
            "liq-heatmap?symbol=BTCUSDT",
            "liquidity-heatmap?symbol=BTCUSDT&limit=10",
            "liquidity-heatmap?symbol=BTCUSDT&limit=10&format=bin",
            "orderflow?symbol=BTCUSDT&market=bybit-perp:BTCUSDT&interval=5m&endTime=1700000000",
            "large-trades?market=binance-perp:BTCUSDT&startTime=1&endTime=2",
        ] {
            let res = get(path).await.unwrap();
            assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS, "{path}");
            assert!(res.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()).is_some_and(|s| s.parse::<u64>().is_ok_and(|s| s >= 1)), "{path}: Retry-After");
            let body: Value = res.json().await.unwrap();
            assert_eq!(body, json!({ "ok": false, "reason": "busy, retry shortly" }), "{path}");
        }

        // Held answers go on being served, and no address or secret is in what is said.
        let held = get("kline?symbol=BTCUSDT&interval=1h&kind=funding").await.unwrap();
        assert_eq!(held.status(), StatusCode::OK);
        let held: Value = held.json().await.unwrap();
        assert_eq!(held["source"], json!("feed"));
        // Answers that never go upstream are not counted.
        let none = get("orderflow?symbol=BTCUSDT&market=hyperliquid-perp:BTC&interval=5m").await.unwrap();
        assert_eq!(none.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn deeply_nested_json_is_rejected_with_400_on_store_writing_routes() {
        let dir = scratch("deep-json-400");
        let (addr, st) = serving_with_state(&dir, "").await;
        let client = reqwest::Client::new();
        let victim = "victim-owner-deep";
        let attacker = "attacker-owner-deep";

        // Victim creates 5 normal alerts first.
        for i in 1..=5 {
            let res = client
                .post(format!("http://{addr}/api/alerts"))
                .header("x-muara-owner", victim)
                .json(&json!({ "market": "BTCUSDT", "price": 90_000.0 + i as f64 }))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::CREATED);
        }

        // Probe: attacker POSTs an alert with 125 nested arrays -> MUST be rejected with 400.
        let deep_125 = nested_json_arrays(125);
        let bad_alert = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "market": "BTCUSDT", "rule": deep_125 }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_alert.status(), StatusCode::BAD_REQUEST, "125-nested alert POST must return 400");

        // Boundary check: 33 total levels (root object + 32 nested arrays) -> 400; 32 total levels (root + 31) -> 201.
        let bad_33 = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "market": "BTCUSDT", "price": 1.0, "rule": nested_json_arrays(MAX_JSON_DEPTH) }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_33.status(), StatusCode::BAD_REQUEST);

        let ok_32 = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "market": "BTCUSDT", "price": 1.0, "rule": nested_json_arrays(MAX_JSON_DEPTH - 1) }))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_32.status(), StatusCode::CREATED);
        let ok_alert_id = ok_32.json::<Value>().await.unwrap()["alert"]["id"].as_i64().unwrap();

        // PATCH /api/alerts/{id} with deep JSON -> 400.
        let bad_alert_patch = client
            .patch(format!("http://{addr}/api/alerts/{ok_alert_id}"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "rule": nested_json_arrays(40) }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_alert_patch.status(), StatusCode::BAD_REQUEST);

        // POST /api/drawings with deep `points` or `style` -> 400.
        let bad_drawing = client
            .post(format!("http://{addr}/api/drawings?market=BTCUSDT&timeframe=1h"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "points": nested_json_arrays(40), "style": {} }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_drawing.status(), StatusCode::BAD_REQUEST);

        // Create a valid drawing, then PATCH with deep `style` -> 400.
        let ok_drawing: Value = client
            .post(format!("http://{addr}/api/drawings?market=BTCUSDT&timeframe=1h"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "points": [], "style": { "color": "#fff" } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let draw_id = ok_drawing["drawing"]["id"].as_i64().unwrap();
        let bad_draw_patch = client
            .patch(format!("http://{addr}/api/drawings/{draw_id}"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "style": nested_json_arrays(40) }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_draw_patch.status(), StatusCode::BAD_REQUEST);

        // PUT /api/workspaces/{id} with deep `doc` -> 400.
        let bad_ws = client
            .put(format!("http://{addr}/api/workspaces/main"))
            .header("x-muara-owner", attacker)
            .json(&json!({ "name": "DeepWs", "version": 0, "doc": nested_json_arrays(40) }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_ws.status(), StatusCode::BAD_REQUEST);

        // Store on disk must parse cleanly and retain all 5 of the victim's alerts.
        st.store_file.flush(&st.store).await.unwrap();
        let reloaded = crate::store::load_store(&dir.join("muara-store.json")).unwrap();
        assert_eq!(reloaded.alerts[victim].len(), 5, "all 5 victim alerts must survive reload");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn trigger_value_must_be_finite_number_and_deactivate_patch_bypasses_size_cap() {
        let dir = scratch("trigger-val-and-stop");
        let (addr, st) = serving_with_state(&dir, "").await;
        let client = reqwest::Client::new();
        let owner = "test-owner-trigval";

        let created: Value = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({ "market": "BTCUSDT", "price": 95_000.0 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = created["alert"]["id"].as_i64().unwrap();

        // Non-numeric / oversized `triggered.value` payloads must be rejected with 400.
        for bad_val in [
            json!("x".repeat(12 * 1024)),
            json!([1, 2, 3]),
            json!({ "nested": 1 }),
            json!(true),
            Value::Null,
        ] {
            let res = client
                .patch(format!("http://{addr}/api/alerts/{id}"))
                .header("x-muara-owner", owner)
                .json(&json!({ "triggered": { "value": bad_val } }))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "non-number triggered.value must return 400");
        }

        // Alert is still active; finite numeric `triggered.value` succeeds.
        let ok_trig = client
            .patch(format!("http://{addr}/api/alerts/{id}"))
            .header("x-muara-owner", owner)
            .json(&json!({ "triggered": { "value": 95_123.5 } }))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_trig.status(), StatusCode::OK);
        let ok_body: Value = ok_trig.json().await.unwrap();
        assert_eq!(ok_body["alert"]["triggerPrice"], json!(95_123.5));

        // Simulate an already-oversized active alert (> 16 KB) in the store (e.g. from pre-cap data).
        let huge_id = 99_001i64;
        {
            let mut s = st.store.lock().await;
            s.alerts.entry(owner.into()).or_default().insert(
                0,
                json!({
                    "id": huge_id,
                    "market": "ETHUSDT",
                    "condition": "crossing",
                    "price": 3000.0,
                    "active": true,
                    "createdAt": now_ms(),
                    "legacyBlob": "z".repeat(MAX_ALERT_BYTES + 2048),
                }),
            );
        }

        // Adding another key to an already-oversized alert still returns 413.
        let bad_edit = client
            .patch(format!("http://{addr}/api/alerts/{huge_id}"))
            .header("x-muara-owner", owner)
            .json(&json!({ "message": "still too big" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_edit.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // A patch that ONLY stops/deactivates the alert MUST NEVER be rejected by the 16 KB cap.
        let stop_res = client
            .patch(format!("http://{addr}/api/alerts/{huge_id}"))
            .header("x-muara-owner", owner)
            .json(&json!({ "active": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(stop_res.status(), StatusCode::OK, "deactivate-only patch must bypass 16 KB cap");
        let stop_body: Value = stop_res.json().await.unwrap();
        assert_eq!(stop_body["alert"]["active"], json!(false));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn alert_caps_and_alert_log_500_truncation() {
        let dir = scratch("store-caps");
        let (addr, st) = serving_with_state(&dir, "").await;
        let client = reqwest::Client::new();
        let owner = "cap-owner-0001";

        // 1. Seed 199 price alerts + 199 non-price alerts for `owner`, then hit exact 200 cap via HTTP.
        {
            let mut s = st.store.lock().await;
            let list = s.alerts.entry(owner.into()).or_default();
            for i in 0..(MAX_PRICE_ALERTS_PER_OWNER - 1) {
                list.push(json!({ "id": (i + 1) as i64, "market": "BTCUSDT", "price": 100.0, "active": true }));
            }
            for i in 0..(MAX_OTHER_ALERTS_PER_OWNER - 1) {
                list.push(json!({ "id": (10_000 + i) as i64, "market": "BTCUSDT", "kind": "rule", "active": true }));
            }
            s.next_id = 50_000;
        }

        // 200th price alert succeeds; 201st returns 429 with clear JSON error.
        let p200 = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({ "market": "BTCUSDT", "price": 100_000.0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(p200.status(), StatusCode::CREATED);

        let p201 = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({ "market": "BTCUSDT", "price": 100_001.0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(p201.status(), StatusCode::TOO_MANY_REQUESTS);
        let p201_body: Value = p201.json().await.unwrap();
        assert!(p201_body["error"].as_str().is_some());

        // 200th non-price alert succeeds; 201st returns 429 with clear JSON error.
        let o200 = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({ "market": "binance-perp:BTCUSDT", "kind": "rule", "timeframe": "1h", "rule": { "v": 1, "rows": [{ "source": "close", "op": "greater", "target": "1" }] } }))
            .send()
            .await
            .unwrap();
        assert_eq!(o200.status(), StatusCode::CREATED);

        let o201 = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({ "market": "binance-perp:BTCUSDT", "kind": "rule", "timeframe": "1h", "rule": { "v": 1, "rows": [{ "source": "close", "op": "less", "target": "1" }] } }))
            .send()
            .await
            .unwrap();
        assert_eq!(o201.status(), StatusCode::TOO_MANY_REQUESTS);
        let o201_body: Value = o201.json().await.unwrap();
        assert!(o201_body["error"].as_str().is_some());

        // 2. Alert log kept to the last MAX_ALERT_LOG_PER_OWNER (500) entries per owner.
        {
            let mut s = st.store.lock().await;
            let log = s.alert_log.entry(owner.into()).or_default();
            for i in 0..MAX_ALERT_LOG_PER_OWNER {
                log.push(json!({ "id": i as i64, "value": i as f64 }));
            }
        }
        // Trigger 3 active alerts from `owner` -> log must remain capped at 500 with newest first.
        for (idx, val) in [(1i64, 70_001.0), (2i64, 70_002.0), (3i64, 70_003.0)] {
            let res = client
                .patch(format!("http://{addr}/api/alerts/{idx}"))
                .header("x-muara-owner", owner)
                .json(&json!({ "triggered": { "value": val } }))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
        }
        let listed: Value = client
            .get(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let log_arr = listed["log"].as_array().unwrap();
        assert_eq!(log_arr.len(), MAX_ALERT_LOG_PER_OWNER, "alert log must stay capped at 500 entries");
        assert_eq!(log_arr[0]["value"], json!(70_003.0), "newest entry kept at index 0");
        assert_eq!(log_arr[1]["value"], json!(70_002.0));
        assert_eq!(log_arr[2]["value"], json!(70_001.0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_disk_is_insufficient_storage() {
        let status = |kind: std::io::ErrorKind| save_failed(&kind.into()).status();
        assert_eq!(status(std::io::ErrorKind::StorageFull), StatusCode::INSUFFICIENT_STORAGE);
        assert_eq!(status(std::io::ErrorKind::PermissionDenied), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn alert_patch_allows_unprotected_keys_and_blocks_protected_keys() {
        let dir = scratch("alert-protected-keys");
        let addr = serving(&dir, "").await;
        let client = reqwest::Client::new();
        let owner = "test-owner-protected";

        let created: Value = client
            .post(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .json(&json!({
                "market": "BTCUSDT",
                "condition": "crossing_up",
                "price": 100_000.0,
                "atPrice": 99_000.0,
                "owner": "spoofed-on-create",
                "log": [{ "fake": true }]
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = created["alert"]["id"].as_i64().unwrap();
        let orig_created_at = created["alert"]["createdAt"].clone();
        assert!(created["alert"].get("owner").is_none(), "owner must not be stored on alert");
        assert!(created["alert"].get("log").is_none(), "log must not be stored on alert");

        // PATCH with both unprotected keys (market, startPrice, customKey) and protected keys
        // (id, owner, createdAt, log, triggeredAt, triggerPrice).
        let patch_res = client
            .patch(format!("http://{addr}/api/alerts/{id}"))
            .header("x-muara-owner", owner)
            .json(&json!({
                "id": 999_999,
                "owner": "hijacked-owner",
                "createdAt": 12345,
                "log": [{ "forged": true }],
                "triggeredAt": 99999,
                "triggerPrice": 1.0,
                "market": "ETHUSDT",
                "startPrice": 3100.0,
                "customNote": "allowed"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(patch_res.status(), StatusCode::OK);
        let patched: Value = patch_res.json().await.unwrap();
        let alert = &patched["alert"];

        // Unprotected keys updated.
        assert_eq!(alert["market"], json!("ETHUSDT"));
        assert_eq!(alert["startPrice"], json!(3100.0));
        assert_eq!(alert["customNote"], json!("allowed"));

        // Protected keys untouched / absent.
        assert_eq!(alert["id"], json!(id));
        assert_eq!(alert["createdAt"], orig_created_at);
        assert!(alert.get("owner").is_none());
        assert!(alert.get("log").is_none());
        assert!(alert["triggeredAt"].is_null());
        assert!(alert["triggerPrice"].is_null());

        // Owner's alert_log remains empty (no forged log entry).
        let listed: Value = client
            .get(format!("http://{addr}/api/alerts"))
            .header("x-muara-owner", owner)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(listed["log"].as_array().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
