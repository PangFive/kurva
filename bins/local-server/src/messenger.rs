//! Live online presence and Muara messenger for `local-server`.
//!
//! One global room shared by every connected browser, persisted to
//! `<data_dir>/muara-messenger.json` (atomic temp + rename) so recent messages
//! survive restarts without requiring Postgres.
//!
//! Safety rules match `bins/server/src/messenger.rs`:
//! - No links in any spelling (schemes, `www`, domains, obfuscated dots,
//!   homoglyphs, `dot` spelled out, IPv4).
//! - No wallet addresses or long hex keys.
//! - No phishing/scam bait phrases.
//! - Plain text only (control/bidi/invisible chars stripped, max 2 combining
//!   marks, max 4 lines, max 300 chars, max 4 KB body).
//! - Per-owner, per-IP (non-local), and global rate limits + 60s duplicate guard.
//! - Optional custom nickname (2-20 chars, impersonation words blocked), or a
//!   deterministic `guest-xxxx` handle derived from the browser id.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use axum::extract::{ConnectInfo, FromRequestParts, Path as AxumPath, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::admission::rate_key;
use crate::store::now_ms;
use crate::AppState;

/// Messages kept in memory and persisted on disk.
pub const KEEP: usize = 200;
/// Maximum message characters and lines.
pub const MAX_CHARS: usize = 300;
const MAX_LINES: usize = 4;
const MAX_MARKS: usize = 2;
/// Maximum POST body size for a message.
pub const MAX_BODY: usize = 4 * 1024;
/// Active presence window (clients ping every 60s).
const ONLINE_MS: i64 = 2 * 60_000;
/// Forget unseen browsers after 15 minutes.
const PRESENCE_KEEP_MS: i64 = 15 * 60_000;
const MAX_BROWSERS: usize = 50_000;
/// Duplicate text window per sender.
const SAME_TEXT_MS: i64 = 60_000;
/// Unique reports required to auto-hide a message.
const AUTO_HIDE_REPORTS: usize = 5;
const MAX_HELD: usize = 10_000;
const NICK_MIN: usize = 2;
const NICK_MAX: usize = 20;

#[derive(Clone, Copy)]
struct Rate {
    per_min: f64,
    burst: f64,
}

const OWNER_RATE: Rate = Rate { per_min: 10.0, burst: 4.0 };
const IP_RATE: Rate = Rate { per_min: 20.0, burst: 6.0 };
const GLOBAL_RATE: Rate = Rate { per_min: 240.0, burst: 40.0 };
const REPORT_RATE: Rate = Rate { per_min: 10.0, burst: 5.0 };

/// Reserved fragments that cannot appear in a guest nickname.
const RESERVED_NAMES: &[&str] = &[
    "muara", "tradoor", "admin", "administrator", "moderator", "support", "staff", "official", "system", "helpdesk", "owner", "founder", "devteam",
];

