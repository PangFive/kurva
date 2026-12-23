use std::collections::HashMap;
use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha1::Sha1;
use tokio::sync::Mutex;

use crate::admission::{Busy, UpstreamLimiter};

const CACHE_SHORT_MS: i64 = 15_000;
const CACHE_BOOK_LIVE_MS: i64 = 4_000;
/// How long a failed order-flow read is remembered, for every client at once: a feed that is down
/// is asked about once in this time, however many pages and browsers ask. `fresh=1` does not skip it.
const CACHE_FAIL_MS: i64 = 5_000;
/// A `fresh=1` read with no `since` is answered from a cached latest page younger than this: a client
/// looping on `fresh` reaches the data feed once in this time per page, not once per request.
const ORDERFLOW_FRESH_MIN_AGE_MS: i64 = 3_000;
/// The most answers held at once, the oldest let go first past it: each is a parsed page,
/// a footprint's tens of megabytes, and every paged or timed request has a key of its own.
const CACHE_MOST: usize = 256;
/// The most bytes of footprint pages held, as the JSON sent: a page is about 1.7 MB.
const PAGES_MOST_BYTES: usize = 48 * 1024 * 1024;
const TOTP_SECRET_B32: &str = "I65VU7K5ZQL7WB4E";
const LIQ_AES_KEY: &[u8; 32] = b"1f68efd73f8d4921acc0dead41dd39bc";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

// ------------------------------------------------------------------ Pure-Rust AES-128/256 ECB + Base32 TOTP + Inflate

#[rustfmt::skip]
const SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

#[rustfmt::skip]
const INV_SBOX: [u8; 256] = [
    0x52,0x09,0x6a,0xd5,0x30,0x36,0xa5,0x38,0xbf,0x40,0xa3,0x9e,0x81,0xf3,0xd7,0xfb,
    0x7c,0xe3,0x39,0x82,0x9b,0x2f,0xff,0x87,0x34,0x8e,0x43,0x44,0xc4,0xde,0xe9,0xcb,
    0x54,0x7b,0x94,0x32,0xa6,0xc2,0x23,0x3d,0xee,0x4c,0x95,0x0b,0x42,0xfa,0xc3,0x4e,
    0x08,0x2e,0xa1,0x66,0x28,0xd9,0x24,0xb2,0x76,0x5b,0xa2,0x49,0x6d,0x8b,0xd1,0x25,
    0x72,0xf8,0xf6,0x64,0x86,0x68,0x98,0x16,0xd4,0xa4,0x5c,0xcc,0x5d,0x65,0xb6,0x92,
    0x6c,0x70,0x48,0x50,0xfd,0xed,0xb9,0xda,0x5e,0x15,0x46,0x57,0xa7,0x8d,0x9d,0x84,
    0x90,0xd8,0xab,0x00,0x8c,0xbc,0xd3,0x0a,0xf7,0xe4,0x58,0x05,0xb8,0xb3,0x45,0x06,
    0xd0,0x2c,0x1e,0x8f,0xca,0x3f,0x0f,0x02,0xc1,0xaf,0xbd,0x03,0x01,0x13,0x8a,0x6b,
    0x3a,0x91,0x11,0x41,0x4f,0x67,0xdc,0xea,0x97,0xf2,0xcf,0xce,0xf0,0xb4,0xe6,0x73,
    0x96,0xac,0x74,0x22,0xe7,0xad,0x35,0x85,0xe2,0xf9,0x37,0xe8,0x1c,0x75,0xdf,0x6e,
    0x47,0xf1,0x1a,0x71,0x1d,0x29,0xc5,0x89,0x6f,0xb7,0x62,0x0e,0xaa,0x18,0xbe,0x1b,
    0xfc,0x56,0x3e,0x4b,0xc6,0xd2,0x79,0x20,0x9a,0xdb,0xc0,0xfe,0x78,0xcd,0x5a,0xf4,
    0x1f,0xdd,0xa8,0x33,0x88,0x07,0xc7,0x31,0xb1,0x12,0x10,0x59,0x27,0x80,0xec,0x5f,
    0x60,0x51,0x7f,0xa9,0x19,0xb5,0x4a,0x0d,0x2d,0xe5,0x7a,0x9f,0x93,0xc9,0x9c,0xef,
    0xa0,0xe0,0x3b,0x4d,0xae,0x2a,0xf5,0xb0,0xc8,0xeb,0xbb,0x3c,0x83,0x53,0x99,0x61,
    0x17,0x2b,0x04,0x7e,0xba,0x77,0xd6,0x26,0xe1,0x69,0x14,0x63,0x55,0x21,0x0c,0x7d,
];

const RCON: [u8; 11] = [0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ (((x >> 7) & 1) * 0x1b)
}

#[inline]
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            r ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    r
}

fn expand_key(key: &[u8]) -> (usize, Vec<u8>) {
    let nk = key.len() / 4; // 4 (AES-128) or 8 (AES-256)
    let nr = nk + 6; // 10 or 14 rounds
    let mut w = vec![0u8; 4 * (4 * (nr + 1))];
    w[..key.len()].copy_from_slice(key);
    let mut i = nk;
    while i < 4 * (nr + 1) {
        let mut temp = [w[4 * (i - 1)], w[4 * (i - 1) + 1], w[4 * (i - 1) + 2], w[4 * (i - 1) + 3]];
        if i % nk == 0 {
            temp = [
                SBOX[temp[1] as usize] ^ RCON[i / nk],
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
                SBOX[temp[0] as usize],
            ];
        } else if nk > 6 && i % nk == 4 {
            temp = [
                SBOX[temp[0] as usize],
                SBOX[temp[1] as usize],
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
            ];
        }
        for c in 0..4 {
            w[4 * i + c] = w[4 * (i - nk) + c] ^ temp[c];
        }
        i += 1;
    }
    (nr, w)
}

fn add_round_key(s: &mut [u8; 16], rk: &[u8]) {
    for i in 0..16 {
        s[i] ^= rk[i];
    }
}

fn aes_encrypt_block(block: &[u8], nr: usize, w: &[u8]) -> [u8; 16] {
    let mut s = [0u8; 16];
    s.copy_from_slice(block);
    add_round_key(&mut s, &w[0..16]);
    for r in 1..nr {
        for b in &mut s {
            *b = SBOX[*b as usize];
        }
        // ShiftRows
        s = [
            s[0], s[5], s[10], s[15], s[4], s[9], s[14], s[3], s[8], s[13], s[2], s[7], s[12],
            s[1], s[6], s[11],
        ];
        // MixColumns
        for col in 0..4 {
            let c = col * 4;
            let [a0, a1, a2, a3] = [s[c], s[c + 1], s[c + 2], s[c + 3]];
            s[c] = gmul(a0, 2) ^ gmul(a1, 3) ^ a2 ^ a3;
            s[c + 1] = a0 ^ gmul(a1, 2) ^ gmul(a2, 3) ^ a3;
            s[c + 2] = a0 ^ a1 ^ gmul(a2, 2) ^ gmul(a3, 3);
            s[c + 3] = gmul(a0, 3) ^ a1 ^ a2 ^ gmul(a3, 2);
        }
        add_round_key(&mut s, &w[r * 16..(r + 1) * 16]);
    }
    for b in &mut s {
        *b = SBOX[*b as usize];
    }
    s = [
        s[0], s[5], s[10], s[15], s[4], s[9], s[14], s[3], s[8], s[13], s[2], s[7], s[12], s[1],
        s[6], s[11],
    ];
    add_round_key(&mut s, &w[nr * 16..(nr + 1) * 16]);
    s
}

fn aes_decrypt_block(block: &[u8], nr: usize, w: &[u8]) -> [u8; 16] {
    let mut s = [0u8; 16];
    s.copy_from_slice(block);
    add_round_key(&mut s, &w[nr * 16..(nr + 1) * 16]);
    for r in (1..nr).rev() {
        // InvShiftRows
        s = [
            s[0], s[13], s[10], s[7], s[4], s[1], s[14], s[11], s[8], s[5], s[2], s[15], s[12],
            s[9], s[6], s[3],
        ];
        for b in &mut s {
            *b = INV_SBOX[*b as usize];
        }
        add_round_key(&mut s, &w[r * 16..(r + 1) * 16]);
        // InvMixColumns
        for col in 0..4 {
            let c = col * 4;
            let [a0, a1, a2, a3] = [s[c], s[c + 1], s[c + 2], s[c + 3]];
            s[c] = gmul(a0, 14) ^ gmul(a1, 11) ^ gmul(a2, 13) ^ gmul(a3, 9);
            s[c + 1] = gmul(a0, 9) ^ gmul(a1, 14) ^ gmul(a2, 11) ^ gmul(a3, 13);
            s[c + 2] = gmul(a0, 13) ^ gmul(a1, 9) ^ gmul(a2, 14) ^ gmul(a3, 11);
            s[c + 3] = gmul(a0, 11) ^ gmul(a1, 13) ^ gmul(a2, 9) ^ gmul(a3, 14);
        }
    }
    s = [
        s[0], s[13], s[10], s[7], s[4], s[1], s[14], s[11], s[8], s[5], s[2], s[15], s[12], s[9],
        s[6], s[3],
    ];
    for b in &mut s {
        *b = INV_SBOX[*b as usize];
    }
    add_round_key(&mut s, &w[0..16]);
    s
}

fn aes_ecb_pkcs7_encrypt(key: &[u8], plain: &[u8]) -> Vec<u8> {
    let (nr, w) = expand_key(key);
    let pad_len = 16 - (plain.len() % 16);
    let mut padded = Vec::with_capacity(plain.len() + pad_len);
    padded.extend_from_slice(plain);
    padded.resize(plain.len() + pad_len, pad_len as u8);
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.chunks_exact(16) {
        out.extend_from_slice(&aes_encrypt_block(chunk, nr, &w));
    }
    out
}

fn aes_ecb_pkcs7_decrypt(key: &[u8], cipher: &[u8]) -> Option<Vec<u8>> {
    if cipher.is_empty() || cipher.len() % 16 != 0 {
        return None;
    }
    let (nr, w) = expand_key(key);
    let mut out = Vec::with_capacity(cipher.len());
    for chunk in cipher.chunks_exact(16) {
        out.extend_from_slice(&aes_decrypt_block(chunk, nr, &w));
    }
    let pad = *out.last()? as usize;
    if pad == 0 || pad > 16 || out.len() < pad {
        return None;
    }
    out.truncate(out.len() - pad);
    Some(out)
}

fn decode_base32(input: &str) -> Vec<u8> {
    let mut bits = 0u32;
    let mut val = 0u32;
    let mut out = Vec::new();
    for ch in input.trim_end_matches('=').bytes() {
        let v = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => (ch.to_ascii_uppercase() - b'A') as u32,
            b'2'..=b'7' => (ch - b'2' + 26) as u32,
            _ => continue,
        };
        val = (val << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((val >> bits) & 0xff) as u8);
        }
    }
    out
}

fn totp_6digits(secret_b32: &str, unix_sec: i64) -> String {
    let key = decode_base32(secret_b32);
    let counter = (unix_sec / 30) as u64;
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(&key).expect("HMAC key");
    mac.update(&counter.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[19] & 0x0f) as usize;
    let code = ((u32::from(h[off] & 0x7f)) << 24)
        | (u32::from(h[off + 1]) << 16)
        | (u32::from(h[off + 2]) << 8)
        | u32::from(h[off + 3]);
    format!("{:06}", code % 1_000_000)
}

fn make_liq_heatmap_token() -> String {
    let sec = now_ms() / 1000;
    let plain = format!("{sec},{}", totp_6digits(TOTP_SECRET_B32, sec));
    let enc = aes_ecb_pkcs7_encrypt(LIQ_AES_KEY, plain.as_bytes());
    B64.encode(enc)
}

fn decompress_payload(raw: &[u8]) -> Option<String> {
    let mut s = String::new();
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        GzDecoder::new(raw).read_to_string(&mut s).ok()?;
    } else if !raw.is_empty() && raw[0] == 0x78 {
        ZlibDecoder::new(raw).read_to_string(&mut s).ok()?;
    } else {
        let mut def = DeflateDecoder::new(raw);
        if def.read_to_string(&mut s).is_err() {
            s = String::from_utf8_lossy(raw).into_owned();
        }
    }
    let trimmed = s.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        Some(trimmed[1..trimmed.len() - 1].to_string())
    } else {
        Some(trimmed.to_string())
    }
}

fn decrypt_cg_layer(b64: &str, key16: &[u8]) -> Option<String> {
    if key16.len() != 16 {
        return None;
    }
    let cipher = B64.decode(b64.trim()).ok()?;
    let raw = aes_ecb_pkcs7_decrypt(key16, &cipher)?;
    decompress_payload(&raw)
}

// ------------------------------------------------------------------ Helpers

fn base_coin(symbol: &str) -> String {
    let up = symbol.to_uppercase();
    for suf in ["USDT", "USDC", "FDUSD", "BUSD", "USD"] {
        if let Some(stem) = up.strip_suffix(suf) {
            if !stem.is_empty() {
                return stem.to_string();
            }
        }
    }
    up
}

fn feed_interval(iv: &str) -> &'static str {
    match iv {
        "1m" | "m1" => "m1",
        "3m" | "m3" => "m3",
        "5m" | "m5" => "m5",
        "15m" | "m15" => "m15",
        "30m" | "m30" => "m30",
        "2h" | "h2" => "h2",
        "4h" | "h4" => "h4",
        "6h" | "h6" => "h6",
        "12h" | "h12" => "h12",
        "1d" | "d1" | "1D" => "d1",
        _ => "h1",
    }
}

fn binance_interval(iv: &str) -> &'static str {
    match iv {
        "1m" | "m1" => "1m",
        "3m" | "m3" => "3m",
        "5m" | "m5" => "5m",
        "15m" | "m15" => "15m",
        "30m" | "m30" => "30m",
        "2h" | "h2" => "2h",
        "4h" | "h4" => "4h",
        "6h" | "h6" => "6h",
        "12h" | "h12" => "12h",
        "1d" | "d1" | "1D" => "1d",
        _ => "1h",
    }
}

fn interval_ms(iv: &str) -> i64 {
    match feed_interval(iv) {
        "m1" => 60_000,
        "m3" => 180_000,
        "m5" => 300_000,
        "m15" => 900_000,
        "m30" => 1_800_000,
        "h2" => 7_200_000,
        "h4" => 14_400_000,
        "h6" => 21_600_000,
        "h12" => 43_200_000,
        "d1" => 86_400_000,
        _ => 3_600_000,
    }
}

fn num_val(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(0.0)
}

fn i64_val(v: &Value) -> i64 {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        .unwrap_or(0)
}

fn norm_ts_ms(ts: i64) -> i64 {
    if ts > 0 && ts < 10_000_000_000 {
        ts * 1000
    } else {
        ts
    }
}

#[derive(Clone)]
struct CachedJson {
    at: i64,
    /// How long it is served for: past it, it is let go.
    keep: i64,
    val: Value,
}

/// A footprint page as the JSON sent.
struct CachedPage {
    at: i64,
    keep: i64,
    body: std::sync::Arc<[u8]>,
}

/// The pages no request will be served again let go, and the oldest past
/// `PAGES_MOST_BYTES`, room left for `incoming` bytes more.
fn trim_pages(pages: &mut HashMap<String, CachedPage>, now: i64, incoming: usize) {
    pages.retain(|_, c| now - c.at < c.keep);
    let mut total: usize = pages.values().map(|c| c.body.len()).sum::<usize>() + incoming;
    if total > PAGES_MOST_BYTES {
        let mut by_age: Vec<(i64, String)> = pages.iter().map(|(k, c)| (c.at, k.clone())).collect();
        by_age.sort_unstable();
        for (_, key) in by_age {
            if total <= PAGES_MOST_BYTES {
                break;
            }
            if let Some(c) = pages.remove(&key) {
                total -= c.body.len();
            }
        }
    }
}

