use std::env::VarError;

use anyhow::{Context, Result, ensure};
use axum::{Json, Router, http::header, routing::get};
use serde::Serialize;
use uuid::Uuid;

use super::Surface;

#[derive(Clone, Copy, Serialize)]
pub struct BrowserIdentity {
    tenant: Uuid,
    audience: Uuid,
    client_id: Uuid,
}

pub fn configured(
    surface: Surface,
    tenant: Uuid,
    audience: Uuid,
    read_client: impl FnOnce() -> Result<String, VarError>,
) -> Result<Option<BrowserIdentity>> {
    if !matches!(surface, Surface::Api) {
        return Ok(None);
    }
    let value = match read_client() {
        Ok(value) => value,
        Err(VarError::NotPresent) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let client_id: Uuid = value.parse().context("invalid browser Entra client ID")?;
    ensure!(!client_id.is_nil(), "browser Entra client ID is missing");
    Ok(Some(BrowserIdentity {
        tenant,
        audience,
        client_id,
    }))
}

pub fn attach(routes: Router, identity: Option<BrowserIdentity>, has_studio: bool) -> Router {
    let Some(identity) = identity.filter(|_| has_studio) else {
        return routes;
    };
    routes.route(
        "/v1/browser-identity",
        get(move || async move { ([(header::CACHE_CONTROL, "no-store")], Json(identity)) }),
    )
}
