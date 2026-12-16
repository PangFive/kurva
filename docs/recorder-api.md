# Recorder + Admin — contract

Boss decision (rule 10): the server records only what an admin ticks in
Settings → Admin. Everything else stays browser-live with feed history only.

This file is the agreed contract between the server work (Rust, `bins/local-server`)
and the web work (`web/src`). Neither side renames anything here without telling the
other.

## Kinds

| kind | what is stored | who feeds it | consumer |
| --- | --- | --- | --- |
| `book` | order-book columns, `muara-codec/src/heat.rs` (256 rows, `quantize`d sizes) | Binance (`depth@100ms` + 1000-level REST snapshot) or Bybit (`orderbook.1000`), venue picked per pair | depth heatmap |
| `trades` | RAW trade prints, `muara-codec/src/rawtrades.rs` (time ms, price, qty, side, trade id, aggregated flag) | public trade stream of the pair's venue (see below) | footprint & bubble derivation |
| `orders` | large taker orders, `muara-codec/src/orders.rs` — bubbles | same trade stream, aggregated by `big_traders::Aggregator`, floor per pair | order bubbles |

`floor` (USD) only applies to `orders`; default `10000`.

Trade granularity per venue:

| venue | stream | one record is | `aggregated` flag |
| --- | --- | --- | --- |
| `binance-spot` | `<symbol>@trade` | every print, with its trade id (`t`) | off |
| `binance-perp` | `<symbol>@aggTrade` (the only public trade stream of USD-M futures) | one aggregate: fills of one taker order at one price, with its aggregate id (`a`) | **on** |
| `bybit-spot`, `bybit-perp` | `publicTrade.<SYMBOL>` | every print, with its trade id (`i`) | off |

The flag is bit 2 of each record's `flags` byte.

A Binance book is seeded from the 1000-level REST snapshot. Without it nothing is
sampled: the socket is redialled with backoff (1 s doubling to 60 s). A sequence
gap refetches the snapshot once; if that fails or does not close the gap, the
stream reconnects with the same backoff. A Bybit `{"success":false,…}` reply or
60 s (4 × 15 s) without any book update also triggers a reconnect with backoff
and reports the error on the pair's admin status (`error`).

## Storage

    data/rec/config.json                       admin config (no secrets)
    data/rec/<venue>/<SYMBOL>/book/<YYYY-MM-DD>.tdc.gz
    data/rec/<venue>/<SYMBOL>/trades/<YYYY-MM-DD>.tdc.gz
    data/rec/<venue>/<SYMBOL>/orders/<YYYY-MM-DD>.tdc.gz

* `<venue>` is the catalogue's own id for the market, with its market type:
  `binance-perp`, `binance-spot`, `bybit-perp`, `bybit-spot`. The same id `/api/catalog`
  lists it under, so a pair is `binance-perp:BTCUSDT`.
* Only Binance's and Bybit's streams exist so far (spot and perpetuals): a pair's
  `trades`/`orders` on any other venue is refused when the config is saved, and a
  `book` from any other venue likewise. The page says so before saving.
* `<SYMBOL>` is the venue's own market id, upper-cased (`BTCUSDT`).
* One file per kind per UTC day. Each flush appends a self-contained gzip member
  holding a framed `MREC` v2 block (`muara-codec/src/recfile.rs`, `pack_block` /
  `unpack_blocks`), so files grow crash-safely without rewriting the day or holding
  the whole day in RAM, and browsers can inflate the whole file with
  `DecompressionStream('gzip')` and decode every block in one pass.
* A day file in the older version 1 format is renamed to `<YYYY-MM-DD>.v1.tdc.gz`
  before the first block is appended for that day. It is counted and pruned like
  any day file, but `index.json` does not list it and the read API does not serve it.
* A write that fails partway cuts the file back to its previous length. A tail
  left by a crash is cut the next time the file is opened.
* While writes fail, each pair holds at most 20 000 raw trades, 20 000 orders and
  900 book columns; the oldest are dropped and counted (`dropped` in the admin status),
  along with any buffered records discarded on pause or encoding error.
* On Ctrl-C or SIGTERM the server stops taking requests, stops every stream and
  writes what it holds, within 9 s.

## Config