/// The answers no request will be served again let go, and the oldest past
/// `CACHE_MOST`, room left for the one about to go in.
fn trim_cache(cache: &mut HashMap<String, CachedJson>, now: i64) {
    cache.retain(|_, c| now - c.at < c.keep);
    if cache.len() >= CACHE_MOST {
        let mut by_age: Vec<(i64, String)> = cache.iter().map(|(k, c)| (c.at, k.clone())).collect();
        by_age.sort_unstable();
        let extra = cache.len() + 1 - CACHE_MOST;
        for (_, key) in by_age.into_iter().take(extra) {
            cache.remove(&key);
        }
    }
}

#[derive(Deserialize)]
pub struct FeedKlineQuery {
    pub symbol: Option<String>,
    pub interval: Option<String>,
    pub kind: Option<String>,
    /// The chart's market (`binance-perp:BTCUSDT`): the series that exist for one exchange's contract only
    /// (the taker buy/sell ones) are answered for that market, and for no other.
    pub market: Option<String>,
}

/// The market list, as the reference asks for it: every coin across all
/// exchanges (`mode=coins`), or one row per instrument (`mode=tickers`).
#[derive(Deserialize, Default)]
pub struct MarketListQuery {
    pub mode: Option<String>,
    pub sort: Option<String>,
    pub order: Option<String>,
    pub page: Option<u32>,
    pub size: Option<u32>,
    /// Coins: the tags to list (`assetClass:crypto`).
    pub tags: Option<String>,
    /// Tickers: `PERPETUAL`, `DELIVERY` or `SPOT`.
    pub kind: Option<String>,
    pub ex: Option<String>,
    pub keyword: Option<String>,
    pub asset: Option<String>,
}

/// The large trades of one instrument (`Binance_BTCUSDT`), or of the one
/// that stands for a market of this app's (`okx-perp:BTCUSDT`), over a span in seconds.
#[derive(Deserialize)]
pub struct LargeTradesQuery {
    /// Still accepted, never read: a bare instrument name is no market (see `large_trades`).
    #[allow(dead_code)]
    pub symbol: Option<String>,
    pub market: Option<String>,
    pub interval: Option<String>,
    #[serde(rename = "startTime")]
    pub start_time: i64,
    #[serde(rename = "endTime")]
    pub end_time: i64,
}

/// The feed's instrument for a market of this app's (`okx-perp:BTCUSDT`): its
/// own exchange's where the feed lists large trades for it (the Binance, OKX,
/// Bybit and Gate perpetuals), else none: another exchange's or a spot market's
/// bubbles come only from its own live trades, never the Binance perpetual's. A name
/// with no venue in it is no market's: it gets none either, never Binance's by default.
pub fn large_trades_instrument(market: &str) -> Option<String> {
    let (venue, flat) = market_flat(market)?;
    match venue {
        "binance-perp" => Some(format!("Binance_{flat}")),
        "bybit-perp" => Some(format!("Bybit_{flat}")),
        "okx-perp" => usdt_base(&flat).map(|base| format!("OKX_{base}-USDT-SWAP")),
        "gate-perp" => usdt_base(&flat).map(|base| format!("Gate_{base}_USDT")),
        _ => None,
    }
}

/// The venue of a market of this app's and its symbol flattened to capitals and digits (`BTC-USDT-SWAP` is `BTCUSDT`).
fn market_flat(market: &str) -> Option<(&str, String)> {
    let (venue, sym) = market.split_once(':')?;
    let flat: String = sym.to_uppercase().replace("-SWAP", "").chars().filter(char::is_ascii_alphanumeric).collect();
    (!flat.is_empty()).then_some((venue, flat))
}

/// The coin of a USDT-margined contract's flat symbol (`BTCUSDT` is `BTC`). OKX's and Gate's instruments are
/// named by it and the feed carries only their USDT contracts: `BTCUSDC` or `BTCUSD` is another contract, and
/// reading it as this one would show another contract's order flow as its own.
fn usdt_base(flat: &str) -> Option<&str> {
    flat.strip_suffix("USDT").filter(|base| !base.is_empty())
}

/// The order-flow history feed's instrument for a market of this app's: only
/// the four perpetual venues the feed actually carries, never borrowing
/// Binance perpetual data for spot or another exchange, and for OKX and Gate only the contract it has
/// (the USDT one).
pub fn orderflow_instrument(market: &str) -> Option<String> {
    large_trades_instrument(market)
}

/// One market-list row's derivatives figure: its instrument's key
/// (`Binance_BTCUSDT`) and the column (`d_fr`, `d_oi1`…).
#[derive(Deserialize)]
pub struct MarketDerivedQuery {
    pub symbol: String,
    pub col: String,
}

/// What a derivatives column reads: the feed channel, its bars, how many, and how they are summed up.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Derive {
    /// The last bar's close.
    Last,
    /// The change from the first bar's open to the last close, in percent.
    Change,
    /// The sum of a column over the bars.
    Sum(usize),
    /// Both liquidation columns summed.
    SumBoth,
    /// Column 1 over column 2, summed.
    Ratio,
    /// Column 1 less column 2, summed.
    Net,
}

/// The reference's derivatives columns: channel, interval, bars, and the figure.
fn derived_column(col: &str) -> Option<(&'static str, &'static str, usize, Derive)> {
    Some(match col {
        "d_fr" => ("fr_kline", "h1", 2, Derive::Last),
        "d_oi1" => ("usd#oi_kline", "m5", 12, Derive::Change),
        "d_oi4" => ("usd#oi_kline", "h1", 4, Derive::Change),
        "d_oi" => ("usd#oi_kline", "h1", 24, Derive::Change),
        "d_liq" => ("liq_kline", "h1", 24, Derive::SumBoth),
        "d_liql" => ("liq_kline", "h1", 24, Derive::Sum(1)),
        "d_liqs" => ("liq_kline", "h1", 24, Derive::Sum(2)),
        "d_lsa" => ("global_account_ohlc", "h1", 2, Derive::Last),
        "d_lst" => ("top_position_ohlc", "h1", 2, Derive::Last),
        "d_lsta" => ("top_account_ohlc", "h1", 2, Derive::Last),
        "d_tk" => ("buy_sell_vol_kline", "h1", 24, Derive::Ratio),
        "d_net" => ("buy_sell_vol_kline", "h1", 24, Derive::Net),
        "d_basis" => ("spread_index", "h1", 2, Derive::Last),
        _ => return None,
    })
}

/// A column's figure over `rows` (each `[time, open, high, low, close…]`), oldest first; none where the bars say nothing.
fn derive(rows: &[Value], how: Derive) -> Option<f64> {
    let at = |r: &Value, i: usize| r.get(i).map(num_val).filter(|v| v.is_finite());
    let sum = |i: usize| rows.iter().map(|r| at(r, i).unwrap_or(0.0)).sum::<f64>();
    let last = |i: usize| rows.iter().rev().find_map(|r| at(r, i));
    match how {
        Derive::Last => last(4),
        Derive::Change => {
            let first = rows.first().and_then(|r| at(r, 1)).filter(|v| *v > 0.0)?;
            Some((last(4)? - first) / first * 100.0)
        }
        Derive::Sum(i) => (!rows.is_empty()).then(|| sum(i)),
        Derive::SumBoth => (!rows.is_empty()).then(|| sum(1) + sum(2)),
        Derive::Ratio => {
            let sells = sum(2);
            (sells > 0.0).then(|| sum(1) / sells)
        }
        Derive::Net => (!rows.is_empty()).then(|| sum(1) - sum(2)),
    }
}

#[derive(Deserialize)]
pub struct FeedLiqHeatQuery {
    pub symbol: Option<String>,
    pub interval: Option<String>,
    pub model: Option<u8>,
}

#[derive(Deserialize)]
pub struct FeedObHeatQuery {
    pub symbol: Option<String>,
    pub interval: Option<String>,
    pub limit: Option<usize>,
    pub unit: Option<String>,
    pub mode: Option<String>,
    /// `bin`: the columns as little-endian float64s, see `heatmap_bytes`.
    pub format: Option<String>,
    /// `1` (or `true`): include each column's book mid in `format=bin` right after its level count.
    pub mids: Option<String>,
    /// Where the page ends, in ms or seconds: an older page than the newest.
    pub end: Option<i64>,
}

/// Compress a binary response according to `Accept-Encoding`, picking brotli
/// (quality 4, ~7x smaller on float64 heatmaps) then gzip (fast level 3, ~4x smaller).
/// Small payloads (< 1 KiB) are returned uncompressed.
pub fn compress_for_accept(accept_encoding: Option<&str>, raw: &[u8]) -> (Option<&'static str>, Vec<u8>) {
    if raw.len() < 1024 {
        return (None, raw.to_vec());
    }
    let ae = accept_encoding.unwrap_or("").to_ascii_lowercase();
    let accepts = |enc: &str| {
        ae.split(',').any(|part| {
            let mut it = part.trim().split(';');
            let token = it.next().unwrap_or("").trim();
            if token != enc {
                return false;
            }
            // Reject explicit q=0
            !it.any(|p| p.trim().strip_prefix("q=").and_then(|q| q.parse::<f32>().ok()).is_some_and(|q| q <= 0.0))
        })
    };
    if accepts("br") {
        let mut out = Vec::with_capacity(raw.len() / 5);
        let params = brotli::enc::BrotliEncoderParams {
            quality: 4,
            lgwin: 20,
            ..Default::default()
        };
        let mut reader = raw;
        if brotli::BrotliCompress(&mut reader, &mut out, &params).is_ok() && out.len() < raw.len() {
            return (Some("br"), out);
        }
    }
    if accepts("gzip") {
        let mut enc = flate2::write::GzEncoder::new(Vec::with_capacity(raw.len() / 3), flate2::Compression::new(3));
        if enc.write_all(raw).is_ok() {
            if let Ok(out) = enc.finish() {
                if out.len() < raw.len() {
                    return (Some("gzip"), out);
                }
            }
        }
    }
    (None, raw.to_vec())
}

/// Which encoding token `compress_for_accept` will choose, for cache keying.
fn accepted_encoding_key(accept_encoding: Option<&str>) -> &'static str {
    let ae = accept_encoding.unwrap_or("").to_ascii_lowercase();
    let accepts = |enc: &str| {
        ae.split(',').any(|part| {
            let mut it = part.trim().split(';');
            let token = it.next().unwrap_or("").trim();
            if token != enc {
                return false;
            }
            !it.any(|p| p.trim().strip_prefix("q=").and_then(|q| q.parse::<f32>().ok()).is_some_and(|q| q <= 0.0))
        })
    };
    if accepts("br") {
        "br"
    } else if accepts("gzip") {
        "gzip"
    } else {
        "raw"
    }
}

/// The liquidity heatmap as the chart engine takes it, with nothing to parse:
/// little-endian float64s, the row step first, then each column as its time
/// (ms), its count of levels, optionally its book mid (`NaN` when unknown,
/// enabled by `include_mids`), and that many price, value pairs.
pub fn heatmap_bytes(v: &Value, include_mids: bool) -> Vec<u8> {
    let cols = v.get("cols").and_then(Value::as_array);
    let levels: usize = cols.map_or(0, |c| {
        c.iter()
            .map(|col| col.get("levels").and_then(Value::as_array).map_or(0, Vec::len))
            .sum()
    });
    let header_per_col = if include_mids { 3 } else { 2 };
    let mut out = Vec::with_capacity(8 * (1 + header_per_col * cols.map_or(0, Vec::len) + 2 * levels));
    let mut put = |x: f64| out.extend_from_slice(&x.to_le_bytes());
    put(num_val(&v["step"]));
    for col in cols.into_iter().flatten() {
        let lv = col.get("levels").and_then(Value::as_array);
        put(num_val(&col["t"]));
        put(lv.map_or(0, Vec::len) as f64);
        if include_mids {
            let mid = col
                .get("mid")
                .and_then(|m| {
                    m.as_f64()
                        .or_else(|| m.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .filter(|m| m.is_finite())
                .unwrap_or(f64::NAN);
            put(mid);
        }
        for pair in lv.into_iter().flatten() {
            put(num_val(&pair[0]));
            put(num_val(&pair[1]));
        }
    }
    out
}

#[derive(Deserialize, Default)]
pub struct FeedOrderFlowQuery {
    pub symbol: Option<String>,
    /// A market of this app's (`bybit-perp:BTCUSDT`): its own exchange's footprint where the feed has one.
    pub market: Option<String>,
    pub interval: Option<String>,
    #[serde(rename = "endTime")]
    pub end_time: Option<i64>,
    /// `1` or `true`: bypasses the short latest-page cache after a reconnect gap.
    pub fresh: Option<String>,
    /// With `fresh`: the earliest time (ms) the data must come from, e.g. a bar's close plus the feed's delay.
    /// A latest page read at or after it is served to everyone asking, not read again. A page younger than
    /// `ORDERFLOW_FRESH_MIN_AGE_MS` answers a `fresh` read whatever `since` says.
    pub since: Option<i64>,
}

pub struct FeedClient {
    http: reqwest::Client,
    cache: Mutex<HashMap<String, CachedJson>>,
    /// Footprint pages as the JSON sent: held as text, a tenth of what they take parsed.
    pages: Mutex<HashMap<String, CachedPage>>,
    /// One lock per order-flow page being read: whoever asks for it while the read is out waits for it.
    flights: Flights,
    /// Counts the reads of the data providers that feed requests start, per address and for all of them.
    upstream: UpstreamLimiter,
}

type Flights = std::sync::Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>>;

/// A request's hold on the lock of the page it reads. Dropping it (the request ended, or was cancelled
/// because its client went away) lets go of the lock and, with no one else holding it, forgets it. The map's
/// lock is taken for both the count and the removal, and every holder clones and drops under it, so the
/// count cannot change between them.
struct Flight<'a> {
    flights: &'a Flights,
    key: String,
    lock: Option<std::sync::Arc<Mutex<()>>>,
}

impl Flight<'_> {
    async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.lock.as_ref().expect("held until dropped").lock().await
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let mut flights = self.flights.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(self.lock.take());
        if flights.get(&self.key).is_some_and(|l| std::sync::Arc::strong_count(l) == 1) {
            flights.remove(&self.key);
        }
    }
}

impl FeedClient {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            cache: Mutex::new(HashMap::new()),
            pages: Mutex::new(HashMap::new()),
            flights: std::sync::Mutex::new(HashMap::new()),
            upstream: UpstreamLimiter::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn upstream(&self) -> &UpstreamLimiter {
        &self.upstream
    }

    /// Hold `val` under `key` as a read of the feed would, for a test of what is answered from it.
    #[cfg(test)]
    pub(crate) async fn hold_for_test(&self, key: &str, val: Value) {
        self.set_cached(key.to_string(), val).await;
    }

    async fn get_cached(&self, key: &str) -> Option<Value> {
        let now = now_ms();
        let g = self.cache.lock().await;
        g.get(key)
            .filter(|c| now - c.at < c.keep)
            .map(|c| c.val.clone())
    }

    async fn set_cached(&self, key: String, val: Value) {
        self.set_cached_for(key, val, CACHE_SHORT_MS).await;
    }