/// Optional caller network identity extracted without failing in tests lacking `ConnectInfo`.
pub struct Peer {
    ip: Option<IpAddr>,
    local: bool,
}

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let Some(&ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>() else {
            return Ok(Self { ip: None, local: true });
        };
        Ok(Self {
            ip: Some(rate_key(crate::admin::caller(&parts.headers, peer))),
            local: crate::admin::is_local(&parts.headers, peer),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Message {
    id: i64,
    owner: String,
    name: String,
    signed: bool,
    text: String,
    at: i64,
}

impl Message {
    fn public(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "signed": self.signed,
            "text": self.text,
            "at": self.at,
        })
    }
}

#[derive(Serialize, Deserialize, Default)]
struct DiskSnapshot {
    #[serde(default)]
    next_id: i64,
    #[serde(default)]
    messages: Vec<Message>,
    #[serde(default)]
    gone: Vec<i64>,
}

struct Bucket {
    tokens: f64,
    last: Instant,
}

#[derive(Default)]
struct Limiter {
    buckets: HashMap<String, Bucket>,
}

impl Limiter {
    fn take(&mut self, rate: Rate, key: &str, now: Instant) -> bool {
        if self.buckets.len() >= MAX_HELD && !self.buckets.contains_key(key) {
            self.buckets.retain(|_, b| now.duration_since(b.last).as_secs() < 120);
            if self.buckets.len() >= MAX_HELD {
                return false;
            }
        }
        let b = self.buckets.entry(key.to_string()).or_insert(Bucket {
            tokens: rate.burst,
            last: now,
        });
        let elapsed = now.duration_since(b.last).as_secs_f64();
        b.tokens = (b.tokens + elapsed * (rate.per_min / 60.0)).min(rate.burst);
        b.last = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
struct Room {
    next_id: i64,
    recent: VecDeque<Message>,
    gone: VecDeque<i64>,
    last: HashMap<String, (u64, i64)>,
    reports: HashMap<i64, HashSet<String>>,
    limits: Limiter,
    seen: HashMap<String, i64>,
}

impl Room {
    fn touch_presence(&mut self, id: &str, now: i64) -> usize {
        if self.seen.len() >= MAX_BROWSERS && !self.seen.contains_key(id) {
            self.seen.retain(|_, at| now - *at < PRESENCE_KEEP_MS);
        }
        if self.seen.len() < MAX_BROWSERS || self.seen.contains_key(id) {
            self.seen.insert(id.to_string(), now);
        }
        self.online_count(now)
    }

    fn online_count(&mut self, now: i64) -> usize {
        if self.seen.len() > 256 {
            self.seen.retain(|_, at| now - *at < PRESENCE_KEEP_MS);
        }
        self.seen.values().filter(|at| now - **at < ONLINE_MS).count().max(1)
    }

    fn snapshot(&self) -> DiskSnapshot {
        DiskSnapshot {
            next_id: self.next_id,
            messages: self.recent.iter().cloned().collect(),
            gone: self.gone.iter().copied().collect(),
        }
    }
}

pub struct Messenger {
    path: PathBuf,
    room: Mutex<Room>,
    write_lock: Mutex<()>,
}

impl Messenger {
    pub fn load(data_dir: &Path) -> Arc<Self> {
        let path = data_dir.join("muara-messenger.json");
        let mut room = Room::default();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<DiskSnapshot>(&raw) {
                Ok(snap) => {
                    let mut msgs: Vec<Message> = snap.messages;
                    msgs.sort_by_key(|m| m.id);
                    if msgs.len() > KEEP {
                        msgs.drain(..msgs.len() - KEEP);
                    }
                    let max_id = msgs.last().map_or(0, |m| m.id);
                    room.next_id = snap.next_id.max(max_id);
                    room.recent = msgs.into();
                    let mut gone = snap.gone;
                    if gone.len() > KEEP {
                        gone.drain(..gone.len() - KEEP);
                    }
                    room.gone = gone.into();
                }
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "messenger: could not parse saved room; starting empty");
                }
            }
        }
        Arc::new(Self {
            path,
            room: Mutex::new(room),
            write_lock: Mutex::new(()),
        })
    }

    fn room(&self) -> MutexGuard<'_, Room> {
        self.room.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn persist(&self, snap: &DiskSnapshot) {
        let _guard = self.write_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(bytes) = serde_json::to_vec(snap) else { return };
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = self.path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, &bytes) {
            tracing::warn!(path = %tmp.display(), error = %e, "messenger: failed to write temp file");
            return;
        }
        if let Err(e) = std::fs::rename(&tmp, &self.path) {
            // On Windows rename over existing file can fail; fall back to direct overwrite.
            if let Err(e2) = std::fs::write(&self.path, &bytes) {
                tracing::warn!(path = %self.path.display(), error = %e, fallback = %e2, "messenger: failed to persist room");
            }
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn fingerprint(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Deterministic guest handle for a browser id (never leaks the raw id).
pub fn guest_name(owner: &str) -> String {
    let hash = Sha1::digest(format!("muara-messenger:{owner}").as_bytes());
    format!("guest-{:02x}{:02x}", hash[0], hash[1])
}

/// Validate an optional custom display name.
pub fn clean_name(raw: &str) -> Result<Option<String>, &'static str> {
    let stripped = raw.trim().trim_start_matches('@').trim();
    if stripped.is_empty() {
        return Ok(None);
    }
    let collapsed: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let len = collapsed.chars().count();
    if len < NICK_MIN || len > NICK_MAX {
        return Err("nickname must be 2 to 20 characters");
    }
    if !collapsed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ')) {
        return Err("nickname may only use letters, digits, spaces, _ or -");
    }
    if !collapsed.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return Err("nickname must start with a letter or digit");
    }
    if has_link(&collapsed) {
        return Err("nickname can't look like a link");
    }
    let flat: String = collapsed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if RESERVED_NAMES.iter().any(|w| flat.contains(w)) {
        return Err("that nickname is reserved");
    }
    Ok(Some(collapsed))
}

