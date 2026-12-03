//! Price alerts, stored per browser id as drawings are. Two watchers report a
//! trigger here: the page, which holds the exchanges' streams already and so
//! fires the moment a chart sees it, and the server's own watcher in
//! `alert_watch`, which fires when no browser is open. The alert's state and
//! the log of what fired live here, so both follow the reader to any tab and
//! survive a reload.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use muara_store::now_ms;
use muara_venues::MarketRef;

use crate::api::{owner, ApiError, ApiResult, AppState};

pub const CONDITIONS: [&str; 5] = ["crossing", "crossing_up", "crossing_down", "greater", "less"];
/// Alerts one browser keeps; TradingView's largest plan allows 800.
pub const MAX_PER_OWNER: i64 = 800;
/// Log entries kept per browser, newest first.
const LOG_KEPT: i64 = 500;
const MAX_MESSAGE: usize = 280;

const COLUMNS: &str = "id, market, condition, price, message, active, created_at, triggered_at, trigger_price, start_price, style";

fn row_json(r: &tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, i64>(0), "market": r.get::<_, String>(1), "condition": r.get::<_, String>(2), "price": r.get::<_, f64>(3),
        "message": r.get::<_, Option<String>>(4), "active": r.get::<_, bool>(5), "createdAt": r.get::<_, i64>(6),
        "triggeredAt": r.get::<_, Option<i64>>(7), "triggerPrice": r.get::<_, Option<f64>>(8), "startPrice": r.get::<_, Option<f64>>(9),
        "style": r.get::<_, Value>(10),
    })
}

fn log_json(r: &tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, i64>(0), "alertId": r.get::<_, Option<i64>>(1), "market": r.get::<_, String>(2), "condition": r.get::<_, String>(3),
        "price": r.get::<_, f64>(4), "message": r.get::<_, Option<String>>(5), "time": r.get::<_, i64>(6), "value": r.get::<_, f64>(7),
        "startPrice": r.get::<_, Option<f64>>(8),
    })
}

#[derive(Debug, PartialEq)]
pub struct AlertInput {
    pub market: String,
    pub condition: String,
    pub price: f64,
    pub message: Option<String>,
    /// What the market cost when the level was set, for which way it was reached.
    pub at_price: Option<f64>,
    /// How its line is drawn (see `style`); empty for the chart's default.
    pub style: Value,
}

/// Which way the price came to the level: `Some(true)` it rose to it, `Some(false)`
/// it fell, `None` when nothing says. The price when the alert was set decides
/// it; without that, the condition does, and a bare crossing says nothing.
pub fn rose(condition: &str, level: f64, start: Option<f64>) -> Option<bool> {
    match start {
        Some(start) if start < level => return Some(true),
        Some(start) if start > level => return Some(false),
        _ => {}
    }
    match condition {
        "greater" | "crossing_up" => Some(true),
        "less" | "crossing_down" => Some(false),
        _ => None,
    }
}

fn price(v: Option<&Value>) -> Result<f64, String> {
    v.and_then(Value::as_f64).filter(|p| p.is_finite() && *p > 0.0).ok_or_else(|| "price must be a positive number".to_string())
}

fn condition(v: Option<&Value>) -> Result<String, String> {
    v.and_then(Value::as_str).filter(|c| CONDITIONS.contains(c)).map(str::to_string).ok_or_else(|| format!("condition must be one of {}", CONDITIONS.join(", ")))
}

fn message(v: Option<&Value>) -> Result<Option<String>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) if s.chars().count() <= MAX_MESSAGE => Ok(Some(s.trim().to_string())),
        _ => Err(format!("message must be text of at most {MAX_MESSAGE} characters")),
    }
}