    /// Kept to be served for `keep` ms.
    async fn set_cached_for(&self, key: String, val: Value, keep: i64) {
        let now = now_ms();
        let mut g = self.cache.lock().await;
        trim_cache(&mut g, now);
        g.insert(key, CachedJson { at: now, keep, val });
    }

    /// A page of the market list: the reference's coin list (every exchange
    /// combined) or its instruments, as the feed sends them, `{ list, total }`.
    pub async fn market_list(&self, q: MarketListQuery) -> Result<Value, Busy> {
        let page = q.page.unwrap_or(1).max(1);
        let size = q.size.unwrap_or(50).clamp(1, 100);
        let coins = q.mode.as_deref() == Some("coins");
        let mut params: Vec<(&str, String)> = vec![("pageNum", page.to_string()), ("pageSize", size.to_string())];
        let mut put = |k: &'static str, v: Option<String>| {
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                params.push((k, v));
            }
        };
        let base = if coins {
            put("sort", Some(q.sort.unwrap_or_else(|| "volUsd".into())));
            put("order", Some(q.order.unwrap_or_else(|| "desc".into())));
            put("ex", Some("all".into()));
            put("includeSparkline", Some("true".into()));
            put("tags", Some(q.tags.unwrap_or_else(|| "assetClass:crypto".into())));
            "https://capi.coinglass.com/api/home/v2/coinMarkets"
        } else {
            put("type", q.kind);
            put("exName", q.ex);
            put("keyword", q.keyword);
            put("assetClass", q.asset);
            put("sort", q.sort);
            put("order", q.order);
            put("includeSparkline", Some("true".into()));
            "https://fapi.coinglass.com/api/select/coins/tickers"
        };
        let query = params.iter().map(|(k, v)| format!("{k}={}", url_enc(v))).collect::<Vec<_>>().join("&");
        let url = format!("{base}?{query}");
        let key = format!("mkt|{url}");
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        self.upstream.admit(1)?;
        let out = match self.feed_get_decrypted(&url).await {
            Some(Value::Array(list)) => json!({ "total": list.len(), "list": list }),
            Some(v @ Value::Object(_)) => v,
            _ => return Ok(json!({ "total": 0, "list": [], "error": "the market list did not answer" })),
        };
        self.set_cached(key, out.clone()).await;
        Ok(out)
    }

    /// The exchanges the market list offers, `{ futures: [{ exchangeName, exchangeLogo }], spot: [...] }`.
    pub async fn market_exchanges(&self) -> Result<Value, Busy> {
        let key = "mktx".to_string();
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        self.upstream.admit(1)?;
        let Some(out) = self.feed_get_decrypted("https://fapi.coinglass.com/api/exchange/support").await else { return Ok(json!({ "futures": [], "spot": [] })) };
        self.set_cached(key, out.clone()).await;
        Ok(out)
    }

    /// The feed's large trades of one instrument from `startTime` to `endTime`
    /// (seconds), as it sends them: `{ list }`, each `{ id, turnoverTime, price,
    /// volUsd, side }` (side 2 is a buy). The feed sends at most 2000 a call,
    /// oldest first; the caller pages on from the last one's time.
    pub async fn large_trades(&self, q: LargeTradesQuery) -> Result<Value, Busy> {
        let interval = q.interval.filter(|i| !i.is_empty()).unwrap_or_else(|| "m5".into());
        // Only the market the page names picks the exchange: a bare instrument name (`symbol` alone)
        // is no market, and is never read as the Binance perpetual's.
        let instrument = match q.market.as_deref().map(str::trim).filter(|m| !m.is_empty()).and_then(large_trades_instrument) {
            Some(instrument) => instrument,
            None => return Ok(json!({ "ok": false, "reason": "no history for this venue", "instrument": Value::Null, "list": [] })),
        };
        let url = format!(
            "https://capi.coinglass.com/api/largeOrder/v2?symbol={}&interval={}&startTime={}&endTime={}",
            url_enc(&instrument),
            url_enc(&interval),
            q.start_time,
            q.end_time
        );
        let key = format!("lo|{url}");
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        self.upstream.admit(1)?;
        let out = match self.feed_get_decrypted(&url).await {
            Some(Value::Array(list)) => json!({ "instrument": instrument, "list": list }),
            Some(Value::Object(mut o)) => {
                let list = o.remove("list").or_else(|| o.remove("data")).unwrap_or_else(|| json!([]));
                json!({ "instrument": instrument, "list": list })
            }
            _ => return Ok(json!({ "instrument": instrument, "list": [], "error": "the large trades did not answer" })),
        };
        self.set_cached(key, out.clone()).await;
        Ok(out)
    }

    /// One market-list row's derivatives figure, `{ value }` (null where there is none).
    pub async fn market_derived(&self, q: MarketDerivedQuery) -> Result<Value, Busy> {
        let Some((channel, interval, limit, how)) = derived_column(&q.col) else { return Ok(json!({ "value": null })) };
        let key = format!("mktd|{}|{}", q.symbol, q.col);
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        self.upstream.admit(1)?;
        let url = format!(
            "https://fapi.coinglass.com/api/v2/kline?symbol={}&interval={interval}&limit={limit}&minLimit=false",
            url_enc(&format!("{}#{channel}", q.symbol))
        );
        let rows = match self.feed_get_decrypted(&url).await {
            Some(Value::Array(rows)) => rows.into_iter().filter(Value::is_array).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let tail = &rows[rows.len().saturating_sub(limit)..];
        let out = json!({ "value": derive(tail, how) });
        self.set_cached(key, out.clone()).await;
        Ok(out)
    }

    /// Performs an encrypted CoinGlass GET request and natively decrypts `user` + `data`.
    async fn feed_get_decrypted(&self, url: &str) -> Option<Value> {
        let ts = now_ms().to_string();
        let resp = self
            .http
            .get(url)
            .header("Accept", "application/json")
            .header("encryption", "true")
            .header("cache-ts-v2", &ts)
            .header("Origin", "https://legend.coinglass.com")
            .header("Referer", "https://legend.coinglass.com/")
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/135.0.0.0 Safari/537.36",
            )
            .send()
            .await
            .ok()?;
        let v_hdr = resp
            .headers()
            .get("v")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let user_hdr = resp
            .headers()
            .get("user")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let time_hdr = resp
            .headers()
            .get("time")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let json: Value = resp.json().await.ok()?;
        let data = json.get("data")?;
        if !data.is_string() {
            return Some(data.clone());
        }
        let user = user_hdr?;
        let path = reqwest::Url::parse(url)
            .map(|u| u.path().to_string())
            .unwrap_or_default();
        let seed = match v_hdr.as_str() {
            "0" => ts,
            "1" => path,
            "2" => time_hdr,
            "55" => "170b070da9654622".to_string(),
            "66" => "d6537d845a964081".to_string(),
            "77" => "863f08689c97435b".to_string(),
            _ => ts,
        };
        let b64_seed = B64.encode(seed.as_bytes());
        let key1 = b64_seed.as_bytes().get(0..16)?;
        let key2 = decrypt_cg_layer(&user, key1)?;
        let plain = decrypt_cg_layer(data.as_str()?, key2.as_bytes().get(0..16)?)?;
        serde_json::from_str::<Value>(&plain).ok()
    }

    /// Series kline endpoint supporting all CoinGlass derivatives & spot-vs-futures studies.
    pub async fn kline(&self, q: FeedKlineQuery) -> Result<Value, Busy> {
        let sym = q.symbol.unwrap_or_else(|| "BTCUSDT".into()).to_uppercase();
        let coin = base_coin(&sym);
        let iv_raw = q.interval.unwrap_or_else(|| "1h".into());
        let kind = q.kind.unwrap_or_else(|| "funding".into());
        // A series of one exchange's contract is no other market's: with another venue named, or none,
        // nothing is read, so the study shows nothing rather than Binance's figures as that market's.
        if binance_perp_only_series(&kind) && !q.market.as_deref().is_some_and(is_binance_perp_market) {
            return Ok(json!({
                "ok": false,
                "reason": "no history for this venue",
                "source": "none",
                "kind": kind,
                "time": [],
                "primary": [],
                "secondary": [],
            }));
        }
        let key = format!("kline|{sym}|{iv_raw}|{kind}");
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        // One read, however many hosts the stand-in sources add after the main one's empty answer.
        self.upstream.admit(1)?;

        let feed_iv = feed_interval(&iv_raw);
        let feed_sym = feed_kline_symbol(&kind, &sym, &coin);

        let end_sec = now_ms() / 1000;
        let url = format!(
            "https://fapi.coinglass.com/api/v2/kline?symbol={}&interval={}&endTime={}&minLimit=false",
            url_enc(&feed_sym),
            feed_iv,
            end_sec
        );

        let mut times = Vec::new();
        let mut primary = Vec::new();
        let mut secondary = Vec::new();

        if let Some(Value::Array(rows)) = self.feed_get_decrypted(&url).await {
            (times, primary, secondary) = parse_cg_kline_rows(&kind, &rows);
        }

        // When the main source has nothing, only a series that measures the same thing
        // stands in, and the reply says which; any other study is left empty, not shown wrong.
        let mut fallback: Option<Fallback> = None;
        if times.is_empty() {
            fallback = fallback_for(&kind);
            let biv = binance_interval(&iv_raw);
            match fallback {
                Some(Fallback::BinanceFunding) => {
                    let u = format!("https://fapi.binance.com/fapi/v1/fundingRate?symbol={sym}&limit=300");
                    if let Ok(resp) = self.http.get(&u).send().await {
                        if let Ok(arr) = resp.json::<Vec<Value>>().await {
                            for item in arr {
                                let t = i64_val(&item["fundingTime"]);
                                let rate = num_val(&item["fundingRate"]) * 100.0;
                                if t > 0 {
                                    times.push(t);
                                    primary.push(rate);
                                }
                            }
                        }
                    }
                }
                Some(Fallback::BinanceAccountRatio) => {
                    let p = match feed_iv {
                        "m5" => "5m",
                        "m15" => "15m",
                        "m30" => "30m",
                        "h4" => "4h",
                        "d1" => "1d",
                        _ => "1h",
                    };
                    let u = format!("https://fapi.binance.com/futures/data/globalLongShortAccountRatio?symbol={sym}&period={p}&limit=300");
                    if let Ok(resp) = self.http.get(&u).send().await {
                        if let Ok(arr) = resp.json::<Vec<Value>>().await {
                            for item in arr {
                                let t = i64_val(&item["timestamp"]);
                                let r = num_val(&item["longShortRatio"]);
                                if t > 0 && r > 0.0 {
                                    times.push(t);
                                    primary.push(r);
                                }
                            }
                        }
                    }
                }
                Some(Fallback::FearGreedIndex) => {
                    if let Ok(resp) = self.http.get("https://api.alternative.me/fng/?limit=200").send().await {
                        if let Ok(val) = resp.json::<Value>().await {
                            if let Some(arr) = val.get("data").and_then(Value::as_array) {
                                for item in arr.iter().rev() {
                                    let t = norm_ts_ms(i64_val(&item["timestamp"]));
                                    let v = num_val(&item["value"]);
                                    if t > 0 {
                                        times.push(t);
                                        primary.push(v);
                                    }
                                }
                            }
                        }
                    }
                }
                Some(Fallback::BinanceTaker { quote }) => {
                    let u = format!("https://fapi.binance.com/fapi/v1/klines?symbol={sym}&interval={biv}&limit=300");
                    if let Ok(resp) = self.http.get(&u).send().await {
                        if let Ok(arr) = resp.json::<Vec<Value>>().await {
                            (times, primary, secondary) = binance_taker_rows(&arr, quote);
                        }
                    }
                }
                None => {}
            }
        }

        let source = if times.is_empty() {
            "none"
        } else if fallback.is_some() {
            "fallback"
        } else {
            "feed"
        };
        let mut res = json!({
            "ok": !times.is_empty(),
            "source": source,
            "kind": kind,
            "time": times,
            "primary": primary,
            "secondary": secondary,
        });
        if let (Some(f), "fallback") = (fallback, source) {
            res["fallback"] = json!(f.label());
        }
        // Only the main source's answer is kept: a stand-in, or nothing, is asked for again next time.
        if source == "feed" {
            self.set_cached(key, res.clone()).await;
        }
        Ok(res)
    }

    /// Liquidation Heatmap Model 1/2/3 via TOTP + AES-256 + dual-layer gzip decryption.
    /// Returns empty cells + `estimated: false` + `error` when the feed fails (never invents levels).
    pub async fn liq_heatmap(&self, q: FeedLiqHeatQuery) -> Result<Value, Busy> {
        let sym = q.symbol.unwrap_or_else(|| "BTCUSDT".into()).to_uppercase();
        let iv_raw = q.interval.unwrap_or_else(|| "1h".into());
        let model = q.model.filter(|m| matches!(m, 1..=3)).unwrap_or(1);
        let feed_iv = feed_interval(&iv_raw);
        let token = make_liq_heatmap_token();
        let url = format!(
            "https://fapi.coinglass.com/api/legend/model{model}/liqHeatMap?symbol={}&interval={}&data={}",
            url_enc(&format!("Binance_{sym}")),
            feed_iv,
            url_enc(&token),
        );
        self.liq_heatmap_from(&sym, &iv_raw, model, &url).await
    }

    async fn liq_heatmap_from(&self, sym: &str, iv_raw: &str, model: u8, url: &str) -> Result<Value, Busy> {
        let key = format!("liqhm|{sym}|{iv_raw}|{model}");
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        self.upstream.admit(1)?;

        if let Some(obj) = self.feed_get_decrypted(url).await {
            let y_levels: Vec<f64> = obj
                .get("y")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(num_val).collect())
                .unwrap_or_default();
            let times: Vec<i64> = obj
                .get("prices")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.as_array().and_then(|r| r.first()).map(i64_val).map(norm_ts_ms))
                        .collect()
                })
                .unwrap_or_default();
            let step = num_val(&obj["size"]);
            let liq_arr = obj
                .get("liq")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut max_val = 0.0_f64;
            let mut cells = Vec::with_capacity(liq_arr.len());
            for row in liq_arr {
                let Some(arr) = row.as_array() else { continue };
                if arr.len() < 3 {
                    continue;
                }
                let xi = i64_val(&arr[0]);
                let yi = i64_val(&arr[1]);
                let val = num_val(&arr[2]);
                if xi >= 0 && yi >= 0 && val > 0.0 {
                    if val > max_val {
                        max_val = val;
                    }
                    cells.push(json!([xi, yi, val]));
                }
            }
            if !times.is_empty() && !y_levels.is_empty() {
                let res = json!({
                    "ok": true,
                    "source": "feed",
                    "estimated": false,
                    "step": step,
                    "max": max_val,
                    "times": times,
                    "prices": y_levels,
                    "cells": cells,
                });
                self.set_cached(key, res.clone()).await;
                return Ok(res);
            }
        }

        Ok(json!({
            "ok": false,
            "source": "unavailable",
            "estimated": false,
            "error": "liquidation heatmap feed unavailable",
            "step": 0.0,
            "max": 0.0,
            "times": [],
            "prices": [],
            "cells": [],
        }))
    }

    /// CoinGlass Resting Liquidity Heatmap stream (`capi.coinglass.com/.../heatmap/stream`),
    /// returned as pre-encoded and optionally compressed binary bytes cached per encoding.
    pub async fn liquidity_heatmap_bin(
        &self,
        q: FeedObHeatQuery,
        include_mids: bool,
        accept_encoding: Option<&str>,
    ) -> Result<(Option<&'static str>, std::sync::Arc<[u8]>), Busy> {
        let sym = q.symbol.clone().unwrap_or_else(|| "BTCUSDT".into()).to_uppercase();
        let iv_raw = q.interval.clone().unwrap_or_else(|| "1h".into());
        let limit = q.limit.unwrap_or(240).clamp(2, 900);
        let unit = q.unit.clone().unwrap_or_else(|| "coin".into()).to_lowercase();
        let mode = q.mode.clone().unwrap_or_else(|| "single".into()).to_lowercase();
        let end_sec = q.end.filter(|v| *v > 0).map(|v| if v > 10_000_000_000 { v / 1000 } else { v });
        let enc_key = accepted_encoding_key(accept_encoding);
        let page_key = format!(
            "obhmbin|{sym}|{iv_raw}|{limit}|{unit}|{mode}|{}|m{}|{enc_key}",
            end_sec.unwrap_or(0),
            u8::from(include_mids)
        );
        let now = now_ms();
        {
            let g = self.pages.lock().await;
            if let Some(c) = g.get(&page_key).filter(|c| now - c.at < c.keep) {
                let enc = match enc_key {
                    "br" => Some("br"),
                    "gzip" => Some("gzip"),
                    _ => None,
                };
                return Ok((enc, c.body.clone()));
            }
        }
        let v = self.liquidity_heatmap(q).await?;
        let raw = heatmap_bytes(&v, include_mids);
        let accept_owned = accept_encoding.map(str::to_string);
        let (enc, bytes) = tokio::task::spawn_blocking(move || compress_for_accept(accept_owned.as_deref(), &raw))
            .await
            .unwrap_or_else(|_| (None, Vec::new()));
        let body: std::sync::Arc<[u8]> = bytes.into();
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            // Only cache compressed/raw under enc_key when it matches what `page_key` expects,
            // or cache raw under its actual encoding key.
            let actual_key = format!(
                "obhmbin|{sym}|{iv_raw}|{limit}|{unit}|{mode}|{}|m{}|{}",
                end_sec.unwrap_or(0),
                u8::from(include_mids),
                enc.unwrap_or("raw")
            );
            let keep = if end_sec.is_some() {
                60_000
            } else if limit > 16 {
                20_000
            } else {
                CACHE_BOOK_LIVE_MS
            };
            let now = now_ms();
            let mut g = self.pages.lock().await;
            trim_pages(&mut g, now, body.len());
            g.insert(actual_key, CachedPage { at: now, keep, body: body.clone() });
        }
        Ok((enc, body))
    }

    /// CoinGlass Resting Liquidity Heatmap stream (`capi.coinglass.com/.../heatmap/stream`).
    pub async fn liquidity_heatmap(&self, q: FeedObHeatQuery) -> Result<Value, Busy> {
        let sym = q.symbol.unwrap_or_else(|| "BTCUSDT".into()).to_uppercase();
        let iv_raw = q.interval.unwrap_or_else(|| "1h".into());
        let limit = q.limit.unwrap_or(240).clamp(2, 900);
        let unit = q.unit.unwrap_or_else(|| "coin".into()).to_lowercase();
        let mode = q.mode.unwrap_or_else(|| "single".into()).to_lowercase();
        let end_sec = q.end.filter(|v| *v > 0).map(|v| if v > 10_000_000_000 { v / 1000 } else { v });
        let key = format!("obhm|{sym}|{iv_raw}|{limit}|{unit}|{mode}|{}", end_sec.unwrap_or(0));
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        // Single-flight deduplication: concurrent requests for the same page wait for one upstream fetch.
        let flight = self.orderflow_flight(&key);
        let _turn = flight.lock().await;
        if let Some(c) = self.get_cached(&key).await {
            return Ok(c);
        }
        // The page is read in batches of at most 300 columns: a long one is as many reads of the feed.
        self.upstream.admit(limit.div_ceil(300) as u32)?;

        let feed_iv = feed_interval(&iv_raw);
        let stream_sym = if mode == "agg" { format!("ALL_{sym}#heatmap") } else { format!("Binance_{sym}#HD#heatmapV5") };

        let mut step = 0.0_f64;
        let mut max_v = 0.0_f64;
        let mut min_v = f64::INFINITY;
        let mut cols_by_t: std::collections::BTreeMap<i64, (Vec<Value>, Option<f64>, Option<f64>)> =
            std::collections::BTreeMap::new();
        let mut cursor_end_sec = end_sec.unwrap_or(now_ms() / 1000);
        let mut remaining = limit;

        while remaining > 0 {
            let batch_limit = remaining.min(300);
            let url = format!(
                "https://capi.coinglass.com/liquidity-heatmap/api/liquidity/heatmap/stream?symbol={}&interval={}&limit={}&batchSize=10&endTime={}",
                url_enc(&stream_sym),
                feed_iv,
                batch_limit,
                cursor_end_sec
            );
            let mut batch_earliest_ms = i64::MAX;
            let mut batch_count = 0usize;

            if let Ok(resp) = self
                .http
                .get(&url)
                .header("Origin", "https://legend.coinglass.com")
                .header("Referer", "https://legend.coinglass.com/")
                .send()
                .await
            {
                if let Ok(text) = resp.text().await {
                    let (earliest, count) = ingest_heatmap_ndjson(
                        &text,
                        &unit,
                        &mut step,
                        &mut max_v,
                        &mut min_v,
                        &mut cols_by_t,
                    );
                    batch_earliest_ms = batch_earliest_ms.min(earliest);
                    batch_count += count;
                }
            }

            if batch_count < 2 || batch_earliest_ms == i64::MAX {
                break;
            }
            let next_end = (batch_earliest_ms / 1000).saturating_sub(1);
            if next_end <= 0 || next_end >= cursor_end_sec {
                break;
            }
            cursor_end_sec = next_end;
            remaining = remaining.saturating_sub(batch_count);
        }

        let cols = finalize_heatmap_cols(cols_by_t, step);
        let ok = !cols.is_empty();
        let res = json!({
            "ok": ok,
            "step": step,
            "min": if min_v.is_finite() { min_v } else { 0.0 },
            "max": max_v,
            "unit": unit,
            "cols": cols,
        });
        if ok {
            let keep = if end_sec.is_some() {
                60_000
            } else if limit > 16 {
                20_000
            } else {
                CACHE_BOOK_LIVE_MS
            };
            self.set_cached_for(key, res.clone(), keep).await;
        }
        Ok(res)
    }

    /// CoinGlass Footprint OrderFlow levels (`fapi.coinglass.com/api/orderFlow`),
    /// returning up to 1000 bars per page with optional `endTime` (seconds or ms)
    /// and all 8 columns `[lo, hi, buyQty, sellQty, buyUsd, sellUsd, buyTrades, sellTrades]`.
    pub async fn orderflow(&self, q: FeedOrderFlowQuery) -> Result<std::sync::Arc<[u8]>, Busy> {
        self.orderflow_gated("https://fapi.coinglass.com/api/orderFlow", q).await
    }

    /// `orderflow_gated` for the tests: nothing outside a request is counted, so nothing is turned away.
    #[cfg(test)]
    async fn orderflow_from(&self, base_url: &str, q: FeedOrderFlowQuery) -> std::sync::Arc<[u8]> {
        self.orderflow_gated(base_url, q).await.expect("a read outside a request is not counted")
    }

    async fn orderflow_gated(&self, base_url: &str, q: FeedOrderFlowQuery) -> Result<std::sync::Arc<[u8]>, Busy> {
        let sym = q.symbol.unwrap_or_else(|| "BTCUSDT".into()).to_uppercase();
        let iv_raw = q.interval.unwrap_or_else(|| "1h".into());
        let is_weekly = matches!(iv_raw.as_str(), "1w" | "1W" | "w1");
        let feed_iv = if is_weekly { "d1" } else { feed_interval(&iv_raw) };
        let out_interval_ms = if is_weekly { 7 * 86_400_000 } else { interval_ms(&iv_raw) };
        let end_sec = q
            .end_time
            .filter(|&v| v > 0)
            .map(|v| if v > 10_000_000_000 { v / 1000 } else { v });
        let fresh = q
            .fresh
            .as_deref()
            .is_some_and(|f| f == "1" || f.eq_ignore_ascii_case("true"));
        // The chart's own exchange where the page names its market; venues without
        // order-flow history answer ok:false instead of borrowing Binance perp.
        // No market named is no venue named: it is answered the same, never read as Binance's.
        let instrument = q
            .market
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| if m.contains(':') { m.to_string() } else { format!("{m}:{sym}") })
            .and_then(|normalized| orderflow_instrument(&normalized));
        let Some(instrument) = instrument else {
            let res = json!({
                "ok": false,
                "reason": "no history for this venue",
                "instrument": Value::Null,
                "intervalMs": out_interval_ms,
                "oldest": Value::Null,
                "bars": [],
            });
            return Ok(serde_json::to_vec(&res).unwrap_or_default().into());
        };
        let key = format!("of|{instrument}|{iv_raw}|{}", end_sec.unwrap_or(0));
        let fail_key = format!("fail|{key}");
        let ttl = if end_sec.is_some() { 600_000 } else { 15_000 };
        let since = q.since;
        let came = now_ms();
        if let Some(body) = self.orderflow_held(&key, &fail_key, fresh, since, None).await {
            return Ok(body);
        }
        // One read of a page at a time: whoever asks while it is out waits for it and is answered with
        // what it ended with (a failure too), so a page every browser asks for at a bar's close is read once.
        // The guard forgets the page's lock when it drops, whether this request finishes or is cancelled
        // (the client went away) while it waits or reads. `_turn` borrows it, so it drops first.
        let flight = self.orderflow_flight(&key);
        let _turn = flight.lock().await;
        match self.orderflow_held(&key, &fail_key, fresh, since, Some(came)).await {
            Some(body) => Ok(body),
            None => {
                // Only the request that reads the page is counted: those that waited on its lock were answered above.
                self.upstream.admit(1)?;
                Ok(self
                    .orderflow_read(base_url, &instrument, feed_iv, end_sec, is_weekly, out_interval_ms, &key, &fail_key, ttl)
                    .await)
            }
        }
    }

    /// The page held for `key` where it answers this request, or the failure just seen for it. A `fresh`
    /// request is answered by a page younger than `ORDERFLOW_FRESH_MIN_AGE_MS`, or by one read at or after
    /// `since`. `came` is when a request that waited for a read came: a page read after
    /// that answers it whatever `since` says (the read it waited for is the newest there is).
    async fn orderflow_held(&self, key: &str, fail_key: &str, fresh: bool, since: Option<i64>, came: Option<i64>) -> Option<std::sync::Arc<[u8]>> {
        let now = now_ms();
        let g = self.pages.lock().await;
        if let Some(c) = g.get(key).filter(|c| now - c.at < c.keep) {
            // A page younger than the minimum age answers every `fresh` read, whatever `since` says: a client
            // whose clock runs ahead (or a `since` far in the future) cannot make the feed be read on each ask.
            let serves = !fresh
                || now - c.at < ORDERFLOW_FRESH_MIN_AGE_MS
                || since.is_some_and(|s| c.at >= s)
                || came.is_some_and(|t| c.at >= t);
            if serves {
                return Some(c.body.clone());
            }
        }
        // A read that just failed is not tried again at once, `fresh` or not.
        g.get(fail_key).filter(|c| now - c.at < c.keep).map(|c| c.body.clone())
    }

    fn orderflow_flight(&self, key: &str) -> Flight<'_> {
        let mut flights = self.flights.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let lock = flights.entry(key.to_string()).or_default().clone();
        Flight { flights: &self.flights, key: key.to_string(), lock: Some(lock) }
    }

    /// Reads one page from the data feed and holds the answer (a failure briefly) under its key.
    #[allow(clippy::too_many_arguments)]
    async fn orderflow_read(
        &self,
        base_url: &str,
        instrument: &str,
        feed_iv: &str,
        end_sec: Option<i64>,
        is_weekly: bool,
        out_interval_ms: i64,
        key: &str,
        fail_key: &str,
        ttl: i64,
    ) -> std::sync::Arc<[u8]> {
        let mut url = format!(
            "{base_url}?symbol={}&interval={}&minLimit=false",
            url_enc(&format!("{instrument}#order_flow")),
            feed_iv
        );
        if let Some(et) = end_sec {
            url.push_str(&format!("&endTime={et}"));
        }
        // Three different answers: bars; the feed's real end (it answered, with nothing: `ok:true`, no
        // bars, `end:true`); or a failure (it did not answer, or sent what is not a page: `ok:false`,
        // `reason:"upstream"`). A client that took a failure for the end would stop reading for good.
        let mut bars = Vec::new();
        let mut upstream_error: Option<&str> = None;
        // When this page was read (ms): taken before the feed is asked, so the page is never taken for newer than
        // what it holds (a read that takes seconds holds trades up to its start, not its end). It says how fresh
        // the data is, however many are answered with it later.
        let at = now_ms();
        match self.feed_get_decrypted(&url).await {
            Some(Value::Array(arr)) if arr.is_empty() => {}
            Some(Value::Array(arr)) => {
                bars = parse_orderflow_rows(&arr);
                if is_weekly {
                    bars = fold_orderflow_weekly(bars);
                }
                if bars.is_empty() {
                    upstream_error = Some("the data feed sent a page that could not be read");
                }
            }
            _ => upstream_error = Some("the data feed did not answer"),
        }
        let oldest = bars.first().and_then(|b| b["t"].as_i64());
        let res = match upstream_error {
            Some(error) => json!({
                "ok": false,
                "reason": "upstream",
                "error": error,
                "instrument": instrument,
                "intervalMs": out_interval_ms,
                "oldest": Value::Null,
                "at": at,
                "bars": [],
            }),
            None => json!({
                "ok": true,
                "end": bars.is_empty(),
                "instrument": instrument,
                "intervalMs": out_interval_ms,
                "oldest": oldest,
                "at": at,
                "bars": bars,
            }),
        };
        let body: std::sync::Arc<[u8]> = serde_json::to_vec(&res).unwrap_or_default().into();
        drop(res);
        let mut g = self.pages.lock().await;
        let landed = now_ms();
        trim_pages(&mut g, landed, body.len());
        if upstream_error.is_some() {
            // A failure is remembered from when it was seen, however long the feed took to fail.
            g.insert(fail_key.to_string(), CachedPage { at: landed, keep: CACHE_FAIL_MS, body: body.clone() });
        } else {
            g.remove(fail_key);
            g.insert(key.to_string(), CachedPage { at, keep: ttl, body: body.clone() });
        }
        body
    }
}