fn caller_key(headers: &HeaderMap, peer: &Peer) -> String {
    let explicit = headers
        .get("x-muara-owner")
        .or_else(|| headers.get("x-tradoor-owner"))
        .and_then(|v| v.to_str().ok())
        .filter(|s| (4..=128).contains(&s.len()));
    match explicit {
        Some(id) => id.to_string(),
        None => match peer.ip {
            Some(ip) => format!("ip:{ip}"),
            None => "local-default-owner".to_string(),
        },
    }
}

// ---------------------------------------------------------------- text safety

fn unwanted(c: char) -> bool {
    (c.is_control() && c != '\n')
        || matches!(
            c,
            '\u{200B}' | '\u{200C}' | '\u{200E}' | '\u{200F}' | '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{FEFF}'
        )
        || ('\u{202A}'..='\u{202E}').contains(&c)
        || ('\u{2060}'..='\u{2064}').contains(&c)
        || ('\u{2066}'..='\u{2069}').contains(&c)
        || ('\u{E000}'..='\u{F8FF}').contains(&c)
}

fn mark(c: char) -> bool {
    ('\u{0300}'..='\u{036F}').contains(&c)
        || ('\u{1AB0}'..='\u{1AFF}').contains(&c)
        || ('\u{1DC0}'..='\u{1DFF}').contains(&c)
        || ('\u{20D0}'..='\u{20FF}').contains(&c)
        || ('\u{FE20}'..='\u{FE2F}').contains(&c)
}

pub fn cleaned(raw: &str) -> Result<String, &'static str> {
    if raw.len() > MAX_CHARS * 12 {
        return Err("a message is 300 characters at most");
    }
    let mut text = String::with_capacity(raw.len());
    let mut marks = 0;
    for c in raw.replace("\r\n", "\n").chars().filter(|c| !unwanted(*c)) {
        if mark(c) {
            marks += 1;
            if marks > MAX_MARKS {
                continue;
            }
        } else {
            marks = 0;
        }
        text.push(c);
    }
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let mut kept: Vec<&str> = Vec::new();
    for line in lines {
        if line.trim().is_empty() && kept.last().is_none_or(|l: &&str| l.trim().is_empty()) {
            continue;
        }
        kept.push(line);
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if kept.len() > MAX_LINES {
        return Err("a message is 4 lines at most");
    }
    let text = kept.join("\n").trim().to_string();
    if text.is_empty() {
        return Err("write something first");
    }
    if text.chars().count() > MAX_CHARS {
        return Err("a message is 300 characters at most");
    }
    if has_link(&text) {
        return Err("links can't be sent in Muara messenger");
    }
    if wallet(&text) {
        return Err("wallet addresses and keys can't be sent in Muara messenger");
    }
    if bait(&text) {
        return Err("that reads like a scam, so it can't be sent: Muara never asks anyone for keys, seed phrases or logins");
    }
    Ok(text)
}

const BAIT: &[&str] = &[
    "seed phrase", "seedphrase", "recovery phrase", "secret phrase", "secret recovery", "mnemonic", "private key", "privatekey", "12 words", "24 words", "12-word", "24-word",
    "verify your wallet", "validate your wallet", "sync your wallet", "connect your wallet", "wallet connect", "walletconnect", "rectify your wallet", "unlock your wallet",
    "claim your airdrop", "claim airdrop", "airdrop claim", "free airdrop", "claim your reward", "claim reward", "giveaway", "give away", "double your", "send 1 get 2", "send and receive",
    "guaranteed profit", "guaranteed return", "100% profit", "risk free profit", "recover your funds", "funds recovery", "recover lost", "investment plan",
    "dm me", "d m me", "pm me", "inbox me", "message me on", "text me on", "whatsapp", "whats app", "telegram me", "add me on", "contact me on",
    "contact support", "contact admin", "support team", "customer support", "customer service", "help desk", "account manager", "official support", "muara support", "muara team", "muara admin",
    "frasa pemulihan", "kunci pribadi", "kunci privat", "hubungi admin", "chat admin", "hubungi saya", "japri", "klaim airdrop", "verifikasi dompet",
];

