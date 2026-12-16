use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use serde::Serialize;
use serde_json::json;
use tokio::sync::Mutex;
use muara_venues::{
    aster, binance, bingx, bitfinex, bitget, bithumb, bitstamp, bitunix, blofin, bybit, coinbase,
    cryptocom, deribit, gate, hashkey, htx, hyperliquid, idx, kraken, kucoin, lighter, mexc, nado,
    okx, poloniex, upbit, woofi, Exchange, Product, Venue,
};

const TTL: Duration = Duration::from_secs(30 * 60);
/// A venue's list is fetched again, for a symbol it lacks, no oftener than this.
const MISS_REFETCH: Duration = Duration::from_secs(5 * 60);
/// How long a caller waits on that fetch.
const MISS_FETCH_LIMIT: Duration = Duration::from_secs(10);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub struct Catalog {
    http: reqwest::Client,
    binance_spot_rest: String,
    state: Mutex<Option<Cached>>,
    refreshing: Mutex<()>,
    /// When each venue was last fetched for a symbol missing from its list.
    missed: std::sync::Mutex<Vec<(Venue, Instant)>>,
}

struct Cached {
    at: Instant,
    body: Arc<Bytes>,
    wire: Wire,
    by_venue: Vec<(Venue, Vec<Product>)>,
}

#[derive(Clone)]
pub struct Wire {
    pub json: Bytes,
    pub brotli: Bytes,
}