/// Best bid and best ask on a raw heatmap row before merging sides:
/// lowest ask (> 0) with qty > 0, then highest bid (> 0) with qty > 0 strictly below that ask.
fn raw_best_bid_ask(bids: Option<&[Value]>, asks: Option<&[Value]>) -> (Option<f64>, Option<f64>) {
    let mut best_ask = f64::INFINITY;
    if let Some(lvls) = asks {
        for lv in lvls {
            let Some(l) = lv.as_array() else { continue };
            if l.len() >= 2 {
                let p = num_val(&l[0]);
                let q = num_val(&l[1]);
                if q > 0.0 && p > 0.0 && p < best_ask {
                    best_ask = p;
                }
            }
        }
    }
    let mut best_bid = f64::NEG_INFINITY;
    if let Some(lvls) = bids {
        for lv in lvls {
            let Some(l) = lv.as_array() else { continue };
            if l.len() >= 2 {
                let p = num_val(&l[0]);
                let q = num_val(&l[1]);
                if q > 0.0 && p > 0.0 && p > best_bid && p < best_ask {
                    best_bid = p;
                }
            }
        }
    }
    let bb = (best_bid > 0.0 && best_bid.is_finite()).then_some(best_bid);
    let ba = best_ask.is_finite().then_some(best_ask);
    (bb, ba)
}