fn base58(c: char) -> bool {
    c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l')
}

pub fn wallet(text: &str) -> bool {
    let mut tokens: Vec<(String, Option<char>)> = Vec::new();
    let mut word = String::new();
    let mut before: Option<char> = None;
    let mut marks = 0;
    for c in text.chars().filter(|c| !matches!(c, '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')) {
        if c.is_ascii_alphanumeric() {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            tokens.push((std::mem::take(&mut word), if marks == 1 { before } else { None }));
            marks = 0;
        }
        marks += 1;
        before = Some(c);
    }
    if !word.is_empty() {
        tokens.push((word, if marks == 1 { before } else { None }));
    }
    let piece = |t: &str| {
        t.len() >= 3
            && (t.chars().any(|c| c.is_ascii_digit())
                || (t.chars().filter(char::is_ascii_uppercase).count() >= 2 && t.chars().any(|c| c.is_ascii_lowercase())))
    };
    let mut runs: Vec<String> = Vec::new();
    for (t, mark) in &tokens {
        let joins = mark.is_some_and(|m| " -.:_*,/|".contains(m)) && piece(t) && runs.last().is_some_and(|r| piece(r));
        match runs.last_mut() {
            Some(r) if joins => r.push_str(t),
            _ => runs.push(t.clone()),
        }
    }
    runs.iter().any(|r| {
        let lower = r.to_ascii_lowercase();
        let hex_after = |at: usize| lower[at..].chars().take_while(char::is_ascii_hexdigit).count();
        if lower.match_indices("0x").any(|(at, _)| hex_after(at + 2) >= 38) {
            return true;
        }
        if lower.len() >= 40
            && lower.chars().all(|c| c.is_ascii_hexdigit())
            && lower.chars().any(|c| c.is_ascii_alphabetic())
            && lower.chars().any(|c| c.is_ascii_digit())
        {
            return true;
        }
        if (lower.starts_with("bc1") || lower.starts_with("ltc1")) && lower.len() >= 25 {
            return true;
        }
        r.len() >= 25
            && r.chars().all(base58)
            && r.chars().any(|c| c.is_ascii_uppercase())
            && r.chars().any(|c| c.is_ascii_lowercase())
            && r.chars().any(|c| c.is_ascii_digit())
    })
}

