//! A pretend PhoneBlock: linking an app, looking up numbers and reports.
//! Not the one of the router, but tests need both.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::Shared;

/// Invented callers: number, reports and what they are about.
pub const SPAM: [(&str, u32, &str); 3] = [
    ("+492214710233", 34, "E_ADVERTISING"),
    ("+492214710277", 120, "G_FRAUD"),
    ("+494066969133", 2, "D_POLL"),
];
pub const CODE: &str = "BKTR-WMQX";
const TOKEN: &str = "pbt_invented";

#[derive(Debug, Default)]
pub(crate) struct PhoneBlock {
    pub linking: bool,
    /// What the user said on the website.
    pub decision: Option<bool>,
    pub linked: bool,
    /// The starts of checksums that were asked for.
    pub asked: Vec<String>,
    /// Numbers in clear, with what they were about if somebody rated them.
    pub reports: Vec<(String, Option<String>)>,
}

/// PhoneBlock sends programs away that do not say who they are.
fn known(headers: &HeaderMap) -> bool {
    headers
        .get("User-Agent")
        .and_then(|a| a.to_str().ok())
        .is_some_and(|a| a.starts_with("Klingeldraht/") && a.ends_with(" (Linux)"))
}

fn allowed(state: &Shared, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = headers.get("Authorization").and_then(|a| a.to_str().ok());
    let linked = state.phoneblock.lock().unwrap().linked;
    if !known(headers) {
        Err(StatusCode::BAD_REQUEST)
    } else if linked && token == Some(&format!("Bearer {TOKEN}")) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub(crate) async fn start(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !known(&headers) || body["appId"] != "Klingeldraht" {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut block = state.phoneblock.lock().unwrap();
    (block.linking, block.decision) = (true, None);
    Json(json!({
        "deviceCode": "invented-secret", "userCode": CODE,
        "verifyUrl": "https://example.org/somewhere/else", "interval": 1, "expiresIn": 600
    }))
    .into_response()
}

pub(crate) async fn poll(State(state): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    let mut block = state.phoneblock.lock().unwrap();
    if !block.linking || body["deviceCode"] != "invented-secret" {
        return Json(json!({ "status": "expired" }));
    }
    let Some(decision) = block.decision else {
        return Json(json!({ "status": "pending" }));
    };
    block.linking = false;
    block.linked = decision;
    Json(if decision {
        json!({ "status": "approved", "token": TOKEN })
    } else {
        json!({ "status": "denied" })
    })
}

pub(crate) async fn check(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if let Err(code) = allowed(&state, &headers) {
        return code.into_response();
    }
    let sha1 = query.iter().find(|(k, _)| k == "sha1").map(|(_, v)| v);
    let Some(start) = sha1.filter(|s| s.len() >= 4) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    state.phoneblock.lock().unwrap().asked.push(start.clone());
    // All of them for every start: which one fits is for the app to find.
    let numbers: Vec<_> = SPAM
        .iter()
        .map(|(phone, votes, rating)| {
            json!({ "phone": phone, "votes": votes, "rating": rating, "whiteListed": false,
                    "blackListed": false, "archived": false, "label": "invented" })
        })
        .collect();
    Json(json!({ "numbers": numbers, "range10": [], "range100": [] })).into_response()
}

pub(crate) async fn called(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(phone): Path<String>,
) -> StatusCode {
    if let Err(code) = allowed(&state, &headers) {
        return code;
    }
    state.phoneblock.lock().unwrap().reports.push((phone, None));
    StatusCode::NO_CONTENT
}

pub(crate) async fn rate(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<&'static str, StatusCode> {
    allowed(&state, &headers)?;
    let text = |name: &str| body[name].as_str().unwrap_or_default().to_owned();
    let report = (text("phone"), Some(text("rating")));
    state.phoneblock.lock().unwrap().reports.push(report);
    Ok("ok")
}