/// Book mid from raw best bid/ask with single-sided step fallback:
/// missing bid → `ask - step`; missing ask → `bid + step`; neither → `None`.
fn book_mid_from_best(bb: Option<f64>, ba: Option<f64>, step: f64) -> Option<f64> {
    match (bb, ba) {
        (Some(b), Some(a)) => Some((b + a) * 0.5),
        (None, Some(a)) if step > 0.0 => {
            let b = a - step;
            Some((b + a) * 0.5)
        }
        (Some(b), None) if step > 0.0 => {
            let a = b + step;
            Some((b + a) * 0.5)
        }
        _ => None,
    }
}

fn ingest_heatmap_ndjson(
    text: &str,
    unit: &str,
    step: &mut f64,
    max_v: &mut f64,
    min_v: &mut f64,
    cols_by_t: &mut std::collections::BTreeMap<i64, (Vec<Value>, Option<f64>, Option<f64>)>,
) -> (i64, usize) {
    let mut batch_earliest_ms = i64::MAX;
    let mut batch_count = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("meta") => {
                *step = num_val(&obj["size"]).max(*step);
                if unit == "usd" {
                    *max_v = max_v.max(num_val(&obj["max"]));
                }
            }
            Some("batch") => {
                if let Some(arr) = obj.get("data").and_then(Value::as_array) {
                    for row in arr {
                        let Some(pair) = row.as_array() else { continue };
                        if pair.len() < 3 {
                            continue;
                        }
                        let t = norm_ts_ms(i64_val(&pair[0]));
                        let (bb, ba) = raw_best_bid_ask(
                            pair[1].as_array().map(Vec::as_slice),
                            pair[2].as_array().map(Vec::as_slice),
                        );
                        let mut levels = Vec::new();
                        for side in [&pair[1], &pair[2]] {
                            if let Some(lvls) = side.as_array() {
                                for lv in lvls {
                                    let Some(l) = lv.as_array() else { continue };
                                    if l.len() >= 2 {
                                        let p = num_val(&l[0]);
                                        let sz = num_val(&l[1]);
                                        let val = if unit == "usd" { p * sz } else { sz };
                                        if p > 0.0 && val > 0.0 {
                                            *max_v = max_v.max(val);
                                            *min_v = min_v.min(val);
                                            levels.push(json!([p, val]));
                                        }
                                    }
                                }
                            }
                        }
                        if t > 0 && !levels.is_empty() {
                            batch_earliest_ms = batch_earliest_ms.min(t);
                            batch_count += 1;
                            cols_by_t.insert(t, (levels, bb, ba));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (batch_earliest_ms, batch_count)
}

fn finalize_heatmap_cols(
    cols_by_t: std::collections::BTreeMap<i64, (Vec<Value>, Option<f64>, Option<f64>)>,
    step: f64,
) -> Vec<Value> {
    cols_by_t
        .into_iter()
        .map(|(t, (levels, bb, ba))| {
            if let Some(mid) = book_mid_from_best(bb, ba, step) {
                json!({ "t": t, "levels": levels, "mid": mid })
            } else {
                json!({ "t": t, "levels": levels })
            }
        })
        .collect()
}

fn parse_orderflow_rows(arr: &[Value]) -> Vec<Value> {
    let mut bars = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(row) = item.as_array() else { continue };
        if row.len() < 2 {
            continue;
        }
        let t = norm_ts_ms(i64_val(&row[0]));
        let Some(lvls) = row[1].as_array() else { continue };
        let mut out_lvls = Vec::with_capacity(lvls.len());
        for lv in lvls {
            let Some(l) = lv.as_array() else { continue };
            if l.len() < 4 {
                continue;
            }
            let lo = num_val(&l[0]);
            let hi = num_val(&l[1]);
            let buy = num_val(&l[2]);
            let sell = num_val(&l[3]);
            let mid = (lo + hi) * 0.5;
            let buy_usd = l.get(4).map(num_val).filter(|&v| v > 0.0).unwrap_or(buy * mid);
            let sell_usd = l.get(5).map(num_val).filter(|&v| v > 0.0).unwrap_or(sell * mid);
            let buy_cnt = l.get(8).map(num_val).unwrap_or(0.0);
            let sell_cnt = l.get(9).map(num_val).unwrap_or(0.0);
            out_lvls.push(json!([lo, hi, buy, sell, buy_usd, sell_usd, buy_cnt, sell_cnt]));
        }
        if t > 0 && !out_lvls.is_empty() {
            bars.push(json!({ "t": t, "levels": out_lvls }));
        }
    }
    bars
}

fn fold_orderflow_weekly(daily: Vec<Value>) -> Vec<Value> {
    use std::collections::BTreeMap;
    // Monday 00:00 UTC week start (1970-01-01 was Thursday -> offset +3 days)
    const WEEK: i64 = 7 * 86_400_000;
    const OFFSET: i64 = 3 * 86_400_000;
    let mut weeks: BTreeMap<i64, BTreeMap<i64, [f64; 8]>> = BTreeMap::new();
    for bar in daily {
        let Some(t) = bar["t"].as_i64() else { continue };
        let w_start = (t + OFFSET).div_euclid(WEEK) * WEEK - OFFSET;
        let Some(lvls) = bar["levels"].as_array() else { continue };
        let map = weeks.entry(w_start).or_default();
        for lv in lvls {
            let Some(a) = lv.as_array() else { continue };
            if a.len() < 8 { continue; }
            let lo = num_val(&a[0]);
            let key = (lo * 1e6).round() as i64;
            let entry = map.entry(key).or_insert([lo, num_val(&a[1]), 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
            for k in 2..8 {
                entry[k] += num_val(&a[k]);
            }
        }
    }
    weeks
        .into_iter()
        .map(|(t, lvls)| {
            let rows: Vec<Value> = lvls.into_values().map(|v| json!(v)).collect();
            json!({ "t": t, "levels": rows })
        })
        .collect()
}

fn url_enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The studies whose series is Binance's perpetual's own taker buys and sells (`Binance_{sym}#buy_sell_*`,
/// and its klines as the stand-in): read for that market only, never for another exchange's or a spot market's.
fn binance_perp_only_series(kind: &str) -> bool {
    matches!(kind, "taker_val" | "taker_qty" | "cvd" | "taker_count")
}

/// Whether `market` is a Binance perpetual of this app's (`binance-perp:BTCUSDT`).
fn is_binance_perp_market(market: &str) -> bool {
    market.trim().split_once(':').is_some_and(|(venue, sym)| venue == "binance-perp" && !sym.trim().is_empty())
}

fn feed_kline_symbol(kind: &str, sym: &str, coin: &str) -> String {
    const FUT_EX: &str = "Binance,Bybit,OKX,Deribit,Bitfinex,dYdX,Bitmex,HTX,Kraken,Crypto.com,Hyperliquid";
    const SPOT_EX: &str = "Binance,OKX,Bybit,Coinbase,Bitfinex,Kraken,Bitstamp,Crypto.com";
    match kind {
        "funding" => format!("Binance_{sym}#fr_kline"),
        "liq" => format!("Binance_{sym}#liq_kline"),
        "oi" => format!("Binance_{sym}#usd#oi_kline"),
        "taker_val" => format!("Binance_{sym}#buy_sell_vol_kline"),
        "cvd" | "taker_qty" => format!("Binance_{sym}#buy_sell_qty_kline"),
        "taker_count" => format!("Binance_{sym}#buy_sell_number_kline"),
        "ls_ratio" => format!("Binance_{sym}#aggregated_ls_kline"),
        "fear_greed" => format!("Binance_{sym}#fear_greed_kline"),
        "cb_premium" => format!("Binance_{sym}#coinbase_premium_index"),
        "agg_fut_cvd" => format!("{FUT_EX}#{coin}#aggregated_buy_sell_coin"),
        "agg_spot_cvd" => format!("{SPOT_EX}#{coin}#aggregated_spot_buy_sell_coin"),
        "agg_fut_taker" | "agg_fut_vol" => format!("{FUT_EX}#{coin}#aggregated_buy_sell_usd"),
        "agg_spot_taker" | "agg_spot_vol" => format!("{SPOT_EX}#{coin}#aggregated_spot_buy_sell_usd"),
        "fut_spot_ratio" => format!("{FUT_EX}#{coin}#vol_compare"),
        "ob_depth" | "ob_depth_delta" | "ob_depth_ratio" => format!("Binance_{sym}#1#hundredth_depth"),
        "agg_spot_depth" | "agg_spot_depth_delta" | "agg_spot_depth_ratio" => {
            format!("{SPOT_EX}#{coin}#1#aggregated_spot_hundredth_depth")
        }
        "agg_fut_depth" | "agg_fut_depth_delta" | "agg_fut_depth_ratio" => {
            format!("{FUT_EX}#{coin}#1#aggregated_contract_hundredth_depth")
        }
        "whale_1" => format!("Binance_{sym}#whale_index_1"),
        "whale_2" => format!("Binance_{sym}#whale_index_2"),
        "whale_3" => format!("Binance_{sym}#whale_index_3"),
        "whale_4" => format!("Binance_{sym}#whale_index_4"),
        "oi_delta" => format!("Binance_{sym}#usd#oi_kline"),
        "oi_um" => format!("{FUT_EX}#{coin}#oi_um_kline"),
        "oi_cm" => format!("{FUT_EX}#{coin}#oi_cm_kline"),
        "oi_agg" => format!("{coin}#usd#aggregated_oi_kline"),
        "cme_btc_oi" => "CME#BTC#oi_um_kline".to_string(),
        "cme_eth_oi" => "CME#ETH#oi_um_kline".to_string(),
        "oi_mc_ratio" => format!("Binance_{sym}#oi_mc_ratio"),
        "pfr" => format!("Binance_{sym}#pfr_kline"),
        "avg_fr" => format!("Binance_{sym}#avg_fr_kline"),
        "ls_acc" => format!("Binance_{sym}#global_account_ohlc"),
        "ls_top_pos" => format!("Binance_{sym}#top_position_ohlc"),
        "ls_top_acc" => format!("Binance_{sym}#top_account_ohlc"),
        "net_long" => format!("Binance_{sym}#net_positions_long"),
        "net_short" => format!("Binance_{sym}#net_positions_short"),
        "liq_coin" => format!("Binance_{sym}#aggregated_liq_kline"),
        "liq_um" => format!("Binance_{sym}#aggregated_um_liq_kline"),
        "liq_cm" => format!("Binance_{sym}#aggregated_cm_liq_kline"),
        "index_price" => format!("Binance_{sym}#index_price"),
        "basis" => format!("Binance_{sym}#spread_index"),
        "market_cap" => format!("Binance_{sym}#cs_market_cap"),
        "premium_idx" => format!("Binance_{sym}#premium_index"),
        "margin_rate" => format!("{coin}#margin_rate"),
        "grayscale_oi" => format!("Binance_{sym}#grayscale_oi_kline"),
        _ => format!("Binance_{sym}#{kind}"),
    }
}

/// A series that measures the same thing as a feed study, for when the main source has nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fallback {
    /// Binance's funding rate for the pair.
    BinanceFunding,
    /// Binance's long/short account ratio for the pair.
    BinanceAccountRatio,
    /// The Fear & Greed index from alternative.me.
    FearGreedIndex,
    /// Binance's taker buys less sells, from its klines: in quote value, or in coins.
    BinanceTaker { quote: bool },
}

impl Fallback {
    /// What the legend says the series came from.
    fn label(self) -> &'static str {
        match self {
            Self::BinanceFunding => "Binance funding rate",
            Self::BinanceAccountRatio => "Binance account ratio",
            Self::FearGreedIndex => "alternative.me index",
            Self::BinanceTaker { .. } => "Binance taker volume",
        }
    }
}

/// The stand-in for a feed study, if one measures the same thing. The aggregates, depth,
/// whales, liquidations, premium and the rest have none: better empty than wrong.
fn fallback_for(kind: &str) -> Option<Fallback> {
    match kind {
        "funding" => Some(Fallback::BinanceFunding),
        "ls_ratio" => Some(Fallback::BinanceAccountRatio),
        "fear_greed" => Some(Fallback::FearGreedIndex),
        "taker_val" => Some(Fallback::BinanceTaker { quote: true }),
        "taker_qty" => Some(Fallback::BinanceTaker { quote: false }),
        _ => None,
    }
}

/// Binance klines as a taker series in the main source's shape: buys less sells, then all of it.
fn binance_taker_rows(rows: &[Value], quote: bool) -> (Vec<i64>, Vec<f64>, Vec<f64>) {
    let (mut times, mut net, mut total) = (Vec::new(), Vec::new(), Vec::new());
    for row in rows {
        let Some(cols) = row.as_array() else { continue };
        if cols.len() < 11 {
            continue;
        }
        let t = i64_val(&cols[0]);
        if t <= 0 {
            continue;
        }
        // Columns 5 and 9 are the volume and the taker buys in coins, 7 and 10 the same in quote.
        let (all, bought) = if quote { (num_val(&cols[7]), num_val(&cols[10])) } else { (num_val(&cols[5]), num_val(&cols[9])) };
        times.push(t);
        net.push(2.0 * bought - all);
        total.push(all);
    }
    (times, net, total)
}

fn parse_cg_kline_rows(kind: &str, rows: &[Value]) -> (Vec<i64>, Vec<f64>, Vec<f64>) {
    let mut times = Vec::new();
    let mut primary = Vec::new();
    let mut secondary = Vec::new();
    let mut running_cvd = 0.0_f64;
    for r in rows {
        let Some(arr) = r.as_array() else { continue };
        if arr.len() < 2 {
            continue;
        }
        let t = norm_ts_ms(i64_val(&arr[0]));
        if t <= 0 {
            continue;
        }
        match kind {
            "funding" | "pfr" | "avg_fr" | "ls_ratio" | "ls_acc" | "ls_top_pos" | "ls_top_acc" => {
                let v = if arr.len() >= 5 { num_val(&arr[4]) } else { num_val(&arr[1]) };
                times.push(t);
                primary.push(if matches!(kind, "funding" | "pfr" | "avg_fr") { v * 100.0 } else { v });
            }
            "oi_delta" => {
                let o = num_val(&arr[1]);
                let c = if arr.len() >= 5 { num_val(&arr[4]) } else { o };
                times.push(t);
                primary.push(c - o);
            }
            "fear_greed" | "cb_premium" => {
                times.push(t);
                primary.push(num_val(&arr[1]));
            }
            "liq" | "liq_coin" | "liq_um" | "liq_cm" | "ob_depth" | "agg_spot_depth" | "agg_fut_depth" => {
                let a = num_val(&arr[1]);
                let b = num_val(arr.get(2).unwrap_or(&Value::Null));
                times.push(t);
                primary.push(a);
                secondary.push(b);
            }
            "taker_val"
            | "taker_qty"
            | "taker_count"
            | "agg_fut_taker"
            | "agg_spot_taker"
            | "ob_depth_delta"
            | "agg_spot_depth_delta"
            | "agg_fut_depth_delta" => {
                let a = num_val(&arr[1]);
                let b = num_val(arr.get(2).unwrap_or(&Value::Null));
                times.push(t);
                primary.push(a - b);
                secondary.push(a + b);
            }
            "agg_fut_vol" | "agg_spot_vol" => {
                let a = num_val(&arr[1]);
                let b = num_val(arr.get(2).unwrap_or(&Value::Null));
                times.push(t);
                primary.push(a + b);
                secondary.push(a - b);
            }
            "fut_spot_ratio" | "ob_depth_ratio" | "agg_spot_depth_ratio" | "agg_fut_depth_ratio" => {
                let a = num_val(&arr[1]);
                let b = num_val(arr.get(2).unwrap_or(&Value::Null));
                times.push(t);
                primary.push(if b > 0.0 { a / b } else { 0.0 });
                secondary.push(a - b);
            }
            "cvd" | "agg_fut_cvd" | "agg_spot_cvd" | "net_long" | "net_short" => {
                let a = num_val(&arr[1]);
                let b = num_val(arr.get(2).unwrap_or(&Value::Null));
                times.push(t);
                running_cvd += a - b;
                primary.push(running_cvd);
                secondary.push(a - b);
            }
            _ => {
                let v = if arr.len() >= 5 { num_val(&arr[4]) } else { num_val(&arr[1]) };
                times.push(t);
                primary.push(v);
            }
        }
    }
    (times, primary, secondary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_128_roundtrip_matches_fips_vector() {
        // FIPS-197 Appendix B: key 2b7e151628aed2a6abf7158809cf4f3c, pt 3243f6a8885a308d313198a2e0370734
        let key = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let pt = [
            0x32, 0x43, 0xf6, 0xa8, 0x88, 0x5a, 0x30, 0x8d, 0x31, 0x31, 0x98, 0xa2, 0xe0, 0x37,
            0x07, 0x34,
        ];
        let expected = [
            0x39, 0x25, 0x84, 0x1d, 0x02, 0xdc, 0x09, 0xfb, 0xdc, 0x11, 0x85, 0x97, 0x19, 0x6a,
            0x0b, 0x32,
        ];
        let (nr, w) = expand_key(&key);
        let ct = aes_encrypt_block(&pt, nr, &w);
        assert_eq!(ct, expected);
        assert_eq!(aes_decrypt_block(&ct, nr, &w), pt);
    }

    #[test]
    fn aes_256_ecb_pkcs7_roundtrip() {
        let pt = b"1795839000,123456";
        let ct = aes_ecb_pkcs7_encrypt(LIQ_AES_KEY, pt);
        let dec = aes_ecb_pkcs7_decrypt(LIQ_AES_KEY, &ct).unwrap();
        assert_eq!(dec, pt);
    }

    #[test]
    fn totp_format_is_six_digits() {
        let code = totp_6digits(TOTP_SECRET_B32, 1795839000);
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
    }

    #[test]
    fn only_a_series_that_measures_the_same_thing_stands_in() {
        assert_eq!(fallback_for("funding"), Some(Fallback::BinanceFunding));
        assert_eq!(fallback_for("ls_ratio"), Some(Fallback::BinanceAccountRatio));
        assert_eq!(fallback_for("fear_greed"), Some(Fallback::FearGreedIndex));
        assert_eq!(fallback_for("taker_val"), Some(Fallback::BinanceTaker { quote: true }));
        assert_eq!(fallback_for("taker_qty"), Some(Fallback::BinanceTaker { quote: false }));
        for kind in ["whale_1", "whale_4", "ob_depth", "ob_depth_ratio", "liq", "cb_premium", "fut_spot_ratio", "agg_fut_cvd", "agg_spot_cvd", "agg_fut_vol", "agg_spot_depth", "taker_count"] {
            assert_eq!(fallback_for(kind), None, "{kind} has no stand-in");
        }
        assert_eq!(Fallback::BinanceTaker { quote: false }.label(), "Binance taker volume");
    }

    #[test]
    fn binance_klines_read_as_buys_less_sells_and_the_whole() {
        let rows = vec![
            json!([1_000, "1", "2", "0.5", "1.5", "10", 1_999, "15", 42, "6", "9", "0"]),
            json!([2_000, "1"]),
            json!([0, "1", "2", "0.5", "1.5", "10", 1_999, "15", 42, "6", "9", "0"]),
        ];
        let (t, net, all) = binance_taker_rows(&rows, false);
        assert_eq!(t, vec![1_000], "a short row and a row without a time are left out");
        assert_eq!(net, vec![2.0], "coins: 6 bought of 10 is 6 less 4");
        assert_eq!(all, vec![10.0]);
        let (_, net, all) = binance_taker_rows(&rows, true);
        assert_eq!(net, vec![3.0], "quote: 9 bought of 15 is 9 less 6");
        assert_eq!(all, vec![15.0]);
    }

    #[test]
    fn footprint_pages_are_held_to_a_number_of_bytes_the_oldest_let_go() {
        let mut pages: HashMap<String, CachedPage> = HashMap::new();
        let now = 1_000_000;
        let page = |at: i64, mb: usize| CachedPage { at, keep: 600_000, body: vec![0u8; mb * 1024 * 1024].into() };
        pages.insert("gone".into(), CachedPage { at: now - 20_000, keep: 15_000, body: vec![0u8; 10].into() });
        for i in 0..30 {
            pages.insert(format!("p{i}"), page(now - 1_000 + i, 2));
        }
        trim_pages(&mut pages, now, 2 * 1024 * 1024);
        let total: usize = pages.values().map(|c| c.body.len()).sum();
        assert!(!pages.contains_key("gone"), "past its own time");
        assert!(total + 2 * 1024 * 1024 <= PAGES_MOST_BYTES, "room for the one coming in");
        assert!(pages.contains_key("p29") && !pages.contains_key("p0"), "the newest kept, the oldest let go");
    }

    #[test]
    fn the_cache_lets_go_of_answers_past_their_time_and_the_oldest_past_its_size() {
        let mut cache: HashMap<String, CachedJson> = HashMap::new();
        let now = 10_000_000;
        cache.insert("stale".into(), CachedJson { at: now - CACHE_SHORT_MS, keep: CACHE_SHORT_MS, val: json!(1) });
        cache.insert("page".into(), CachedJson { at: now - CACHE_SHORT_MS, keep: 600_000, val: json!(2) });
        cache.insert("fresh".into(), CachedJson { at: now - 1, keep: CACHE_SHORT_MS, val: json!(3) });
        trim_cache(&mut cache, now);
        let mut kept: Vec<&String> = cache.keys().collect();
        kept.sort();
        assert_eq!(kept, vec!["fresh", "page"], "each let go past its own time: a paged footprint's is longer");
        cache.remove("page");
        for i in 0..CACHE_MOST + 10 {
            trim_cache(&mut cache, now);
            cache.insert(format!("k{i}"), CachedJson { at: now - 5_000 + i as i64, keep: CACHE_SHORT_MS, val: json!(i) });
        }
        assert_eq!(cache.len(), CACHE_MOST, "never more than the most it holds");
        assert!(cache.contains_key(&format!("k{}", CACHE_MOST + 9)) && !cache.contains_key("k0"), "the newest kept, the oldest let go");
    }

    #[test]
    fn a_market_s_large_trades_come_from_its_own_exchange_where_the_feed_has_them() {
        assert_eq!(large_trades_instrument("binance-perp:BTCUSDT"), Some("Binance_BTCUSDT".into()));
        assert_eq!(large_trades_instrument("bybit-perp:ETHUSDT"), Some("Bybit_ETHUSDT".into()));
        assert_eq!(large_trades_instrument("okx-perp:BTC-USDT-SWAP"), Some("OKX_BTC-USDT-SWAP".into()));
        assert_eq!(large_trades_instrument("okx-perp:SOLUSDT"), Some("OKX_SOL-USDT-SWAP".into()));
        assert_eq!(large_trades_instrument("gate-perp:BTC_USDT"), Some("Gate_BTC_USDT".into()));
        for elsewhere in ["hyperliquid-perp:BTC", "bitget-perp:BTCUSDT", "binance-spot:ETHUSDC", "bybit-spot:BTCUSDT", "okx-spot:ETHUSDT"] {
            assert_eq!(large_trades_instrument(elsewhere), None, "{elsewhere} must not borrow the Binance perpetual's trades");
        }
    }

    #[tokio::test]
    async fn large_trades_of_a_venue_the_feed_lacks_answer_without_asking_upstream() {
        let client = FeedClient::new(reqwest::Client::new());
        for market in ["hyperliquid-perp:BTC", "bitget-perp:BTCUSDT", "binance-spot:BTCUSDT"] {
            let res = client
                .large_trades(LargeTradesQuery { symbol: None, market: Some(market.into()), interval: None, start_time: 1, end_time: 2 })
                .await
                .unwrap();
            assert_eq!(res["ok"], json!(false), "{market}: {res}");
            assert_eq!(res["reason"], json!("no history for this venue"), "{market}: {res}");
            assert_eq!(res["list"], json!([]), "{market}: {res}");
            assert_eq!(res["instrument"], Value::Null, "{market}: {res}");
        }
    }

    #[test]
    fn a_name_without_a_venue_gets_no_large_trades_instrument() {
        for bare in ["BTCUSDT", "Binance_BTCUSDT", ""] {
            assert_eq!(large_trades_instrument(bare), None, "{bare:?} must not default to the Binance perpetual");
        }
    }

    #[tokio::test]
    async fn large_trades_and_order_flow_with_no_market_named_answer_no_history_not_binance() {
        let client = FeedClient::new(reqwest::Client::new());
        for (symbol, market) in [(Some("Binance_BTCUSDT"), None), (None, None), (Some("BTCUSDT"), Some("")), (Some("Binance_BTCUSDT"), Some("  "))] {
            let res = client
                .large_trades(LargeTradesQuery { symbol: symbol.map(Into::into), market: market.map(Into::into), interval: None, start_time: 1, end_time: 2 })
                .await
                .unwrap();
            assert_eq!(res["ok"], json!(false), "{symbol:?} {market:?}: {res}");
            assert_eq!(res["reason"], json!("no history for this venue"), "{symbol:?} {market:?}: {res}");
            assert_eq!(res["list"], json!([]), "{symbol:?} {market:?}: {res}");
            assert_eq!(res["instrument"], Value::Null, "{symbol:?} {market:?}: {res}");
        }
        // The order-flow page with no market: answered without asking upstream (the base url answers nothing).
        for market in [None, Some(""), Some("  ")] {
            let body = client
                .orderflow_from(
                    "http://127.0.0.1:9/never-asked",
                    FeedOrderFlowQuery { symbol: Some("BTCUSDT".into()), market: market.map(Into::into), interval: Some("5m".into()), ..Default::default() },
                )
                .await;
            let val: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(val["ok"], json!(false), "{market:?}: {val}");
            assert_eq!(val["reason"], json!("no history for this venue"), "{market:?}: {val}");
            assert_eq!(val["instrument"], Value::Null, "{market:?}: {val}");
            assert_eq!(val["bars"], json!([]), "{market:?}: {val}");
        }
    }

    #[test]
    fn a_market_row_s_derivatives_figures_read_as_the_reference_reads_them() {
        let bars = |rows: &[[f64; 5]]| rows.iter().map(|r| json!(r)).collect::<Vec<Value>>();
        let oi = bars(&[[0.0, 100.0, 0.0, 0.0, 104.0], [1.0, 104.0, 0.0, 0.0, 110.0]]);
        assert_eq!(derive(&oi, Derive::Change), Some(10.0), "first open to last close");
        assert_eq!(derive(&oi, Derive::Last), Some(110.0));
        let liq = bars(&[[0.0, 5.0, 3.0, 0.0, 0.0], [1.0, 1.0, 2.0, 0.0, 0.0]]);
        assert_eq!((derive(&liq, Derive::Sum(1)), derive(&liq, Derive::Sum(2)), derive(&liq, Derive::SumBoth)), (Some(6.0), Some(5.0), Some(11.0)));
        assert_eq!((derive(&liq, Derive::Ratio), derive(&liq, Derive::Net)), (Some(1.2), Some(1.0)));
        assert_eq!(derive(&[], Derive::Sum(1)), None, "no bars, no figure");
        assert_eq!(derived_column("d_oi1"), Some(("usd#oi_kline", "m5", 12, Derive::Change)));
        assert_eq!(derived_column("price"), None);
    }

    #[test]
    fn the_heatmap_goes_as_float64s_step_first_then_each_column() {
        let v = json!({ "step": 10.0, "cols": [
            { "t": 1_000, "mid": 60_005.0, "levels": [[60_000.0, 5.0], [60_010.0, 7.5]] },
            { "t": 2_000, "levels": [] },
        ] });
        let bytes = heatmap_bytes(&v, false);
        let floats: Vec<f64> = bytes.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(floats, vec![10.0, 1_000.0, 2.0, 60_000.0, 5.0, 60_010.0, 7.5, 2_000.0, 0.0]);
        assert_eq!(heatmap_bytes(&json!({ "ok": false }), false).len(), 8, "no columns: the step alone");

        let bytes_mids = heatmap_bytes(&v, true);
        let fm: Vec<f64> = bytes_mids.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(fm.len(), 11);
        assert_eq!(fm[0..8], [10.0, 1_000.0, 2.0, 60_005.0, 60_000.0, 5.0, 60_010.0, 7.5]);
        assert_eq!(fm[8], 2_000.0);
        assert_eq!(fm[9], 0.0);
        assert!(fm[10].is_nan(), "missing mid encodes as NaN");
    }

    #[test]
    fn heatmap_book_mid_handles_normal_crossed_and_empty_sides() {
        let mid = |bids: Value, asks: Value, step: f64| {
            let (bb, ba) = raw_best_bid_ask(
                bids.as_array().map(Vec::as_slice),
                asks.as_array().map(Vec::as_slice),
            );
            book_mid_from_best(bb, ba, step)
        };
        // Normal book with zero-qty levels ignored.
        assert_eq!(
            mid(
                json!([[50_330.0, 2.0], [50_340.0, 7.5], [50_345.0, 0.0]]),
                json!([[50_345.0, 0.0], [50_350.0, 18.0], [50_360.0, 35.0]]),
                10.0,
            ),
            Some(50_345.0),
        );
        // Partially crossed: bid above best ask is ignored; highest bid strictly below ask wins.
        assert_eq!(
            mid(
                json!([[50_360.0, 3.0], [50_350.0, 4.0], [50_330.0, 2.0]]),
                json!([[50_350.0, 5.0]]),
                10.0,
            ),
            Some(50_340.0),
        );
        // Fully crossed (no bid < best ask): falls back to bid = ask - step.
        assert_eq!(
            mid(json!([[50_360.0, 3.0], [50_350.0, 4.0]]), json!([[50_350.0, 5.0]]), 10.0),
            Some(50_345.0),
        );
        // No bids at all: bid = ask - step.
        assert_eq!(mid(json!([]), json!([[50_350.0, 5.0]]), 10.0), Some(50_345.0));
        // No asks at all: ask = bid + step.
        assert_eq!(mid(json!([[50_340.0, 5.0]]), json!([]), 10.0), Some(50_345.0));
        // Neither side has qty > 0: no mid.
        assert_eq!(mid(json!([[50_340.0, 0.0]]), json!([]), 10.0), None);
        assert_eq!(mid(json!([]), json!([]), 10.0), None);
        // One-sided book with step == 0 has no fallback.
        assert_eq!(mid(json!([]), json!([[50_350.0, 5.0]]), 0.0), None);
    }

    #[test]
    fn heatmap_ndjson_computes_single_sided_mid_even_when_meta_arrives_after_batch() {
        let ndjson = concat!(
            r#"{"type":"batch","data":[[1700000000,[[50000,2]],[]],[1700000060,[[50000,2]],[[50020,3]]]]}"#,
            "\n",
            r#"{"type":"meta","size":10,"max":100000}"#,
            "\n"
        );
        let mut step = 0.0;
        let mut max_v = 0.0;
        let mut min_v = f64::INFINITY;
        let mut cols_by_t = std::collections::BTreeMap::new();
        let (earliest, count) = ingest_heatmap_ndjson(ndjson, "coin", &mut step, &mut max_v, &mut min_v, &mut cols_by_t);
        assert_eq!(earliest, 1_700_000_000_000);
        assert_eq!(count, 2);
        assert_eq!(step, 10.0);
        let cols = finalize_heatmap_cols(cols_by_t, step);
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0]["mid"].as_f64(), Some(50_005.0));
        assert_eq!(cols[1]["mid"].as_f64(), Some(50_010.0));
    }

    #[test]
    fn orderflow_parses_all_columns_and_folds_weekly() {
        let rows = vec![json!([
            1795824000,
            [[60000.0, 60005.0, 1.5, 2.5, 90000.0, 150000.0, 90000.0, 150000.0, 12, 18]]
        ]), json!([
            1795910400,
            [[60000.0, 60005.0, 0.5, 1.0, 30000.0, 60000.0, 30000.0, 60000.0, 4, 6]]
        ])];
        let parsed = parse_orderflow_rows(&rows);
        assert_eq!(parsed.len(), 2);
        let lv = parsed[0]["levels"][0].as_array().unwrap();
        assert_eq!(lv.len(), 8);
        assert_eq!(lv[6].as_f64(), Some(12.0));
        assert_eq!(lv[7].as_f64(), Some(18.0));
        let weekly = fold_orderflow_weekly(parsed);
        assert_eq!(weekly.len(), 1);
        let wlv = weekly[0]["levels"][0].as_array().unwrap();
        assert_eq!(wlv[2].as_f64(), Some(2.0));
        assert_eq!(wlv[6].as_f64(), Some(16.0));
    }

    #[test]
    fn orderflow_kline_symbol_and_parser_cover_depth_taker_vol_and_whales() {
        assert_eq!(feed_kline_symbol("ob_depth", "BTCUSDT", "BTC"), "Binance_BTCUSDT#1#hundredth_depth");
        assert_eq!(feed_kline_symbol("taker_qty", "ETHUSDT", "ETH"), "Binance_ETHUSDT#buy_sell_qty_kline");
        assert_eq!(feed_kline_symbol("taker_count", "ETHUSDT", "ETH"), "Binance_ETHUSDT#buy_sell_number_kline");
        assert_eq!(feed_kline_symbol("whale_3", "BTCUSDT", "BTC"), "Binance_BTCUSDT#whale_index_3");
        assert!(feed_kline_symbol("agg_fut_depth_ratio", "BTCUSDT", "BTC").ends_with("#BTC#1#aggregated_contract_hundredth_depth"));

        let rows = vec![json!([1700000000, 120.0, 80.0]), json!([1700003600, 50.0, 100.0])];
        let (t1, p1, s1) = parse_cg_kline_rows("ob_depth", &rows);
        assert_eq!(t1.len(), 2);
        assert_eq!(p1, vec![120.0, 50.0]);
        assert_eq!(s1, vec![80.0, 100.0]);

        let (_, pd, _) = parse_cg_kline_rows("ob_depth_delta", &rows);
        assert_eq!(pd, vec![40.0, -50.0]);

        let (_, pr, _) = parse_cg_kline_rows("ob_depth_ratio", &rows);
        assert_eq!(pr, vec![1.5, 0.5]);

        let (_, pv, _) = parse_cg_kline_rows("agg_fut_vol", &rows);
        assert_eq!(pv, vec![200.0, 150.0]);
    }

    #[tokio::test]
    async fn failed_liq_heatmap_feed_returns_empty_cells_and_error_without_inventing_levels() {
        use axum::http::StatusCode;
        use tokio::net::TcpListener;

        let app = axum::Router::new()
            .route("/fail", axum::routing::get(|| async { (StatusCode::BAD_GATEWAY, "upstream down") }))
            .route("/empty", axum::routing::get(|| async { (StatusCode::OK, r#"{"success":false}"#) }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = FeedClient::new(reqwest::Client::new());
        for path in ["/fail", "/empty"] {
            let url = format!("http://{addr}{path}");
            let res = client.liq_heatmap_from("BTCUSDT", "1h", 1, &url).await.unwrap();
            assert_eq!(res["ok"], json!(false), "path {path}: {res}");
            assert_eq!(res["estimated"], json!(false), "path {path}: must not claim estimated");
            assert!(res["error"].as_str().is_some_and(|e| !e.is_empty()), "path {path}: must carry error field");
            assert_eq!(res["cells"], json!([]), "path {path}: must return no invented cells");
            assert_eq!(res["times"], json!([]));
            assert_eq!(res["prices"], json!([]));
        }
    }

    #[test]
    fn orderflow_instrument_resolves_only_supported_venues_never_borrowing_binance_perp() {
        assert_eq!(orderflow_instrument("binance-perp:BTCUSDT"), Some("Binance_BTCUSDT".into()));
        assert_eq!(orderflow_instrument("bybit-perp:ETHUSDT"), Some("Bybit_ETHUSDT".into()));
        assert_eq!(orderflow_instrument("okx-perp:BTC-USDT-SWAP"), Some("OKX_BTC-USDT-SWAP".into()));
        assert_eq!(orderflow_instrument("okx-perp:SOLUSDT"), Some("OKX_SOL-USDT-SWAP".into()));
        assert_eq!(orderflow_instrument("gate-perp:BTC_USDT"), Some("Gate_BTC_USDT".into()));
        // Another quote is another contract: OKX and Gate are read for their USDT ones only.
        for other in ["okx-perp:BTC-USDC-SWAP", "okx-perp:BTCUSDC", "okx-perp:BTC-USD-SWAP", "gate-perp:BTC_USDC", "gate-perp:BTC_USD", "okx-perp:USDT", "okx-perp:"] {
            assert_eq!(orderflow_instrument(other), None, "{other} must not read the USDT contract");
            assert_eq!(large_trades_instrument(other), None, "{other} must not read the USDT contract's large trades");
        }
        assert_eq!(orderflow_instrument("binance-perp:BTCUSDC"), Some("Binance_BTCUSDC".into()), "Binance and Bybit name the exact contract");

        for unsupported in [
            "binance-spot:BTCUSDT",
            "hyperliquid-perp:BTC",
            "bitget-perp:BTCUSDT",
            "bybit-spot:BTCUSDT",
            "okx-spot:ETHUSDT",
            "aster-perp:BTCUSDT",
        ] {
            assert_eq!(orderflow_instrument(unsupported), None, "{unsupported} must not fall back to Binance perp");
        }
    }

    #[tokio::test]
    async fn orderflow_rejects_unsupported_venues_and_remembers_a_failure_only_briefly() {
        use axum::http::StatusCode;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::net::TcpListener;

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_route = Arc::clone(&hits);
        let app = axum::Router::new().route(
            "/orderflow",
            axum::routing::get(move || {
                let n = hits_route.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        (StatusCode::BAD_GATEWAY, "upstream error".to_string())
                    } else {
                        (
                            StatusCode::OK,
                            r#"{"data":[[1700000000,[[60000.0,60005.0,1.5,2.5,90000.0,150000.0,90000.0,150000.0,12,18]]]]}"#
                                .to_string(),
                        )
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = FeedClient::new(reqwest::Client::new());
        let base_url = format!("http://{addr}/orderflow");

        // 1) Unsupported venues return ok:false with reason "no history for this venue" and never hit upstream.
        for market in ["binance-spot:BTCUSDT", "hyperliquid-perp:BTC", "bitget-perp:BTCUSDT"] {
            let body = client
                .orderflow_from(
                    &base_url,
                    FeedOrderFlowQuery {
                        symbol: Some("BTCUSDT".into()),
                        market: Some(market.into()),
                        interval: Some("5m".into()),
                        ..Default::default()
                    },
                )
                .await;
            let val: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(val["ok"], json!(false), "{market}: {val}");
            assert_eq!(val["reason"], json!("no history for this venue"), "{market}: {val}");
            assert_ne!(val["instrument"], json!("Binance_BTCUSDT"), "{market} must not resolve to Binance perp");
            assert_eq!(val["bars"], json!([]), "{market}: {val}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "unsupported venues must not query upstream");

        // 2) Supported venue: the first call fails -> ok:false, reason "upstream" (not an end of history),
        //    held for CACHE_FAIL_MS so a client that retries (or `fresh=1`) does not reach upstream again;
        //    once that has passed it is asked again, succeeds and is cached.
        let query = || FeedOrderFlowQuery {
            symbol: Some("BTCUSDT".into()),
            market: Some("bybit-perp:BTCUSDT".into()),
            interval: Some("5m".into()),
            ..Default::default()
        };
        let first_bytes = client.orderflow_from(&base_url, query()).await;
        let first: Value = serde_json::from_slice(&first_bytes).unwrap();
        assert_eq!(first["ok"], json!(false), "first call failed: {first}");
        assert_eq!(first["reason"], json!("upstream"), "a failure is not the end of history: {first}");
        assert!(first["error"].as_str().is_some_and(|e| !e.is_empty()), "the failure says what happened: {first}");
        assert_eq!(first["bars"], json!([]));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let again: Value = serde_json::from_slice(&client.orderflow_from(&base_url, query()).await).unwrap();
        assert_eq!(again["reason"], json!("upstream"), "{again}");
        let again_fresh: Value =
            serde_json::from_slice(&client.orderflow_from(&base_url, FeedOrderFlowQuery { fresh: Some("1".into()), ..query() }).await).unwrap();
        assert_eq!(again_fresh["reason"], json!("upstream"), "fresh=1 does not skip the failure memory: {again_fresh}");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "a failure just seen is not asked about again within CACHE_FAIL_MS");

        // Time passes: the failure is let go.
        {
            let mut g = client.pages.lock().await;
            let entry = g.get_mut("fail|of|Bybit_BTCUSDT|5m|0").expect("the failure is held under its own key");
            entry.at -= CACHE_FAIL_MS + 1;
        }
        let second_bytes = client.orderflow_from(&base_url, query()).await;
        let second: Value = serde_json::from_slice(&second_bytes).unwrap();
        assert_eq!(second["ok"], json!(true), "after the failure memory it retries: {second}");
        assert_eq!(second["end"], json!(false));
        assert_eq!(second["instrument"], json!("Bybit_BTCUSDT"));
        assert_eq!(second["bars"].as_array().map(Vec::len), Some(1));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // 3) Third call serves the cached ok:true page; fresh=1 bypasses cache on reconnect gap.
        let third_bytes = client.orderflow_from(&base_url, query()).await;
        let third: Value = serde_json::from_slice(&third_bytes).unwrap();
        assert_eq!(third["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), 2, "ok:true page is cached");

        // A `fresh=1` right after a read is answered from it (a looping client is not an amplifier) ...
        let quick = client.orderflow_from(&base_url, FeedOrderFlowQuery { fresh: Some("1".into()), ..query() }).await;
        assert_eq!(serde_json::from_slice::<Value>(&quick).unwrap()["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), 2, "fresh=1 inside ORDERFLOW_FRESH_MIN_AGE_MS is answered from the page held");
        // ... and once that page is older than the minimum age it bypasses the cache after a gap.
        {
            let mut g = client.pages.lock().await;
            g.get_mut("of|Bybit_BTCUSDT|5m|0").expect("the page is held").at -= ORDERFLOW_FRESH_MIN_AGE_MS + 1;
        }
        let fresh_bytes = client
            .orderflow_from(
                &base_url,
                FeedOrderFlowQuery {
                    fresh: Some("1".into()),
                    ..query()
                },
            )
            .await;
        let fresh: Value = serde_json::from_slice(&fresh_bytes).unwrap();
        assert_eq!(fresh["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), 3, "fresh=1 bypasses cache after gap");
    }
    #[tokio::test]
    async fn orderflow_tells_the_real_end_of_history_from_a_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::net::TcpListener;

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_route = Arc::clone(&hits);
        let app = axum::Router::new().route(
            "/orderflow",
            axum::routing::get(move || {
                hits_route.fetch_add(1, Ordering::SeqCst);
                async move { r#"{"data":[]}"#.to_string() }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = FeedClient::new(reqwest::Client::new());
        let base_url = format!("http://{addr}/orderflow");
        let older = || FeedOrderFlowQuery {
            symbol: Some("BTCUSDT".into()),
            market: Some("bybit-perp:BTCUSDT".into()),
            interval: Some("5m".into()),
            end_time: Some(1_500_000_000),
            ..Default::default()
        };
        let end: Value = serde_json::from_slice(&client.orderflow_from(&base_url, older()).await).unwrap();
        assert_eq!(end["ok"], json!(true), "the feed answered, with nothing left: {end}");
        assert_eq!(end["end"], json!(true), "{end}");
        assert_eq!(end["bars"], json!([]));
        assert!(end.get("reason").is_none(), "no failure reason on a real end: {end}");
        client.orderflow_from(&base_url, older()).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1, "a real end is a page like another: held, not asked again");
    }

    /// The feed answering `/orderflow` with one bar, counting its hits and taking `delay` to answer.
    async fn counting_feed(delay_ms: u64) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_route = Arc::clone(&hits);
        let app = axum::Router::new().route(
            "/orderflow",
            axum::routing::get(move || {
                hits_route.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                    r#"{"data":[[1700000000,[[60000.0,60005.0,1.5,2.5,90000.0,150000.0,90000.0,150000.0,12,18]]]]}"#.to_string()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}/orderflow"), hits)
    }

    fn bybit_latest(fresh: bool, since: Option<i64>) -> FeedOrderFlowQuery {
        FeedOrderFlowQuery {
            symbol: Some("BTCUSDT".into()),
            market: Some("bybit-perp:BTCUSDT".into()),
            interval: Some("5m".into()),
            fresh: fresh.then(|| "1".to_string()),
            since,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn concurrent_fresh_reads_of_one_page_reach_the_feed_once() {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;
        let (base_url, hits) = counting_feed(150).await;
        let client = Arc::new(FeedClient::new(reqwest::Client::new()));
        // Eight panels at a bar's close, with and without `since`: one read of the feed between them.
        let mut tasks = Vec::new();
        for i in 0..8 {
            let (c, u) = (Arc::clone(&client), base_url.clone());
            let since = (i % 2 == 0).then(|| now_ms() - 1);
            tasks.push(tokio::spawn(async move { c.orderflow_from(&u, bybit_latest(true, since)).await }));
        }
        let mut bodies = Vec::new();
        for t in tasks {
            bodies.push(t.await.unwrap());
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "eight concurrent fresh reads of one page are one read of the feed");
        let first: Value = serde_json::from_slice(&bodies[0]).unwrap();
        assert_eq!(first["ok"], json!(true), "{first}");
        assert!(bodies.iter().all(|b| b[..] == bodies[0][..]), "every one of them got the one answer");
        assert!(client.flights.lock().unwrap().is_empty(), "the read's lock is forgotten once nobody waits on it");
        // Different pages are not one read: the same market on another interval has its own.
        client.orderflow_from(&base_url, FeedOrderFlowQuery { interval: Some("15m".into()), ..bybit_latest(true, None) }).await;
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_fresh_read_with_since_is_answered_by_any_page_read_since_and_read_again_when_older() {
        use std::sync::atomic::Ordering;
        let (base_url, hits) = counting_feed(0).await;
        let client = FeedClient::new(reqwest::Client::new());
        let key = "of|Bybit_BTCUSDT|5m|0";
        let first: Value = serde_json::from_slice(&client.orderflow_from(&base_url, bybit_latest(false, None)).await).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let at = first["at"].as_i64().expect("the answer says when the page was read");
        assert!((now_ms() - at).abs() < 5_000, "`at` is the read's time in ms: {at}");
        let held_at = client.pages.lock().await.get(key).unwrap().at;
        assert_eq!(held_at, at, "the page is held under the time it says");
        // The page is older than the minimum age, but read after what the client needs: served, `at` unchanged.
        client.pages.lock().await.get_mut(key).unwrap().at -= 5_000;
        let need = held_at - 5_000;
        let again: Value = serde_json::from_slice(&client.orderflow_from(&base_url, bybit_latest(true, Some(need))).await).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1, "a page read at or after `since` answers a fresh read, whatever its age");
        assert_eq!(again["at"], first["at"]);
        // The client needs data from after the page was read: it is read again, and says when.
        let newer: Value = serde_json::from_slice(&client.orderflow_from(&base_url, bybit_latest(true, Some(need + 1))).await).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2, "a page read before `since` is not served to a fresh read");
        assert!(newer["at"].as_i64().unwrap() >= at, "{newer}");
        // And that new page then answers every other panel asking for the same moment.
        let need_now = newer["at"].as_i64().unwrap();
        client.orderflow_from(&base_url, bybit_latest(true, Some(need_now))).await;
        client.orderflow_from(&base_url, bybit_latest(true, Some(need_now))).await;
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_loop_of_fresh_reads_with_no_since_reaches_the_feed_once_in_the_minimum_age() {
        use std::sync::atomic::Ordering;
        let (base_url, hits) = counting_feed(0).await;
        let client = FeedClient::new(reqwest::Client::new());
        for _ in 0..25 {
            let v: Value = serde_json::from_slice(&client.orderflow_from(&base_url, bybit_latest(true, None)).await).unwrap();
            assert_eq!(v["ok"], json!(true));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "twenty-five fresh reads inside ORDERFLOW_FRESH_MIN_AGE_MS are one read");
        client.pages.lock().await.get_mut("of|Bybit_BTCUSDT|5m|0").unwrap().at -= ORDERFLOW_FRESH_MIN_AGE_MS + 1;
        for _ in 0..5 {
            client.orderflow_from(&base_url, bybit_latest(true, None)).await;
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2, "past the minimum age the page is read again, once");
    }

    #[tokio::test]
    async fn a_since_in_the_future_does_not_make_a_young_page_be_read_again() {
        use std::sync::atomic::Ordering;
        let (base_url, hits) = counting_feed(0).await;
        let client = FeedClient::new(reqwest::Client::new());
        // A client whose clock runs a minute ahead (or a crafted `since`) asks for data from the future.
        for _ in 0..25 {
            let v: Value = serde_json::from_slice(&client.orderflow_from(&base_url, bybit_latest(true, Some(now_ms() + 60_000))).await).unwrap();
            assert_eq!(v["ok"], json!(true));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "twenty-five fresh reads with a `since` ahead of the clock are one read inside the minimum age");
        let v: Value = serde_json::from_slice(&client.orderflow_from(&base_url, bybit_latest(true, Some(i64::MAX / 2))).await).unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), 1, "a `since` that can never be met is no different");
        // Past the minimum age the page is read again, once.
        client.pages.lock().await.get_mut("of|Bybit_BTCUSDT|5m|0").unwrap().at -= ORDERFLOW_FRESH_MIN_AGE_MS + 1;
        for _ in 0..5 {
            client.orderflow_from(&base_url, bybit_latest(true, Some(now_ms() + 60_000))).await;
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2, "past the minimum age one read, then the young page answers again");
    }

    #[tokio::test]
    async fn a_read_that_is_cancelled_or_finishes_leaves_no_lock_behind() {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;
        use std::time::Duration;
        // The client goes away while its read is out: the future is dropped, and nobody calls `landed`.
        let (base_url, hits) = counting_feed(400).await;
        let client = Arc::new(FeedClient::new(reqwest::Client::new()));
        let cancelled = tokio::time::timeout(Duration::from_millis(80), client.orderflow_from(&base_url, bybit_latest(true, None))).await;
        assert!(cancelled.is_err(), "the read was still out when the client went away");
        assert!(client.flights.lock().unwrap().is_empty(), "a cancelled read forgets its lock");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // One that waits on another's read is cancelled: the reader's lock stays until the reader is done, then goes.
        let reader = {
            let (c, u) = (Arc::clone(&client), base_url.clone());
            tokio::spawn(async move { c.orderflow_from(&u, bybit_latest(true, None)).await })
        };
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(client.flights.lock().unwrap().len(), 1, "the read in flight holds its lock");
        let waiter = tokio::time::timeout(Duration::from_millis(50), client.orderflow_from(&base_url, bybit_latest(true, None))).await;
        assert!(waiter.is_err());
        assert_eq!(client.flights.lock().unwrap().len(), 1, "a waiter that left does not take the reader's lock with it");
        reader.await.unwrap();
        assert!(client.flights.lock().unwrap().is_empty(), "and it goes once the reader is done");
        // Two reads of one page finishing together, over and over, leave nothing.
        let (base_url, _hits) = counting_feed(0).await;
        for _ in 0..50 {
            let client = FeedClient::new(reqwest::Client::new());
            let (a, b) = tokio::join!(client.orderflow_from(&base_url, bybit_latest(false, None)), client.orderflow_from(&base_url, bybit_latest(false, None)));
            assert_eq!(a[..], b[..]);
            assert!(client.flights.lock().unwrap().is_empty(), "two finishing reads leave the map empty");
        }
    }

    #[tokio::test]
    async fn a_page_is_stamped_from_before_the_feed_is_asked() {
        let (base_url, _hits) = counting_feed(400).await;
        let client = FeedClient::new(reqwest::Client::new());
        let before = now_ms();
        let v: Value = serde_json::from_slice(&client.orderflow_from(&base_url, bybit_latest(false, None)).await).unwrap();
        let after = now_ms();
        assert!(after - before >= 400, "the feed took its time");
        let at = v["at"].as_i64().unwrap();
        assert!(at >= before && at <= before + 200, "`at` is when the feed was asked ({at}, asked {before}, answered {after}), not when it answered");
        let key = "of|Bybit_BTCUSDT|5m|0";
        assert_eq!(client.pages.lock().await.get(key).unwrap().at, at, "the page is held under the same time");
        // A request that came after that read began is not answered by it once the page is past the minimum age ...
        client.pages.lock().await.get_mut(key).unwrap().at -= ORDERFLOW_FRESH_MIN_AGE_MS + 1;
        let held_at = at - ORDERFLOW_FRESH_MIN_AGE_MS - 1;
        assert!(client.orderflow_held(key, "fail|x", true, None, Some(held_at + 1)).await.is_none(), "it began before this request came");
        // ... and one that came before it began is.
        assert!(client.orderflow_held(key, "fail|x", true, None, Some(held_at)).await.is_some());
    }

    #[tokio::test]
    async fn okx_and_gate_pages_of_another_quote_are_answered_no_history_without_asking_the_feed() {
        use std::sync::atomic::Ordering;
        let (base_url, hits) = counting_feed(0).await;
        let client = FeedClient::new(reqwest::Client::new());
        for market in ["okx-perp:BTC-USDC-SWAP", "okx-perp:BTCUSDC", "gate-perp:BTC_USDC", "gate-perp:BTC_USD"] {
            let v: Value = serde_json::from_slice(
                &client.orderflow_from(&base_url, FeedOrderFlowQuery { market: Some(market.into()), ..bybit_latest(false, None) }).await,
            )
            .unwrap();
            assert_eq!(v["ok"], json!(false), "{market}: {v}");
            assert_eq!(v["reason"], json!("no history for this venue"), "{market}: {v}");
            assert_eq!(v["instrument"], Value::Null, "{market}: {v}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "no other contract's page is read for them");
        let v: Value = serde_json::from_slice(
            &client.orderflow_from(&base_url, FeedOrderFlowQuery { market: Some("okx-perp:BTC-USDT-SWAP".into()), ..bybit_latest(false, None) }).await,
        )
        .unwrap();
        assert_eq!(v["instrument"], json!("OKX_BTC-USDT-SWAP"), "the USDT contract is still read: {v}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn taker_series_are_read_for_the_binance_perpetual_only() {
        assert!(binance_perp_only_series("taker_val") && binance_perp_only_series("taker_qty") && binance_perp_only_series("taker_count"));
        assert!(!binance_perp_only_series("funding") && !binance_perp_only_series("agg_fut_taker"), "aggregated series name their own exchanges");
        assert!(is_binance_perp_market("binance-perp:BTCUSDT"));
        for other in ["bybit-perp:BTCUSDT", "binance-spot:BTCUSDT", "okx-perp:BTC-USDT-SWAP", "BTCUSDT", "binance-perp:", ""] {
            assert!(!is_binance_perp_market(other), "{other:?} is no Binance perpetual");
        }
        // Asked for another venue's chart, or none, the answer is empty and nothing is read (the client has no network here).
        let client = FeedClient::new(reqwest::Client::new());
        for kind in ["taker_val", "taker_qty", "taker_count"] {
            for market in [Some("bybit-perp:BTCUSDT"), Some("binance-spot:BTCUSDT"), Some("okx-perp:BTC-USDT-SWAP"), Some(""), None] {
                let v = client
                    .kline(FeedKlineQuery {
                        symbol: Some("BTCUSDT".into()),
                        interval: Some("5m".into()),
                        kind: Some(kind.into()),
                        market: market.map(Into::into),
                    })
                    .await
                    .unwrap();
                assert_eq!(v["ok"], json!(false), "{kind} {market:?}: {v}");
                assert_eq!(v["reason"], json!("no history for this venue"), "{kind} {market:?}: {v}");
                assert_eq!(v["time"], json!([]), "{kind} {market:?}: {v}");
                assert_eq!(v["source"], json!("none"));
            }
        }
    }

    // ------------------------------------------------------------------ Reads counted against the caller

    use crate::admission::{as_feed_caller, Admission, FEED_UPSTREAM_BURST, FEED_UPSTREAM_GLOBAL_BURST};

    fn page_ending(end: i64) -> FeedOrderFlowQuery {
        FeedOrderFlowQuery { end_time: Some(end), ..bybit_latest(false, None) }
    }

    /// One read of an order-flow page (its `end` picks the page) on behalf of the address `ip`.
    async fn read_as(client: &FeedClient, base_url: &str, ip: &str, end: i64) -> Result<std::sync::Arc<[u8]>, Busy> {
        let who = Admission::caller_for_test("reader", ip);
        as_feed_caller(&who, client.orderflow_gated(base_url, page_ending(end))).await
    }

    const FIRST_PAGE: i64 = 1_700_000_000;

    /// Take what `ip` has left of its budget, so that the next read is turned away however slow the test ran.
    fn drain_address(client: &FeedClient, ip: &str) {
        let ip = Admission::caller_for_test("reader", ip).upstream_key().unwrap();
        while client.upstream().admit_for(ip, 1, std::time::Instant::now()).is_ok() {}
    }

    #[tokio::test]
    async fn an_address_over_its_budget_is_turned_away_from_new_reads_but_answered_from_what_is_held() {
        use std::sync::atomic::Ordering;
        let (base_url, hits) = counting_feed(0).await;
        let client = FeedClient::new(reqwest::Client::new());
        for page in 0..i64::from(FEED_UPSTREAM_BURST) {
            read_as(&client, &base_url, "198.51.100.1", FIRST_PAGE + page).await.unwrap();
        }
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_BURST as usize, "each new page was one read of the feed");
        drain_address(&client, "198.51.100.1");

        let refused = FIRST_PAGE + i64::from(FEED_UPSTREAM_BURST);
        let busy = read_as(&client, &base_url, "198.51.100.1", refused).await.unwrap_err();
        assert!(busy.retry_after_secs >= 1);
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_BURST as usize, "a refused read never reached the feed");

        // What is held is still answered: no read, so nothing counted.
        let held = read_as(&client, &base_url, "198.51.100.1", FIRST_PAGE).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&held).unwrap()["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_BURST as usize);

        // Another address is not held to this one's budget, and the page the first was refused is read for it.
        read_as(&client, &base_url, "198.51.100.2", refused).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_BURST as usize + 1, "a refusal was not held as an answer");
        // A caller on this machine is not counted at all.
        let local = Admission::local_caller_for_test("reader");
        for page in 0..3 {
            as_feed_caller(&local, client.orderflow_gated(&base_url, page_ending(FIRST_PAGE + 1_000 + page))).await.unwrap();
        }
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_BURST as usize + 4);
    }

    #[tokio::test]
    async fn many_addresses_together_cannot_start_more_reads_than_the_global_budget() {
        use std::sync::atomic::Ordering;
        let (base_url, hits) = counting_feed(0).await;
        let client = FeedClient::new(reqwest::Client::new());
        for n in 0..i64::from(FEED_UPSTREAM_GLOBAL_BURST) {
            read_as(&client, &base_url, &format!("198.51.100.{}", n + 1), FIRST_PAGE + n).await.unwrap();
        }
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_GLOBAL_BURST as usize);
        // Every one of them is far inside its own allowance, and a new address is still turned away.
        for n in 100..200 {
            drain_address(&client, &format!("192.0.2.{n}"));
        }
        let busy = read_as(&client, &base_url, "203.0.113.9", FIRST_PAGE + 5_000).await.unwrap_err();
        assert!(busy.retry_after_secs >= 1);
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_GLOBAL_BURST as usize, "the feed was not asked");
        // Pages already held are answered to anyone, over budget or not.
        read_as(&client, &base_url, "203.0.113.9", FIRST_PAGE).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), FEED_UPSTREAM_GLOBAL_BURST as usize);
    }

    #[tokio::test]
    async fn requests_that_wait_on_one_read_are_not_counted_against_their_address() {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;
        let (base_url, hits) = counting_feed(150).await;
        let client = Arc::new(FeedClient::new(reqwest::Client::new()));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let (c, u) = (Arc::clone(&client), base_url.clone());
            tasks.push(tokio::spawn(async move { read_as(&c, &u, "198.51.100.1", FIRST_PAGE).await.unwrap() }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "eight asks, one read of the feed");
        // One read was counted, not eight: the rest of the burst is still there, and no more.
        for page in 1..i64::from(FEED_UPSTREAM_BURST) {
            read_as(&client, &base_url, "198.51.100.1", FIRST_PAGE + page).await.unwrap();
        }
        drain_address(&client, "198.51.100.1");
        assert!(read_as(&client, &base_url, "198.51.100.1", FIRST_PAGE + 9_000).await.is_err());
    }

    #[tokio::test]
    async fn a_series_read_is_counted_and_held_series_are_not() {
        let client = FeedClient::new(reqwest::Client::new());
        let stranger = Admission::caller_for_test("reader", "198.51.100.1");
        let ip = stranger.upstream_key().unwrap();
        // The address has nothing left.
        let now = std::time::Instant::now();
        while client.upstream().admit_for(ip, 1, now).is_ok() {}
        client.hold_for_test("kline|BTCUSDT|1h|funding", json!({ "ok": true, "source": "feed" })).await;
        let query = |kind: &str| FeedKlineQuery { symbol: Some("BTCUSDT".into()), interval: Some("1h".into()), kind: Some(kind.into()), market: None };
        let held = as_feed_caller(&stranger, client.kline(query("funding"))).await.unwrap();
        assert_eq!(held["source"], json!("feed"), "answered from what is held");
        assert!(as_feed_caller(&stranger, client.kline(query("oi"))).await.is_err(), "a read the feed would have to make is not");
    }
}