/// How the alert's line is drawn: `{color?: "#rrggbb[aa]", dash?: "solid" |
/// "dashed" | "dotted", width?: 1–4}`. What is left out is the chart's default,
/// and nothing else is kept.
pub fn style(v: &Value) -> Result<Value, String> {
    let s = v.as_object().ok_or("style must be an object")?;
    let mut out = serde_json::Map::new();
    if let Some(c) = s.get("color").filter(|c| !c.is_null()) {
        let hex = c.as_str().and_then(|c| c.strip_prefix('#')).filter(|h| matches!(h.len(), 6 | 8) && h.bytes().all(|b| b.is_ascii_hexdigit()));
        let hex = hex.ok_or("style.color must be #rrggbb or #rrggbbaa")?;
        out.insert("color".into(), Value::String(format!("#{}", hex.to_ascii_lowercase())));
    }
    if let Some(d) = s.get("dash").filter(|d| !d.is_null()) {
        let dash = d.as_str().filter(|d| matches!(*d, "solid" | "dashed" | "dotted")).ok_or("style.dash must be solid, dashed or dotted")?;
        out.insert("dash".into(), Value::String(dash.into()));
    }
    if let Some(w) = s.get("width").filter(|w| !w.is_null()) {
        let width = w.as_f64().filter(|w| (1.0..=4.0).contains(w)).ok_or("style.width must be from 1 to 4")?;
        out.insert("width".into(), json!(width));
    }
    Ok(Value::Object(out))
}

/// An alert off the wire; the error names the field and becomes the 400.
pub fn parse_body(body: &Value) -> Result<AlertInput, String> {
    let b = body.as_object().ok_or("body must be a JSON object")?;
    let market = b.get("market").and_then(Value::as_str).and_then(MarketRef::parse).ok_or("market must be venue:SYMBOL")?.to_string();
    let at_price = b.get("atPrice").and_then(Value::as_f64).filter(|p| p.is_finite() && *p > 0.0);
    let style = match b.get("style") {
        None | Some(Value::Null) => json!({}),
        Some(s) => style(s)?,
    };
    Ok(AlertInput { market, condition: condition(b.get("condition"))?, price: price(b.get("price"))?, message: message(b.get("message"))?, at_price, style })
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let owner = owner(&headers)?;
    let client = state.pool.get().await?;
    let alerts = client.query(&format!("SELECT {COLUMNS} FROM alert WHERE owner = $1 ORDER BY id DESC"), &[&owner]).await?;
    let log = client
        .query("SELECT id, alert_id, market, condition, price, message, time, value, start_price FROM alert_log WHERE owner = $1 ORDER BY time DESC, id DESC LIMIT $2", &[&owner, &LOG_KEPT])
        .await?;
    Ok(Json(json!({ "alerts": alerts.iter().map(row_json).collect::<Vec<_>>(), "log": log.iter().map(log_json).collect::<Vec<_>>() })))
}

pub async fn create(State(state): State<AppState>, headers: HeaderMap, Json(body): Json<Value>) -> ApiResult<(StatusCode, Json<Value>)> {
    let owner = owner(&headers)?;
    let input = parse_body(&body).map_err(ApiError::bad_request)?;
    let client = state.pool.get().await?;
    let held: i64 = client.query_one("SELECT count(*) FROM alert WHERE owner = $1", &[&owner]).await?.get(0);
    if held >= MAX_PER_OWNER {
        return Err(ApiError::bad_request(format!("a browser may keep at most {MAX_PER_OWNER} alerts; delete some first")));
    }
    let row = client
        .query_one(
            &format!("INSERT INTO alert (owner, market, condition, price, message, created_at, start_price, style) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING {COLUMNS}"),
            &[&owner, &input.market, &input.condition, &input.price, &input.message, &now_ms(), &input.at_price, &input.style],
        )
        .await?;
    Ok((StatusCode::CREATED, Json(json!({ "alert": row_json(&row) }))))
}

/// Stop an alert at the price that met it and write its log line, returning
/// both rows. `None` when it had already stopped: only an active alert fires,
/// so a second watcher reporting the same cross is not a second trigger.
///
/// `approach` is the price before the one that met the level — for an alert
/// made before the price it was set from was kept, that is what says which way
/// the price came, and the log keeps it so the line reads right ever after.
pub async fn record_trigger(
    client: &tokio_postgres::Client,
    owner: &str,
    id: i64,
    value: f64,
    now: i64,
    approach: Option<f64>,
) -> Result<Option<(tokio_postgres::Row, tokio_postgres::Row)>, tokio_postgres::Error> {
    let fired = client
        .query_opt(&format!("UPDATE alert SET active = FALSE, triggered_at = $3, trigger_price = $4 WHERE id = $1 AND owner = $2 AND active RETURNING {COLUMNS}"), &[&id, &owner, &now, &value])
        .await?;
    let Some(fired) = fired else { return Ok(None) };
    let from = fired.get::<_, Option<f64>>(9).or(approach);
    let log = client
        .query_one(
            "INSERT INTO alert_log (owner, alert_id, market, condition, price, message, time, value, start_price) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             RETURNING id, alert_id, market, condition, price, message, time, value, start_price",
            &[&owner, &id, &fired.get::<_, String>(1), &fired.get::<_, String>(2), &fired.get::<_, f64>(3), &fired.get::<_, Option<String>>(4), &now, &value, &from],
        )
        .await?;
    client
        .execute("DELETE FROM alert_log WHERE owner = $1 AND id NOT IN (SELECT id FROM alert_log WHERE owner = $1 ORDER BY time DESC, id DESC LIMIT $2)", &[&owner, &LOG_KEPT])
        .await?;
    Ok(Some((fired, log)))
}