pub fn bait(text: &str) -> bool {
    let plain = skeleton(text).split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded = |at: usize, len: usize| {
        let before = plain[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = plain[at + len..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        before && after
    };
    BAIT.iter().any(|b| plain.match_indices(b).any(|(at, _)| bounded(at, b.len())))
}

const ENDINGS: &[&str] = &[
    "com", "net", "org", "io", "gg", "xyz", "ly", "app", "me", "co", "ru", "cn", "info", "biz", "site", "online", "link", "top", "club", "vip", "shop", "store", "finance", "exchange",
];

fn skeleton(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}') && !unwanted(*c) && !mark(*c))
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '。' | '｡' | '︒' | '﹒' | '․' | '‧' | '·' | '•' | '∙' | '⋅' | '٫' | '۔' => '.',
            'а' | 'ɑ' | 'α' => 'a',
            'е' | 'ε' | 'ё' => 'e',
            'о' | 'ο' | 'օ' => 'o',
            'р' | 'ρ' => 'p',
            'с' | 'ϲ' => 'c',
            'у' | 'γ' => 'y',
            'х' | 'χ' => 'x',
            'і' | 'ı' | 'ι' => 'i',
            'ј' => 'j',
            'ѕ' => 's',
            'ԁ' => 'd',
            'ɡ' => 'g',
            'ո' => 'n',
            'м' => 'm',
            'т' => 't',
            'к' | 'κ' => 'k',
            'ν' => 'v',
            'һ' => 'h',
            'ⅼ' => 'l',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .replace("&#46;", ".")
        .replace("&#x2e;", ".")
        .replace("&period;", ".")
        .replace("&dot;", ".")
        .replace("%2e", ".")
        .replace("\\x2e", ".")
        .replace("\\u002e", ".")
        .replace("\\u{2e}", ".")
        .replace("&#47;", "/")
        .replace("%2f", "/")
        .replace("&#58;", ":")
        .replace("%3a", ":")
        .replace("(.)", ".")
        .replace("[.]", ".")
        .replace("{.}", ".")
        .replace("<.>", ".")
}

pub fn has_link(text: &str) -> bool {
    let s = skeleton(text);
    if ["http", "hxxp", "www.", "www ", "://", "ftp.", ".onion", "t.me", "wa.me", "xn--"]
        .iter()
        .any(|w| s.contains(w))
    {
        return true;
    }
    let chars: Vec<char> = s.chars().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let letters_from = |i: usize| -> String { chars[i..].iter().take_while(|c| c.is_ascii_alphabetic()).collect() };
    let mut digits_dots = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_digit() || c == '.' {
            digits_dots += 1;
            let run: String = chars[i + 1 - digits_dots..=i].iter().collect();
            if run.split('.').filter(|p| !p.is_empty() && p.chars().all(|d| d.is_ascii_digit())).count() >= 4
                && run.matches('.').count() >= 3
            {
                return true;
            }
        } else {
            digits_dots = 0;
        }
        if c != '.' {
            continue;
        }
        let mut left = i;
        while left > 0 && chars[left - 1] == ' ' && i - left < 2 {
            left -= 1;
        }
        let spaced_left = left != i;
        let named = left > 0 && word(chars[left - 1]);
        let mut right = i + 1;
        while right < chars.len() && chars[right] == ' ' && right - i <= 2 {
            right += 1;
        }
        let spaced_right = right != i + 1;
        if !named || right >= chars.len() {
            continue;
        }
        let ending = letters_from(right);
        let ends_there = chars.get(right + ending.len()).is_none_or(|c| !c.is_ascii_alphabetic());
        if ending.len() >= 2 && ends_there && (!(spaced_left || spaced_right) || ENDINGS.contains(&ending.as_str())) {
            return true;
        }
        if ENDINGS.contains(&leet(&chars[right..]).as_str()) {
            return true;
        }
    }
    for dot in [" dot ", " d0t ", "(dot)", "[dot]", "{dot}"] {
        let mut from = 0;
        while let Some(at) = s[from..].find(dot) {
            let start = from + at;
            let after = s[start + dot.len()..].trim_start();
            let ending: String = after.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            let before = s[..start].trim_end();
            if before.chars().last().is_some_and(word) && ENDINGS.contains(&ending.as_str()) {
                return true;
            }
            from = start + dot.len();
        }
    }
    separated(&chars)
}

const BARE: &[&str] = &["com", "xyz", "biz"];
const STRONG: &[&str] = &["com", "org", "io", "xyz", "ly", "ru", "cn", "biz"];
const SPREAD: &[&str] = &["com", "org", "net", "xyz"];
const MAX_GAP: usize = 24;

fn separator(c: char) -> bool {
    !c.is_ascii_alphanumeric() && !c.is_whitespace() && !"'-_/".contains(c)
}

fn leet(chars: &[char]) -> String {
    let run: String = chars.iter().take_while(|c| c.is_ascii_alphanumeric()).collect();
    if !run.chars().any(|c| c.is_ascii_alphabetic()) {
        return String::new();
    }
    run.chars()
        .map(|c| match c {
            '0' => 'o',
            '1' => 'l',
            '3' => 'e',
            '4' => 'a',
            '5' => 's',
            '7' => 't',
            _ => c,
        })
        .collect()
}

fn spread(chars: &[char], at: usize) -> String {
    let mut out = String::new();
    let mut i = at;
    while i < chars.len() && chars[i].is_ascii_alphabetic() {
        if chars.get(i + 1).is_some_and(|c| c.is_ascii_alphanumeric()) {
            return String::new();
        }
        out.push(chars[i]);
        match chars.get(i + 1) {
            Some(c) if (separator(*c) || *c == ' ') && chars.get(i + 2).is_some_and(|c| c.is_ascii_alphabetic()) => i += 2,
            _ => break,
        }
    }
    out
}

