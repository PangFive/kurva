# Recorder + Admin — contract

Boss decision (rule 10): the server records only what an admin ticks in
Settings → Admin. Everything else stays browser-live with feed history only.

This file is the agreed contract between the server work (Rust, `bins/local-server`)
and the web work (`web/src`). Neither side renames anything here without telling the
other.

## Kinds

| kind | what is stored | who feeds it | consumer |
| --- | --- | --- | --- |
| `book` | order-book columns, `muara-codec/src/heat.rs` (256 rows, `quantize`d sizes) | Binance or Bybit book stream, venue picked per pair | depth heatmap |
| `trades` | per-minute rows, `muara-codec/src/minutes.rs` — footprint | public trade stream of the pair's venue | footprint |
| `orders` | large orders, `muara-codec/src/orders.rs` — bubbles | same trade stream, aggregated by `big_traders::Aggregator`, floor per pair | order bubbles |

`floor` (USD) only applies to `orders`; default `10000`.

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
* One file per kind per UTC day. The open day's file is written continuously and is
  readable while it grows.
* Every `.tdc.gz` is a gzip of the codec bytes (same shape the browser already
  inflates with `DecompressionStream`).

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
      "retention": "1w"
    }
  ],
  "retention": "1w"
}
```

* `retention` at the top is the default for every pair and kind; a pair may override.
  Omitted, it is `1w`.
* Allowed retention: `1d`, `1w`, `2w`, `1m` (1, 7, 14, 30 days). Anything else is
  rejected with 400.
* `bookVenue` is a recordable venue id (`binance-spot`, `binance-perp`, `bybit-spot`,
  `bybit-perp`), defaults to `venue`. A `book` kind on a pair whose `bookVenue` is not
  one of those four is rejected with 400.
* Saving a config with `kinds: []` stops that pair without deleting its files.

## Admin API

Guard: `MUARA_ADMIN_PASSWORD` env. When it is empty the whole `/api/admin` subtree
answers `503 {"error":"admin password not set"}` and nothing records. Login returns
an HttpOnly `SameSite=Strict` cookie `muara_admin` (32 random bytes, hex) valid for
12 h; the token lives in memory only, so a server restart logs admins out. All
mutating routes require the cookie; `GET /api/admin/session` does not.

    GET  /api/admin/session        -> {"locked": bool, "configured": bool}
    POST /api/admin/login          {"password": "…"} -> {"ok": true} + Set-Cookie
                                   wrong password -> 401 {"error":"wrong password"}
                                   after 5 bad tries from one IP in 10 min -> 429
    POST /api/admin/logout         -> {"ok": true}, clears the cookie

    GET  /api/admin/recorder       -> {
        "config": <config above>,
        "pairs": [ { "venue","symbol","kinds","bookVenue","floor","retention",
                     "recording": bool,        # a stream is attached right now
                     "paused": bool,           # stopped by the disk cap
                     "lastWrite": 1700000000000,   # ms, null when never
                     "bytes": 1234567,             # files on disk for this pair
                     "bytesOver": 0,               # bytes this pair loses if the
                                                   # retention in the request is saved
                     "files": 12 } ],
        "disk": { "used": 1234567, "cap": 67108864, "free": 1500000000 }
      }
    PUT  /api/admin/recorder       <config> -> {"ok": true, "config": <saved config>}
                                   starts/stops streams and prunes to the new retention
    POST /api/admin/recorder/preview <config> -> {
        "bytesOver": 4096,                     # everything this config would delete
        "pairs": [ {"venue","symbol","bytesOver"} ],   # only the pairs losing some
        "unticked": ["bybit-perp:ETHUSDT"]     # pairs this config no longer records
      }
                                   nothing is changed; for the warning before a save
    POST /api/admin/recorder/prune -> {"ok": true, "removed": 3, "bytes": 4096}
                                   deletes every file older than its retention now

The page reads the venue list from `/api/catalog` (the one it already holds), so
`GET /api/admin/recorder` carries no `venues` of its own.

Plain-language errors, always `{"error": "…"}` with 400/401/429/503.

## Read API (web, no admin needed)

    GET /data/rec/<venue>/<SYMBOL>/<kind>/<YYYY-MM-DD>.tdc.gz   -> gzip bytes
    GET /data/rec/<venue>/<SYMBOL>/index.json                   -> {
        "venue": "binance-perp", "symbol": "BTCUSDT",
        "kinds": { "book": {"days": ["2026-12-09","2026-12-10"], "bytes": 1234}, … },
        "floor": 10000, "retention": "1w"
    }

The existing `/data/<venue>/<SYMBOL>/manifest.json` and `.tdc.gz` (candle history)
keep working exactly as they do today. `/data/rec/…` is the same whitelist rule:
venue, SYMBOL, a known kind, a `YYYY-MM-DD` name, nothing else. `/api/admin/*` never
appears under `/data`.

## Retention janitor

* Runs every 10 minutes and once at startup, and on every `PUT`/`prune`.
* Deletes whole day files older than the pair's retention. A day is deleted once
  its date is before `today - retention + 1`. Today's file is never deleted.
* Adds up `data/rec` and stops the disk-using streams (`book`, `trades`, `orders`)
  when the total is over `MUARA_RECORD_MAX_BYTES` (default 67108864, 64 MB), then
  resumes when it drops below 80 % of that. `GET /api/admin/recorder` reports
  `disk.cap` and `disk.used`, and a `paused` flag per pair.

## What the web does with it

* Settings → Account → Admin: password field → unlock; then the dashboard.
* Dashboard per pair: venue + symbol picker (from `/api/catalog`, the symbol search
  the chart uses), tick boxes for the three kinds, book venue when `book` is ticked,
  `floor` input for `orders`, retention select, size on disk, last write, a
  running/stopped dot.
* A default retention selector, and a "prune now" button.
* A summary row: total bytes, cap, free disk.
* Warn before saving: `POST /api/admin/recorder/preview` with the config about to be
  saved answers the bytes that would be deleted and the pairs left unticked; the page
  asks before saving when either is not empty.
* No admin data in IndexedDB, no password stored anywhere in the browser.