/// Edit, restart or trigger one alert:
/// `{price?, condition?, message?}` edits it (and restarts it, as TradingView does);
/// `{style}` restyles its line and leaves it as it was;
/// `{active: true}` restarts a stopped one; `{triggered: {value}}` records a trigger
/// — the alert stops and the log gains a line.
pub async fn update(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let owner = owner(&headers)?;
    let b = body.as_object().ok_or_else(|| ApiError::bad_request("body must be a JSON object"))?;
    let client = state.pool.get().await?;
    let row = client.query_opt(&format!("SELECT {COLUMNS} FROM alert WHERE id = $1 AND owner = $2"), &[&id, &owner]).await?;
    let row = row.ok_or_else(|| ApiError::not_found(format!("alert {id} not found")))?;

    if let Some(t) = b.get("triggered") {
        let value = t.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| ApiError::bad_request("triggered.value must be the price that fired it"))?;
        // The price before the one that met it, when the page knows it.
        let approach = t.get("from").and_then(Value::as_f64).filter(|p| p.is_finite() && *p > 0.0);
        let now = now_ms();
        let Some((fired, log)) = record_trigger(&client, &owner, id, value, now, approach).await? else {
            return Ok(Json(json!({ "alert": row_json(&row), "log": null })));
        };
        crate::telegram::notify_fired(state.telegram.as_ref(), &owner, &fired, value, now, approach).await;
        return Ok(Json(json!({ "alert": row_json(&fired), "log": log_json(&log) })));
    }

    let new_price = match b.get("price") {
        Some(v) => price(Some(v)).map_err(ApiError::bad_request)?,
        None => row.get(3),
    };
    let new_condition = match b.get("condition") {
        Some(v) => condition(Some(v)).map_err(ApiError::bad_request)?,
        None => row.get(2),
    };
    let new_message = match b.get("message") {
        Some(v) => message(Some(v)).map_err(ApiError::bad_request)?,
        None => row.get(4),
    };
    let new_style = match b.get("style") {
        Some(v) => style(v).map_err(ApiError::bad_request)?,
        None => row.get(10),
    };
    let restart = b.get("active") == Some(&Value::Bool(true)) || b.contains_key("price") || b.contains_key("condition");
    let stop = b.get("active") == Some(&Value::Bool(false));
    let active = if stop { false } else { restart || row.get::<_, bool>(5) };
    // A level moved is a level set afresh: the price it was moved from is the
    // one that says which way it is reached.
    let start = b.get("atPrice").and_then(Value::as_f64).filter(|p| p.is_finite() && *p > 0.0).or_else(|| row.get(9));
    let updated = client
        .query_one(
            &format!(
                "UPDATE alert SET price = $3, condition = $4, message = $5, active = $6, start_price = $8, style = $9,
                        triggered_at = CASE WHEN $7 THEN NULL ELSE triggered_at END,
                        trigger_price = CASE WHEN $7 THEN NULL ELSE trigger_price END
                 WHERE id = $1 AND owner = $2 RETURNING {COLUMNS}"
            ),
            &[&id, &owner, &new_price, &new_condition, &new_message, &active, &restart, &start, &new_style],
        )
        .await?;
    Ok(Json(json!({ "alert": row_json(&updated) })))
}