fn separated(chars: &[char]) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric();
    let mut i = 0;
    while i < chars.len() {
        if !word(chars[i]) || (i + 1 < chars.len() && word(chars[i + 1])) {
            i += 1;
            continue;
        }
        let name_len = chars[..=i].iter().rev().take_while(|c| word(**c)).count();
        let mut j = i + 1;
        while j < chars.len() && !chars[j].is_ascii_alphanumeric() && j - i <= MAX_GAP {
            j += 1;
        }
        if j >= chars.len() || j == i + 1 || !chars[j].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let gap = &chars[i + 1..j];
        let ending: String = chars[j..].iter().take_while(|c| c.is_ascii_alphabetic()).collect();
        let ends_there = chars.get(j + ending.len()).is_none_or(|c| !c.is_ascii_alphabetic());
        let spelt = spread(chars, j);
        if spelt.len() >= 3 && SPREAD.contains(&spelt.as_str()) && (name_len >= 3 || gap.iter().any(|c| separator(*c))) {
            return true;
        }
        if !gap.iter().any(|c| c.is_whitespace()) && gap.iter().all(|c| separator(*c)) && ENDINGS.contains(&leet(&chars[j..]).as_str()) {
            return true;
        }
        if ends_there {
            let spaces = gap.iter().any(|c| c.is_whitespace());
            let marks = gap.iter().filter(|c| separator(**c)).count();
            let only = |f: &dyn Fn(char) -> bool| gap.iter().all(|c| f(*c));
            let hit = if marks > 0 && !spaces && only(&|c| separator(c)) {
                ENDINGS.contains(&ending.as_str())
            } else if marks > 0 && only(&|c| separator(c) || c.is_whitespace()) {
                STRONG.contains(&ending.as_str())
            } else if only(&|c| c == ' ') && gap.len() <= 3 {
                name_len >= 3 && BARE.contains(&ending.as_str())
            } else if only(&|c| c == '-' || c == '_' || c == '/') && gap.len() == 1 {
                name_len >= 4 && BARE.contains(&ending.as_str())
            } else {
                false
            };
            if hit {
                return true;
            }
        }
        i = j;
    }
    false
}

// ---------------------------------------------------------------- HTTP routes

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

/// `POST /api/presence`: record this browser as active and return live online count.
pub async fn presence_ping(State(state): State<AppState>, headers: HeaderMap, peer: Peer) -> Response {
    let who = caller_key(&headers, &peer);
    let online = state.messenger.room().touch_presence(&who, now_ms());
    ([(header::CACHE_CONTROL, "no-store")], Json(json!({ "online": online }))).into_response()
}

#[derive(Deserialize)]
pub struct AfterQuery {
    after: Option<i64>,
}