```json
{
  "pairs": [
    {
      "venue": "binance-perp",
      "symbol": "BTCUSDT",
      "kinds": ["book", "trades", "orders"],
      "bookVenue": "bybit-perp",
      "floor": 10000,
      "retention": "1w",
      "kindRetention": {
        "book": "1d",
        "trades": "1w",
        "orders": "1m"
      }
    }
  ],
  "retention": "1w",
  "kindRetention": {
    "book": "1d"
  }
}
```

* `retention` at the top is the default for every pair and kind. Omitted, it is `1w`.
* `kindRetention` is optional at both top level and per pair, with optional keys
  `book`, `trades`, `orders`. Precedence from most specific to fallback:
  `pair.kindRetention[kind]` → `pair.retention` → `config.kindRetention[kind]` → `config.retention`.
* Unlisted folders on disk (pairs removed from `pairs`) are pruned using
  `config.kindRetention[kind]` → `config.retention`.
* Allowed retention: `1d`, `1w`, `2w`, `1m` (1, 7, 14, 30 days). Anything else is
  rejected with 400.
* `bookVenue` is a recordable venue id (`binance-spot`, `binance-perp`, `bybit-spot`,
  `bybit-perp`), defaults to `venue`. A `book` kind on a pair whose `bookVenue` is not
  one of those four is rejected with 400.
* Saving a config with `kinds: []` stops that pair (flushing buffered data first)
  without deleting its files.
* `config.json` is written to a temp file, synced and renamed. If it exists but
  cannot be read, parsed or accepted, nothing is recorded **and nothing is pruned**
  until a config is saved; the admin status says why in `configError`.

## Admin API

Guard: `MUARA_ADMIN_PASSWORD` env (with an internal auth seam for future Google
sign-in). When it is empty the whole `/api/admin` subtree answers
`503 {"error":"admin password not set"}` and nothing records (even if a saved
`config.json` exists on disk). Login checks the password in constant time and
returns an `HttpOnly; SameSite=Strict` cookie `muara_admin` (32 random bytes, hex,
with `; Secure` over HTTPS) valid for 12 h; the token lives in memory only, so a
server restart logs admins out. `/api/admin/*` responses never carry
`Access-Control-Allow-Origin: *` and carry `Cache-Control: no-store`.

Rate limiting on `POST /api/admin/login`:
* Client IP is taken from `cf-connecting-ip` only when the TCP peer is loopback
  (cloudflared on-device), else the TCP socket peer address. `X-Forwarded-For` is
  ignored.
* 5 failed attempts per IP in 10 minutes → `429`.
* 20 failed attempts globally across all IPs in 10 minutes → `429`.
* A loopback peer **without** a `cf-connecting-ip` header (a shell or SSH-forwarded
  admin on the device) is left out of the global count, both ways; its per-IP limit stays.
* The limit check, the password comparison and the count happen under one lock.

All mutating routes require the cookie; `GET /api/admin/session` does not.

    GET  /api/admin/session        -> {"locked": bool, "configured": bool}
    POST /api/admin/login          {"password": "…"} -> {"ok": true} + Set-Cookie
                                   wrong password -> 401 {"error":"wrong password"}
                                   after 5 bad tries per IP or 20 globally in 10 min -> 429
    POST /api/admin/logout         -> {"ok": true}, clears the cookie

    GET  /api/admin/recorder       -> {
        "config": <config above>,
        "configError": null,          # or why config.json is not in use
        "pairs": [ { "venue","symbol","kinds","bookVenue","floor","retention",
                     "kindRetention": { "book":"1d","trades":"1w","orders":"1m" },
                     "recording": bool,        # a stream is attached right now
                     "paused": bool,           # stopped by the disk cap or free-space floor
                     "lastWrite": 1700000000000,   # ms, null when never
                     "bytes": 1234567,             # files on disk for this pair
                     "kindBytes": { "book": 1000, "trades": 2000, "orders": 300 },
                     "bytesOver": 0,               # bytes this pair loses if the
                                                   # retention in the request is saved
                     "files": 12,
                     "dropped": 0,                 # records lost since boot (failed writes / pause / encode)
                     "error": null } ],            # active stream error, or null when healthy
        "unlisted": [ { "venue","symbol","bytes","kindBytes","bytesOver","files","lastWrite" } ],
        "disk": { "used": 1234567, "cap": 4294967296, "free": 1500000000 }
      }
    PUT  /api/admin/recorder       <config> -> {"ok": true, "config": <saved config>}
                                   starts/stops streams and prunes to the new retention
    POST /api/admin/recorder/preview <config> -> {
        "bytesOver": 4096,                     # everything this config would delete (configured + unlisted)
        "pairs": [ {"venue","symbol","bytesOver"} ],   # every pair/unlisted folder losing bytes
        "unticked": ["bybit-perp/ETHUSDT"],    # pairs this config no longer lists
        "unlisted": [ { "venue","symbol","bytes","kindBytes","bytesOver","files","lastWrite" } ]
      }
                                   nothing is changed; for the warning before a save
    POST /api/admin/recorder/prune -> {"ok": true, "removed": 3, "bytes": 4096}
                                   deletes every file older than its retention now (all folders under data/rec)