pub async fn delete_one(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    let owner = owner(&headers)?;
    let client = state.pool.get().await?;
    let n = client.execute("DELETE FROM alert WHERE id = $1 AND owner = $2", &[&id, &owner]).await?;
    if n == 0 {
        return Err(ApiError::not_found(format!("alert {id} not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Which {
    /// `stopped` (the default), `active` or `all`.
    which: Option<String>,
}

/// Deletes many at once: every stopped alert, every active one, or all.
pub async fn clear(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<Which>) -> ApiResult<Json<Value>> {
    let owner = owner(&headers)?;
    let filter = match q.which.as_deref().unwrap_or("stopped") {
        "stopped" => "AND NOT active",
        "active" => "AND active",
        "all" => "",
        other => return Err(ApiError::bad_request(format!("which is stopped, active or all, not '{other}'"))),
    };
    let client = state.pool.get().await?;
    let n = client.execute(&format!("DELETE FROM alert WHERE owner = $1 {filter}"), &[&owner]).await?;
    Ok(Json(json!({ "deleted": n })))
}

/// Restarts every stopped alert.
pub async fn restart_all(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let owner = owner(&headers)?;
    let client = state.pool.get().await?;
    let n = client.execute("UPDATE alert SET active = TRUE, triggered_at = NULL, trigger_price = NULL WHERE owner = $1 AND NOT active", &[&owner]).await?;
    Ok(Json(json!({ "restarted": n })))
}

pub async fn clear_log(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<StatusCode> {
    let owner = owner(&headers)?;
    let client = state.pool.get().await?;
    client.execute("DELETE FROM alert_log WHERE owner = $1", &[&owner]).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_set_above_the_price_rises_to_it_and_one_below_falls() {
        assert_eq!(rose("crossing", 100.0, Some(90.0)), Some(true), "set above and reached");
        assert_eq!(rose("crossing", 100.0, Some(110.0)), Some(false), "set below and reached");
        assert_eq!(rose("crossing", 100.0, None), None, "a bare crossing with nothing to compare");
        assert_eq!(rose("greater", 100.0, None), Some(true), "the condition says it without help");
        assert_eq!(rose("less", 100.0, None), Some(false));
        assert_eq!(rose("less", 100.0, Some(90.0)), Some(true), "the price it was set from wins");
    }

    #[test]
    fn a_style_keeps_what_draws_a_line_and_refuses_the_rest() {
        let ok = style(&json!({ "color": "#F23645CC", "dash": "dotted", "width": 2, "extra": "dropped" })).unwrap();
        assert_eq!(ok, json!({ "color": "#f23645cc", "dash": "dotted", "width": 2.0 }), "lower-cased, and only the known keys");
        assert_eq!(style(&json!({})).unwrap(), json!({}), "empty is the chart's default");
        assert_eq!(style(&json!({ "color": null })).unwrap(), json!({}), "a null clears a setting");
        assert!(style(&json!({ "color": "red" })).is_err(), "colours are hex");
        assert!(style(&json!({ "color": "#12345" })).is_err());
        assert!(style(&json!({ "dash": "wavy" })).is_err());
        assert!(style(&json!({ "width": 9 })).is_err(), "no wider than four");
        assert!(style(&json!("solid")).is_err(), "an object, not a word");
    }

    #[test]
    fn an_alert_needs_a_market_a_condition_and_a_price() {
        let ok = parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "crossing", "price": 75547.8, "message": "  " })).unwrap();
        assert_eq!(ok, AlertInput { market: "binance-perp:BTCUSDT".into(), condition: "crossing".into(), price: 75547.8, message: None, at_price: None, style: json!({}) });
        let styled = parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "crossing", "price": 1, "style": { "color": "#F23645", "width": 2 } })).unwrap();
        assert_eq!(styled.style, json!({ "color": "#f23645", "width": 2.0 }), "made in the style last used");
        assert!(parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "crossing", "price": 1, "style": { "dash": "wavy" } })).unwrap_err().contains("dash"));
        let placed = parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "crossing", "price": 80000, "atPrice": 83000 })).unwrap();
        assert_eq!(placed.at_price, Some(83_000.0), "the price it was set from");
        assert_eq!(parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "crossing", "price": 1, "atPrice": 0 })).unwrap().at_price, None);
        assert!(parse_body(&json!({ "market": "nowhere", "condition": "crossing", "price": 1 })).unwrap_err().contains("market"));
        assert!(parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "above", "price": 1 })).unwrap_err().contains("condition"));
        assert!(parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "less", "price": -1 })).unwrap_err().contains("price"));
        assert!(parse_body(&json!({ "market": "binance-perp:BTCUSDT", "condition": "less", "price": 1, "message": "x".repeat(300) })).unwrap_err().contains("message"));
    }
}