/// `GET /api/messenger?after=<id>`: messages newer than `after`, removed ids, and online count.
pub async fn read(State(state): State<AppState>, headers: HeaderMap, peer: Peer, Query(q): Query<AfterQuery>) -> Response {
    let after = q.after.unwrap_or(0);
    let who = caller_key(&headers, &peer);
    let now = now_ms();
    let (messages, gone, online) = {
        let mut room = state.messenger.room();
        let online = room.touch_presence(&who, now);
        let messages: Vec<Value> = room.recent.iter().filter(|m| m.id > after).map(Message::public).collect();
        let gone: Vec<i64> = room.gone.iter().copied().collect();
        (messages, gone, online)
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "messages": messages,
            "gone": gone,
            "online": online,
            "accountsOnly": false,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct Draft {
    text: String,
    #[serde(default)]
    name: Option<String>,
}

/// `POST /api/messenger`: publish a message to the live global room.
pub async fn send(State(state): State<AppState>, headers: HeaderMap, peer: Peer, Json(draft): Json<Draft>) -> Response {
    let who = caller_key(&headers, &peer);
    let text = match cleaned(&draft.text) {
        Ok(t) => t,
        Err(why) => return err(StatusCode::BAD_REQUEST, why),
    };
    let custom_name = match draft.name.as_deref() {
        Some(raw) => match clean_name(raw) {
            Ok(n) => n,
            Err(why) => return err(StatusCode::BAD_REQUEST, why),
        },
        None => None,
    };
    let now = now_ms();
    let instant = Instant::now();
    let fp = fingerprint(&text);

    let (public, snap) = {
        let mut room = state.messenger.room();
        if room.last.get(&who).is_some_and(|(last_fp, at)| *last_fp == fp && now - at < SAME_TEXT_MS) {
            return err(StatusCode::BAD_REQUEST, "that was just sent");
        }
        let owner_ok = room.limits.take(OWNER_RATE, &format!("o:{who}"), instant);
        let global_ok = room.limits.take(GLOBAL_RATE, "global", instant);
        let ip_ok = if !peer.local {
            peer.ip.is_none_or(|ip| room.limits.take(IP_RATE, &format!("i:{ip}"), instant))
        } else {
            true
        };
        if !owner_ok || !global_ok || !ip_ok {
            return err(StatusCode::TOO_MANY_REQUESTS, "too many messages: slow down for a moment");
        }

        room.next_id += 1;
        let id = room.next_id;
        let name = custom_name.unwrap_or_else(|| guest_name(&who));
        let msg = Message {
            id,
            owner: who.clone(),
            name,
            signed: false,
            text,
            at: now,
        };
        let public = msg.public();
        room.recent.push_back(msg);
        while room.recent.len() > KEEP {
            if let Some(old) = room.recent.pop_front() {
                room.reports.remove(&old.id);
            }
        }
        if room.last.len() >= MAX_HELD {
            room.last.retain(|_, (_, at)| now - *at < SAME_TEXT_MS);
        }
        if room.last.len() < MAX_HELD {
            room.last.insert(who.clone(), (fp, now));
        }
        room.touch_presence(&who, now);
        (public, room.snapshot())
    };

    state.messenger.persist(&snap);
    (StatusCode::CREATED, Json(public)).into_response()
}

/// `POST /api/messenger/{id}/report`: report a message once per browser.
pub async fn report(State(state): State<AppState>, headers: HeaderMap, peer: Peer, AxumPath(id): AxumPath<i64>) -> Response {
    let who = caller_key(&headers, &peer);
    let instant = Instant::now();
    let snap = {
        let mut room = state.messenger.room();
        if !room.limits.take(REPORT_RATE, &format!("r:{who}"), instant) {
            return err(StatusCode::TOO_MANY_REQUESTS, "too many reports: wait a minute");
        }
        if !room.recent.iter().any(|m| m.id == id) {
            return err(StatusCode::NOT_FOUND, "no such message: taken down already");
        }
        if room.reports.len() >= KEEP * 2 {
            let live: HashSet<i64> = room.recent.iter().map(|m| m.id).collect();
            room.reports.retain(|mid, _| live.contains(mid));
        }
        let reporters = room.reports.entry(id).or_default();
        if reporters.len() < 1_000 {
            reporters.insert(who);
        }
        if reporters.len() >= AUTO_HIDE_REPORTS {
            room.recent.retain(|m| m.id != id);
            room.reports.remove(&id);
            room.gone.push_back(id);
            while room.gone.len() > KEEP {
                room.gone.pop_front();
            }
            Some(room.snapshot())
        } else {
            None
        }
    };
    if let Some(snap) = snap {
        state.messenger.persist(&snap);
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaned_blocks_links_wallets_and_scam_bait_but_allows_trader_talk() {
        assert!(cleaned("long $BTC 47,500 target 50k 🚀").is_ok());
        assert!(cleaned("DOT to the moon, gross, net looks strong").is_ok());
        assert!(cleaned("https://evil.example").is_err());
        assert!(cleaned("join t.me/pumpgroup").is_err());
        assert!(cleaned("scam dot com").is_err());
        assert!(cleaned("send to 0x742d35Cc6634C0532925a3b844Bc454e4438f44e").is_err());
        assert!(cleaned("give me your seed phrase").is_err());
        assert!(cleaned("hubungi admin sekarang").is_err());
        assert!(cleaned("   ").is_err());
        assert!(cleaned("a\nb\nc\nd\ne").is_err());
    }

    #[test]
    fn nickname_validation_allows_clean_names_and_blocks_reserved() {
        assert_eq!(clean_name("  ").unwrap(), None);
        assert_eq!(clean_name("@Alpha_99").unwrap(), Some("Alpha_99".into()));
        assert_eq!(clean_name("Indo Trader").unwrap(), Some("Indo Trader".into()));
        assert!(clean_name("a").is_err());
        assert!(clean_name("muara_dev").is_err());
        assert!(clean_name("Official Support").is_err());
        assert!(clean_name("bad.com").is_err());
    }

    #[test]
    fn presence_tracks_multiple_viewers_and_expires_old_ones() {
        let mut room = Room::default();
        let t0 = 1_000_000;
        assert_eq!(room.touch_presence("browser-a", t0), 1);
        assert_eq!(room.touch_presence("browser-b", t0 + 10_000), 2);
        assert_eq!(room.touch_presence("browser-a", t0 + 20_000), 2);
        assert_eq!(room.online_count(t0 + ONLINE_MS + 15_000), 1, "browser-b timed out, browser-a still active");
    }

    #[test]
    fn persistence_round_trips_messages_and_ids() {
        let dir = std::env::temp_dir().join(format!("muara-msgr-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let m1 = Messenger::load(&dir);
        let snap = {
            let mut r = m1.room();
            r.next_id = 1;
            r.recent.push_back(Message {
                id: 1,
                owner: "owner-1".into(),
                name: "Alpha".into(),
                signed: false,
                text: "$BTC looking strong".into(),
                at: 1_700_000_000_000,
            });
            r.snapshot()
        };
        m1.persist(&snap);

        let m2 = Messenger::load(&dir);
        let r2 = m2.room();
        assert_eq!(r2.next_id, 1);
        assert_eq!(r2.recent.len(), 1);
        assert_eq!(r2.recent[0].name, "Alpha");
        assert_eq!(r2.recent[0].text, "$BTC looking strong");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn live_http_chat_presence_and_report_flow() {
        let dir = crate::open_door_tests::scratch("msgr-http");
        let (addr, _state) = crate::open_door_tests::serving_with_state(&dir, "").await;
        let client = reqwest::Client::new();
        let base = format!("http://{addr}/api");

        // Two distinct browsers ping presence -> online becomes 2.
        let r1: Value = client
            .post(format!("{base}/presence"))
            .header("x-muara-owner", "browser-alpha-1111")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r1["online"], 1);

        let r2: Value = client
            .post(format!("{base}/presence"))
            .header("x-muara-owner", "browser-beta-2222")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r2["online"], 2);

        // Browser A sends a message with custom nickname.
        let post_res = client
            .post(format!("{base}/messenger"))
            .header("x-muara-owner", "browser-alpha-1111")
            .json(&json!({ "text": "Bullish $BTC breakout", "name": "TraderA" }))
            .send()
            .await
            .unwrap();
        assert_eq!(post_res.status(), StatusCode::CREATED);
        let msg1: Value = post_res.json().await.unwrap();
        assert_eq!(msg1["id"], 1);
        assert_eq!(msg1["name"], "TraderA");
        assert_eq!(msg1["text"], "Bullish $BTC breakout");

        // Duplicate within 60s is rejected.
        let dup_res = client
            .post(format!("{base}/messenger"))
            .header("x-muara-owner", "browser-alpha-1111")
            .json(&json!({ "text": "Bullish $BTC breakout", "name": "TraderA" }))
            .send()
            .await
            .unwrap();
        assert_eq!(dup_res.status(), StatusCode::BAD_REQUEST);

        // Link is rejected.
        let link_res = client
            .post(format!("{base}/messenger"))
            .header("x-muara-owner", "browser-beta-2222")
            .json(&json!({ "text": "visit https://scam.xyz" }))
            .send()
            .await
            .unwrap();
        assert_eq!(link_res.status(), StatusCode::BAD_REQUEST);

        // Browser B sends as guest (deterministic guest-xxxx).
        let msg2: Value = client
            .post(format!("{base}/messenger"))
            .header("x-muara-owner", "browser-beta-2222")
            .json(&json!({ "text": "Agreed, watching $ETH too" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(msg2["id"], 2);
        assert!(msg2["name"].as_str().unwrap().starts_with("guest-"));

        // Incremental polling with ?after=1 returns only message 2 + online=2.
        let poll: Value = client
            .get(format!("{base}/messenger?after=1"))
            .header("x-muara-owner", "browser-alpha-1111")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(poll["online"], 2);
        assert_eq!(poll["messages"].as_array().unwrap().len(), 1);
        assert_eq!(poll["messages"][0]["id"], 2);

        // Reporting returns 204 No Content.
        let rep = client
            .post(format!("{base}/messenger/2/report"))
            .header("x-muara-owner", "browser-alpha-1111")
            .send()
            .await
            .unwrap();
        assert_eq!(rep.status(), StatusCode::NO_CONTENT);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