The page reads the venue list from `/api/catalog` (the one it already holds), so
`GET /api/admin/recorder` carries no `venues` of its own.

Plain-language errors, always `{"error": "…"}` with 400/401/429/500/503.

## Read API (web, no admin needed)

    GET /data/rec/<venue>/<SYMBOL>/<kind>/<YYYY-MM-DD>.tdc.gz   -> gzip bytes
    GET /data/rec/<venue>/<SYMBOL>/index.json                   -> {
        "venue": "binance-perp", "symbol": "BTCUSDT",
        "kinds": { "book": {"days": ["2026-12-09","2026-12-10"], "bytes": 1234}, … }
    }

Public `index.json` reports only on-disk days and byte sizes (no admin `floor` or
`retention`). The existing `/data/<venue>/<SYMBOL>/manifest.json` and `.tdc.gz`
(candle history) keep working exactly as they do today. `/data/rec/…` is the same
whitelist rule: venue, SYMBOL (no `.` prefix or `..`), a known kind, a `YYYY-MM-DD`
name, nothing else. `/api/admin/*` never appears under `/data`.

## Recorded order flow and large trades (web, no admin needed)

Both routes only read `data/rec`; nothing is recorded by asking. They answer the
exact venue and symbol asked (never another venue's or contract's), for
`binance-spot`, `binance-perp`, `bybit-spot` and `bybit-perp`. A pair or a span
with no recorded day is `404 {"ok": false, "reason": "not recorded"}`. Days in
the `.v1` format are not read. Times are ms (seconds are accepted). The page
learns whether a pair is recorded from its `index.json`.

    GET /api/recorded/orderflow?market=<venue>:<SYMBOL>&interval=<1m..1d>&from=&to=&step=

The `trades` days folded into bars, in the rows of `/api/feeds/orderflow`:

    { "ok": true, "source": "recorded", "instrument": "recorded",
      "intervalMs": 60000, "step": 5.0, "oldest": <ms|null>, "at": <ms>,
      "from": <ms>, "next": <ms|null>, "end": bool,
      "partial": [<bar ms>, …],
      "bars": [ { "t": <bar ms>, "levels": [[lo, hi, buy, sell, buyUsd, sellUsd, buyCnt, sellCnt], …] } ] }

