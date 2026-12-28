//! Zugang zu den HTTP-Routen, wenn Rollen eingeschaltet sind.
//!
//! Jede Route steht hier oder in [`crate::extension::Extension::route_access`] ihrer
//! Erweiterung. Eine Route ohne Eintrag erreicht nur der Administrator, damit ein neuer Zugang
//! nicht versehentlich offen ist.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::AppState;

/// Wer eine Route erreicht.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteAccess {
    /// Jeder; liefert keine Daten aus dem Store, hoechstens die des Benutzers selbst.
    Open,
    /// Jeder; der Handler prueft das Recht an den Daten.
    Checked,
    /// Nur Administratoren.
    Admin,
}

use RouteAccess::{Admin, Checked, Open};

const ROUTES: &[(&str, RouteAccess)] = &[
    ("/", Open),
    ("/Service/", Open),
    ("/Service/$metadata", Open),
    ("/Service/$batch", Checked),
    ("/Service/{*path}", Checked),
    ("/Service/info", Admin),
    ("/Service/reload", Admin),
    ("/flp/init.js", Open),
    ("/flp/site.json", Open),
    ("/flp/me", Open),
    ("/flp/version", Open),
    ("/apps/{app}/Component.js", Open),
    ("/apps/{app}/manifest.json", Open),
    ("/apps/{app}/Component-preload.js", Open),
    ("/apps/{app}/i18n/{language}", Open),
    ("/sap/bc/lrep/flex/settings", Open),
    ("/sap/bc/lrep/flex/data/{*rest}", Open),
    ("/ddic/diagram", Admin),
    ("/ddic/diagram.js", Admin),
    ("/ddic/diagram.json", Admin),
    ("/status", Admin),
    ("/status/logs", Admin),
];

#[derive(Clone)]
pub(crate) struct Gate {
    state: AppState,
    routes: Arc<HashMap<&'static str, RouteAccess>>,
}

impl Gate {
    pub(crate) fn new(state: AppState) -> Self {
        let extensions = state.extensions.iter().flat_map(|ext| ext.route_access());
        // Zuletzt die eigenen Eintraege: Eine Erweiterung kann sie nicht lockern.
        let routes = extensions.chain(ROUTES.iter().copied()).collect();
        Self {
            routes: Arc::new(routes),
            state,
        }
    }
}

/// Middleware fuer alle Routen, aber nicht fuer die statischen Dateien im Fallback.
pub(crate) async fn check(State(gate): State<Gate>, request: Request, next: Next) -> Response {
    let access = request
        .extensions()
        .get::<MatchedPath>()
        .and_then(|path| gate.routes.get(path.as_str()))
        .copied()
        .unwrap_or(Admin);
    if access == Admin {
        if let Err(response) = ensure_admin(&gate.state).await {
            return response;
        }
    }
    let mut response = next.run(request).await;
    // Fast jede Antwort haengt vom Benutzer ab und gehoert nicht in gemeinsame Zwischenspeicher.
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("private, no-cache"));
    response
}

/// 403, wenn Rollen eingeschaltet sind und der Benutzer kein Administrator ist.
pub(crate) async fn ensure_admin(state: &AppState) -> Result<(), Response> {
    if !state.config.roles {
        return Ok(());
    }
    let message = match super::current(state).await {
        Ok(access) if access.is_admin() => return Ok(()),
        Ok(_) => "Nur für Administratoren".to_string(),
        Err(error) => error.to_string(),
    };
    let body = json!({"error": {"code": "Forbidden", "message": message}});
    Err((StatusCode::FORBIDDEN, Json(body)).into_response())
}

#[cfg(test)]
mod tests;