const COLUMNS: [&str; 10] = [
    "symbol",
    "base",
    "quote",
    "priceDecimals",
    "quoteVolume24h",
    "lastPrice",
    "changePct",
    "native",
    "name",
    "class",
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VenueStatus {
    id: &'static str,
    label: &'static str,
    count: usize,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Response<'a> {
    updated_at: i64,
    venues: Vec<&'a VenueStatus>,
    products: Vec<&'a Product>,
}

impl Catalog {
    pub fn new(binance_spot_rest: String, doh: &Arc<crate::dns::Doh>) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .dns_resolver(doh.resolver())
            .user_agent("muara/0.9.1")
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self {
            http,
            binance_spot_rest,
            state: Mutex::new(None),
            refreshing: Mutex::new(()),
            missed: std::sync::Mutex::new(Vec::new()),
        })
    }

    pub fn keep_fresh(self: &Arc<Self>) {
        let catalog = self.clone();
        tokio::spawn(async move {
            loop {
                catalog.refresh(true).await;
                tokio::time::sleep(TTL - Duration::from_secs(120)).await;
            }
        });
    }

    pub async fn wire(&self) -> Wire {
        self.get().await;
        let state = self.state.lock().await;
        state.as_ref().map(|c| c.wire.clone()).expect("read by get")
    }

    async fn text(&self, url: &str) -> Result<String, String> {
        let resp = self.http.get(url).send().await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let body = resp.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("{status}: {}", body.chars().take(200).collect::<String>()));
        }
        Ok(body)
    }

    async fn post(&self, url: &str, body: &'static str) -> Result<String, String> {
        let resp = self
            .http
            .post(url)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("{status}: {}", text.chars().take(200).collect::<String>()));
        }
        Ok(text)
    }

    async fn pair(&self, list: String, tickers: String) -> Result<(String, Option<String>), String> {
        let (list, tickers) = tokio::join!(self.text(&list), self.text(&tickers));
        Ok((list?, tickers.ok()))
    }

    async fn fetch(&self, venue: Venue) -> Result<Vec<Product>, String> {
        let err = |e: muara_venues::VenueError| e.to_string();
        match venue.exchange() {
            Exchange::Okx => {
                let (list, tickers) = self.pair(okx::instruments_url(venue), okx::tickers_url(venue)).await?;
                okx::parse_products(venue, &list, tickers.as_deref()).map_err(err)
            }
            Exchange::Bitget => {
                let (list, tickers) = self.pair(bitget::instruments_url(venue), bitget::tickers_url(venue)).await?;
                bitget::parse_products(venue, &list, tickers.as_deref()).map_err(err)
            }
            Exchange::Hyperliquid => {
                let (coins, xyz) = tokio::join!(
                    self.post(hyperliquid::INFO, hyperliquid::META_AND_CTXS),
                    self.post(hyperliquid::INFO, hyperliquid::XYZ_META_AND_CTXS)
                );
                hyperliquid::parse_products(&coins?, xyz.ok().as_deref()).map_err(err)
            }
            Exchange::Index => Ok(Vec::new()),
            Exchange::Idx => Ok(idx::products()),
            Exchange::Kraken if venue == Venue::KrakenSpot => {
                let (list, tickers) = self.pair(kraken::spot_pairs_url(), kraken::spot_tickers_url()).await?;
                kraken::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Kraken => {
                let (list, tickers) = self
                    .pair(kraken::futures_instruments_url(), kraken::futures_tickers_url())
                    .await?;
                kraken::parse_futures(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Lighter => lighter::parse_products(&self.text(&lighter::details_url()).await?).map_err(err),
            Exchange::Gate if venue == Venue::GateSpot => {
                let (list, tickers) = self.pair(gate::spot_pairs_url(), gate::spot_tickers_url()).await?;
                gate::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Gate => {
                let (list, tickers) = self.pair(gate::contracts_url(), gate::perp_tickers_url()).await?;
                gate::parse_perps(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Aster => {
                let (list, tickers) = self
                    .pair(aster::exchange_info_url(venue), aster::tickers_url(venue))
                    .await?;
                binance::parse_products(venue, &list, tickers.as_deref()).map_err(err)
            }
            Exchange::Htx if venue == Venue::HtxSpot => {
                let (list, tickers) = self.pair(htx::spot_symbols_url(), htx::spot_tickers_url()).await?;
                htx::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Htx => {
                let (list, tickers) = self.pair(htx::contracts_url(), htx::perp_tickers_url()).await?;
                htx::parse_perps(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Bitfinex => {
                let (list, tickers) = self.pair(bitfinex::pairs_url(venue), bitfinex::tickers_url()).await?;
                bitfinex::parse_products(venue, &list, tickers.as_deref()).map_err(err)
            }
            Exchange::Deribit => {
                let (instruments, btc, eth, usdc) = (
                    deribit::instruments_url(),
                    deribit::summary_url("BTC"),
                    deribit::summary_url("ETH"),
                    deribit::summary_url("USDC"),
                );
                let (list, btc, eth, usdc) = tokio::join!(
                    self.text(&instruments),
                    self.text(&btc),
                    self.text(&eth),
                    self.text(&usdc)
                );
                deribit::parse_perps(&list?, &[btc.ok(), eth.ok(), usdc.ok()]).map_err(err)
            }
            Exchange::Bitstamp => {
                let (list, tickers) = self.pair(bitstamp::markets_url(), bitstamp::tickers_url()).await?;
                bitstamp::parse_products(venue, &list, tickers.as_deref()).map_err(err)
            }
            Exchange::Bingx if venue == Venue::BingxSpot => {
                let (list, tickers) = self.pair(bingx::spot_symbols_url(), bingx::spot_tickers_url()).await?;
                bingx::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Bingx => {
                let (list, tickers) = self.pair(bingx::contracts_url(), bingx::perp_tickers_url()).await?;
                bingx::parse_perps(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Bitunix => {
                let (list, tickers) = self.pair(bitunix::pairs_url(), bitunix::tickers_url()).await?;
                bitunix::parse_perps(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Upbit => {
                let (list, tickers) = self.pair(upbit::markets_url(), upbit::tickers_url()).await?;
                upbit::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Bithumb => {
                let (list, tickers) = self.pair(bithumb::markets_url(), bithumb::tickers_url()).await?;
                bithumb::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Kucoin if venue == Venue::KucoinSpot => {
                let (list, tickers) = self.pair(kucoin::spot_symbols_url(), kucoin::spot_tickers_url()).await?;
                kucoin::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Kucoin => kucoin::parse_perps(&self.text(&kucoin::contracts_url()).await?).map_err(err),
            Exchange::Cryptocom => {
                let (list, tickers) = self.pair(cryptocom::instruments_url(), cryptocom::tickers_url()).await?;
                cryptocom::parse_products(venue, &list, tickers.as_deref()).map_err(err)
            }
            Exchange::Hashkey => {
                let (info, tickers) = self.pair(hashkey::info_url(), hashkey::tickers_url()).await?;
                hashkey::parse_products(venue, &info, tickers.as_deref()).map_err(err)
            }
            Exchange::Mexc => {
                let (list, tickers) = self.pair(mexc::contracts_url(), mexc::tickers_url()).await?;
                mexc::parse_perps(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Woofi => {
                let (info, futures) = self.pair(woofi::info_url(), woofi::futures_url()).await?;
                woofi::parse_perps(&info, futures.as_deref()).map_err(err)
            }
            Exchange::Poloniex if venue == Venue::PoloniexSpot => {
                let (list, tickers) = self.pair(poloniex::spot_symbols_url(), poloniex::spot_tickers_url()).await?;
                poloniex::parse_spot(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Poloniex => {
                let (list, tickers) = self.pair(poloniex::contracts_url(), poloniex::perp_tickers_url()).await?;
                poloniex::parse_perps(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Nado => {
                let (symbols, tickers) = self.pair(nado::symbols_url(), nado::tickers_url()).await?;
                nado::parse_perps(&symbols, tickers.as_deref()).map_err(err)
            }
            Exchange::Blofin => {
                let (list, tickers) = self.pair(blofin::instruments_url(), blofin::tickers_url()).await?;
                blofin::parse_perps(&list, tickers.as_deref()).map_err(err)
            }
            Exchange::Coinbase => {
                let (list, stats) = self.pair(coinbase::products_url(), coinbase::stats_url()).await?;
                coinbase::parse_spot(&list, stats.as_deref()).map_err(err)
            }
            Exchange::Binance => {
                let base = if venue == Venue::BinanceSpot {
                    self.binance_spot_rest.as_str()
                } else {
                    binance::PERP_REST
                };
                let (info_url, tickers_url) = (
                    binance::exchange_info_url(base, venue),
                    binance::tickers_url(base, venue),
                );
                let (info, tickers) = tokio::join!(self.text(&info_url), self.text(&tickers_url));
                binance::parse_products(venue, &info?, tickers.ok().as_deref()).map_err(|e| e.to_string())
            }
            Exchange::Bybit => {
                let tickers = self.text(&bybit::tickers_url(bybit::REST, venue)).await.ok();
                let mut out = Vec::new();
                let mut cursor: Option<String> = None;
                for _ in 0..20 {
                    let page = self
                        .text(&bybit::instruments_url(bybit::REST, venue, cursor.as_deref()))
                        .await?;
                    let (products, next) = bybit::parse_instruments(venue, &page, tickers.as_deref())
                        .map_err(|e| e.to_string())?;
                    out.extend(products);
                    match next {
                        Some(c) => cursor = Some(c),
                        None => break,
                    }
                }
                Ok(out)
            }
        }
    }

    pub async fn get(&self) -> Arc<Bytes> {
        if let Some(cached) = self.state.lock().await.as_ref().filter(|c| c.at.elapsed() < TTL) {
            return cached.body.clone();
        }
        self.refresh(false).await
    }

    async fn refresh(&self, force: bool) -> Arc<Bytes> {
        let _one = self.refreshing.lock().await;
        if !force {
            if let Some(cached) = self.state.lock().await.as_ref().filter(|c| c.at.elapsed() < TTL) {
                return cached.body.clone();
            }
        }
        let results = futures_util::future::join_all(Venue::ALL.iter().map(|v| self.fetch(*v))).await;
        let previous = self
            .state
            .lock()
            .await
            .as_ref()
            .map(|c| c.by_venue.clone())
            .unwrap_or_default();
        let mut by_venue = Vec::new();
        let mut venues = Vec::new();
        for (venue, result) in Venue::ALL.into_iter().zip(results) {
            let (products, error) = match result {
                Ok(p) => (p, None),
                Err(e) => {
                    tracing::warn!(venue = venue.id(), error = %e, "catalogue fetch failed");
                    (
                        previous
                            .iter()
                            .find(|(v, _)| *v == venue)
                            .map(|(_, p)| p.clone())
                            .unwrap_or_default(),
                        Some(e),
                    )
                }
            };
            venues.push(VenueStatus {
                id: venue.id(),
                label: venue.label(),
                count: products.len(),
                error,
            });
            by_venue.push((venue, products));
        }
        muara_venues::catalog::spread_classes(
            &mut by_venue
                .iter_mut()
                .flat_map(|(_, p)| p.iter_mut())
                .collect::<Vec<_>>(),
        );
        let updated_at = now_ms();
        let response = Response {
            updated_at,
            venues: venues.iter().collect(),
            products: by_venue.iter().flat_map(|(_, p)| p).collect(),
        };
        let body = Arc::new(Bytes::from(
            serde_json::to_vec(&response).expect("catalogue serialises"),
        ));
        let json = Bytes::from(
            serde_json::to_vec(&wire_of(updated_at, &venues, &by_venue)).expect("catalogue serialises"),
        );
        let plain = json.clone();
        let brotli = tokio::task::spawn_blocking(move || compress(&plain))
            .await
            .unwrap_or_default();
        *self.state.lock().await = Some(Cached {
            at: Instant::now(),
            body: body.clone(),
            wire: Wire {
                json,
                brotli: Bytes::from(brotli),
            },
            by_venue,
        });
        body
    }

    /// Whether `venue` lists `symbol`, by the list the server holds now: `None` when it
    /// holds none for that venue (offline, or not fetched yet), so nothing waits on the network.
    pub async fn lists(&self, venue: Venue, symbol: &str) -> Option<bool> {
        let state = self.state.lock().await;
        let products = &state.as_ref()?.by_venue.iter().find(|(v, _)| *v == venue)?.1;
        (!products.is_empty()).then(|| products.iter().any(|p| p.symbol == symbol))
    }

    /// `lists`, and when the symbol is not in the list held, the venue's list is
    /// fetched again first (once per venue per five minutes, for no longer than ten
    /// seconds) and asked again: a market listed since the last full refresh, up
    /// to half an hour ago, is not turned away.
    pub async fn lists_or_refetch(&self, venue: Venue, symbol: &str) -> Option<bool> {
        self.lists_or_else(venue, symbol, |venue| self.fetch(venue)).await
    }

    async fn lists_or_else<F, Fut>(&self, venue: Venue, symbol: &str, fetch: F) -> Option<bool>
    where
        F: FnOnce(Venue) -> Fut,
        Fut: std::future::Future<Output = Result<Vec<Product>, String>>,
    {
        let held = self.lists(venue, symbol).await;
        if held != Some(false) || !self.may_refetch(venue) {
            return held;
        }
        match tokio::time::timeout(MISS_FETCH_LIMIT, fetch(venue)).await {
            Ok(Ok(products)) if !products.is_empty() => self.put_venue(venue, products).await,
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!(venue = venue.id(), error = %e, "list refetch for a missing symbol failed"),
            Err(_) => tracing::warn!(venue = venue.id(), "list refetch for a missing symbol timed out"),
        }
        self.lists(venue, symbol).await
    }

    /// Whether `venue` may be fetched for a missing symbol now: once per `MISS_REFETCH`,
    /// counted from the attempt, so a venue that is down is not tried by every request.
    fn may_refetch(&self, venue: Venue) -> bool {
        let mut missed = self.missed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        match missed.iter_mut().find(|(v, _)| *v == venue) {
            Some((_, at)) if now.duration_since(*at) < MISS_REFETCH => false,
            Some((_, at)) => {
                *at = now;
                true
            }
            None => {
                missed.push((venue, now));
                true
            }
        }
    }

    /// Put `products` in as the list `venue` has, leaving the rest of what is held as it is.
    async fn put_venue(&self, venue: Venue, products: Vec<Product>) {
        let mut state = self.state.lock().await;
        let Some(cached) = state.as_mut() else { return };
        match cached.by_venue.iter_mut().find(|(v, _)| *v == venue) {
            Some(slot) => slot.1 = products,
            None => cached.by_venue.push((venue, products)),
        }
    }

    #[cfg(test)]
    fn products_for_test(venue: Venue, symbols: &[&str]) -> Vec<Product> {
        symbols
            .iter()
            .map(|symbol| Product {
                market: format!("{}:{symbol}", venue.id()),
                venue: venue.id(),
                symbol: (*symbol).to_string(),
                base: String::new(),
                quote: String::new(),
                kind: "perp",
                native: None,
                name: None,
                price_decimals: None,
                quote_volume_24h: None,
                last_price: None,
                change_pct: None,
                class: None,
            })
            .collect()
    }

    /// Put `symbols` in as the list `venue` has, as a fetch would.
    #[cfg(test)]
    pub async fn hold_for_test(&self, venue: Venue, symbols: &[&str]) {
        let products = Self::products_for_test(venue, symbols);
        let mut state = self.state.lock().await;
        let cached = state.get_or_insert_with(|| Cached {
            at: Instant::now(),
            body: Arc::new(Bytes::new()),
            wire: Wire { json: Bytes::new(), brotli: Bytes::new() },
            by_venue: Vec::new(),
        });
        cached.by_venue.retain(|(v, _)| *v != venue);
        cached.by_venue.push((venue, products));
    }

    #[allow(dead_code)]
    pub fn last_price_of(&self, _venue: Venue, _sym: &str) -> Option<f64> {
        let _ = HashMap::<String, f64>::new();
        None
    }
}

fn wire_of(updated_at: i64, venues: &[VenueStatus], by_venue: &[(Venue, Vec<Product>)]) -> serde_json::Value {
    let figures = |v: f64| {
        if v == 0.0 || !v.is_finite() {
            return v;
        }
        let scale = 10f64.powi(3i32.saturating_sub(v.abs().log10().floor() as i32));
        (v * scale).round() / scale
    };
    let markets: serde_json::Map<String, serde_json::Value> = by_venue
        .iter()
        .map(|(venue, products)| {
            let rows = products
                .iter()
                .map(|p| {
                    let mut row = vec![
                        json!(p.symbol),
                        json!(p.base),
                        json!(p.quote),
                        json!(p.price_decimals),
                        json!(p.quote_volume_24h.map(figures)),
                        json!(p.last_price),
                        json!(p.change_pct.map(|c| (c * 100.0).round() / 100.0)),
                        json!(p.native),
                        json!(p.name),
                        json!(p.class),
                    ];
                    while row.last().is_some_and(serde_json::Value::is_null) {
                        row.pop();
                    }
                    serde_json::Value::Array(row)
                })
                .collect();
            (venue.id().to_string(), serde_json::Value::Array(rows))
        })
        .collect();
    json!({ "updatedAt": updated_at, "venues": venues, "columns": COLUMNS, "markets": markets })
}

fn compress(plain: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(plain.len() / 4);
    let params = brotli::enc::BrotliEncoderParams {
        quality: 11,
        lgwin: 22,
        ..Default::default()
    };
    let _ = brotli::BrotliCompress(&mut std::io::Cursor::new(plain), &mut out, &params);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn catalog() -> Catalog {
        Catalog::new(binance::SPOT_REST.to_string(), &crate::dns::Doh::new().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn a_symbol_missing_from_the_list_looks_for_a_new_one_once_in_five_minutes() {
        let catalog = catalog();
        let venue = Venue::BybitPerp;
        let calls = AtomicUsize::new(0);
        let fetch = |symbols: &'static [&'static str]| {
            let calls = &calls;
            move |venue: Venue| async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok::<_, String>(Catalog::products_for_test(venue, symbols))
            }
        };

        // No list held: nothing to look for, nothing fetched.
        assert_eq!(catalog.lists_or_else(venue, "NEWUSDT", fetch(&["NEWUSDT"])).await, None);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        catalog.hold_for_test(venue, &["BTCUSDT"]).await;
        assert_eq!(catalog.lists_or_else(venue, "BTCUSDT", fetch(&["BTCUSDT"])).await, Some(true), "in the list: no fetch");
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // A new listing is found by the one fetch, and the list keeps it.
        assert_eq!(catalog.lists_or_else(venue, "NEWUSDT", fetch(&["BTCUSDT", "NEWUSDT"])).await, Some(true));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(catalog.lists(venue, "NEWUSDT").await, Some(true));

        // Another that is not listed: the venue was fetched a moment ago, so it is refused as it stood.
        assert_eq!(catalog.lists_or_else(venue, "NOPEUSDT", fetch(&["BTCUSDT", "NEWUSDT", "NOPEUSDT"])).await, Some(false));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "once per venue per five minutes");

        // Another venue is its own.
        catalog.hold_for_test(Venue::BinancePerp, &["ETHUSDT"]).await;
        assert_eq!(catalog.lists_or_else(Venue::BinancePerp, "LATEUSDT", fetch(&["ETHUSDT", "LATEUSDT"])).await, Some(true));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Five minutes on, it is looked for again; a fetch that fails leaves the list as it was.
        catalog.missed.lock().unwrap().iter_mut().for_each(|(_, at)| *at = Instant::now().checked_sub(MISS_REFETCH + Duration::from_secs(1)).unwrap());
        let failing = |_: Venue| async { Err::<Vec<Product>, String>("down".into()) };
        assert_eq!(catalog.lists_or_else(venue, "NOPEUSDT", failing).await, Some(false));
        assert_eq!(catalog.lists(venue, "NEWUSDT").await, Some(true), "the list held stands");
        assert_eq!(catalog.lists_or_else(venue, "NOPEUSDT", fetch(&["NOPEUSDT"])).await, Some(false), "and the failed try counts as the five minutes' one");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