* A row is `[k × step, (k + 1) × step)`. The page sends the feed's own row width
  as `step`; without it one is taken from the price (about 0.01 %, on the 1-2-5
  ladder, no finer than the market's decimals).
* Intervals: `1m 3m 5m 15m 30m 1h 2h 4h 6h 12h 1d`; any other is `400`.
* `partial` lists the bars the recording may not hold whole: the stream was not
  running before the bar's open, not yet at its close (the newest minute is
  still in the recorder's buffer), or broke in it. A break is a jump in Binance's
  trade ids; Bybit's ids do not count up, so there it is 10 s without a print.
* A page is the newest 1000 bars of the span at the most, from five day files at
  the most, and 200 000 rows. `next` is the `to` of the page before it.

    GET /api/recorded/large-trades?market=<venue>:<SYMBOL>&from=&to=&min=<usd>&minQty=<coins>

The `orders` days (a day with none: its raw prints joined per taker order, over
the pair's floor, $10 000 for a pair no longer listed), in the rows of
`/api/feeds/large-trades`:

    { "ok": true, "source": "recorded", "instrument": "recorded",
      "from": <ms>, "next": <ms|null>, "covered": [[a, b], …],
      "list": [ { "id", "turnoverTime", "price", "baseVol", "volUsd", "side", "turnoverNumber" }, … ] }

* `side` 2 is a buy. `id` is below zero, so it never meets one of the feed's.
* `from` / `to` unset: the last day up to now.
* A page is the newest 2000 rows at the most (sent oldest first), from five day
  files at the most. `next` is the `to` of the page before it; rows of its
  millisecond may come twice, with the same id.
* `covered` is where the records run with no quiet longer than 2 minutes: the
  page takes the feed's trades only outside it.

## Book history (web, no admin needed)

    GET /api/book-history?market=<venue>:<SYMBOL>&interval=<1m..1d>&end=<ms|s>&limit=<n>&unit=<coin|usd>&mids=1

The recorded `book` days of a pair, folded into the chart's interval, in the same
bytes as `/api/feeds/liquidity-heatmap?format=bin`: little-endian float64s, the
row step first, then each column as its time (ms, the bucket's open), its count
of levels, its book mid when `mids=1`, and that many price, value pairs (oldest
column first).

* A column is the book at the last 2 s sample inside its interval. Intervals not
  in `1m 3m 5m 15m 30m 1h 2h 4h 6h 12h 1d` (1w among them) are read as `1h`, as
  the feed history does.
* The page holds the recorded columns among the `limit` buckets (2–900, default
  240) ending with the one `end` is in (unset: the one still filling). A bucket
  not recorded is left out; before the recording the answer is the step alone, 0.
* When days in one page were recorded with different steps, all are put onto the
  widest.
* A level's price is its row's lower edge; `unit=usd` is the size times it.
* The mid is within its row: the recording keeps no exact one.
* Headers: `x-book-interval-ms`; `x-book-open` (the bucket still filling, ms);
  `x-book-full` (`1`: every bucket asked for is here and closed). Data on disk
  lags the live book by up to the 60 s flush.
* A pair with no book day on disk, or a market that is not a recordable
  `venue:SYMBOL`, answers `404 {"ok": false, "reason": "…"}`. A pair unticked
  since is served as long as its files are kept.
* At most 32 day files are read for a page, two pages at a time.

The page asks it only for a `single`-source heatmap on a recordable venue: its
columns stand in place of the feed's for the same bucket, the feed fills the rest
and the older pages, and `bookMeta().source` says `own`, `own+feed` or `feed`.

## Retention janitor & disk cap

* Runs every 10 minutes, once at startup, and on every `PUT`/`prune`.
* Walks every `<venue>/<SYMBOL>` folder under `data/rec` (including removed/unlisted
  pairs) and deletes whole day files older than that kind's effective retention. A
  day is deleted once its date is before `today - retention + 1`. Today's file is
  never deleted.
* Tracks bytes written live on every flush and pauses active streams mid-stream
  (within one flush) when `used >= MUARA_RECORD_MAX_BYTES` (default 4294967296, 4 GB)
  OR free volume space drops below 512 MB. Resumes with hysteresis once `used` drops
  below 80 % of cap and free space recovers above 640 MB. `GET /api/admin/recorder`
  reports `disk.cap`, `disk.used`, `disk.free`, and a `paused` flag per pair.

## What the web does with it

* Settings → Account → Admin: password field → unlock; then the dashboard.
* Dashboard per pair: venue + symbol picker (from `/api/catalog`, the symbol search
  the chart uses), tick boxes for the three kinds, book venue when `book` is ticked,
  `floor` input for `orders`, retention and per-kind retention selects, size on disk
  (and per-kind breakdown), last write, a running/stopped dot, plus any unlisted
  folders still on disk.
* A default retention selector (and optional global per-kind retention), and a
  "prune now" button.
* A summary row: total bytes, cap, free disk.
* Warn before saving: `POST /api/admin/recorder/preview` with the config about to be
  saved answers the bytes that would be deleted and the pairs left unticked; the page
  asks before saving when either is not empty.
* No admin data in IndexedDB, no password stored anywhere in the browser.
