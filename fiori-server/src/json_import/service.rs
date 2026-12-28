//! Anbindung an den Server: Pruefung der Definitionen beim Sichern, Route
//! `POST /import/{ID}?mode=check|run` und Button mit Dialog in der App.

use std::sync::Arc;

use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{
    Json, Router,
    routing::{get, post},
};
use bytes::Bytes;
use data_store::{DataRecord, EntityKey, ReadHooks, StoreError};
use jq_sandbox::{JqError, Sandbox};
use odata::query::ODataQuery;
use serde::Deserialize;
use serde_json::{Value, json};
use spec::data_dictionary::DataDictionary;
use spec::json_import::{JSON_IMPORT, JSON_IMPORT_SET, MATCH_FIELDS, NAME, SCRIPT, TARGET_ENTITY};
use spec::role::IMPORT_ACTION;
use tokio::sync::Mutex;
use tracing::{error, info};
use uuid::Uuid;

use super::{Definition, ImportError, Mode, active_only, import_as, validate};
use crate::AppState;
use crate::access::Right;
use crate::extension::{Extension, REQUIRED_ACTION, RouteAccess};
use crate::hook::{CurrentRecords, Extender, Hook, HookError, Operation};
use crate::srv::{ODataError, rights::Rights};
use crate::system_user::CURRENT_USER;

/// Dialog zum Hochladen (UI5-Modul `jsonimport/ext/ImportDialog`).
const DIALOG_JS: &str = include_str!("dialog.js");

/// Groesste Datei in Byte. `dialog.js` prueft dieselbe Grenze vor dem Senden.
const MAX_FILE: usize = 20 * 1024 * 1024;

pub struct JsonImportExtension {
    ddic: Arc<DataDictionary>,
    sandbox: Sandbox,
    /// Immer nur ein Import: Zwei gleichzeitige wuerden sich gegenseitig nicht sehen und
    /// Saetze doppelt anlegen.
    running: Arc<Mutex<()>>,
}

impl JsonImportExtension {
    /// `base` ist das nicht aktivierte Dictionary mit der Entitaet `JsonImport`.
    pub fn new(base: &DataDictionary, sandbox: Sandbox) -> Self {
        let mut ddic = base.clone();
        ddic.activate();
        Self {
            ddic: Arc::new(ddic),
            sandbox,
            running: Arc::default(),
        }
    }
}

impl Extension for JsonImportExtension {
    fn routes(&self, state: AppState) -> Router {
        Router::new()
            .route("/import/{id}", post(handle))
            .layer(DefaultBodyLimit::max(MAX_FILE))
            .route(
                "/ext/jsonimport/ImportDialog.js",
                get(|| async {
                    let javascript = "application/javascript; charset=utf-8";
                    ([(header::CONTENT_TYPE, javascript)], DIALOG_JS)
                }),
            )
            .with_state(ImportState {
                app: state,
                sandbox: self.sandbox.clone(),
                running: self.running.clone(),
            })
    }

    fn route_access(&self) -> Vec<(&'static str, RouteAccess)> {
        vec![
            ("/import/{id}", RouteAccess::Checked),
            ("/ext/jsonimport/ImportDialog.js", RouteAccess::Open),
        ]
    }

    fn hooks(&self) -> Vec<Arc<dyn Hook>> {
        vec![Arc::new(DefinitionHook {
            ddic: self.ddic.clone(),
            sandbox: self.sandbox.clone(),
        })]
    }

    fn ui5_paths(&self) -> Vec<(String, String)> {
        vec![("jsonimport.ext".into(), "/ext/jsonimport".into())]
    }

    fn list_actions(&self, entity: &str) -> Option<Value> {
        (entity == JSON_IMPORT).then(|| {
            json!({ACTION: {
                "press": "jsonimport.ext.ImportDialog.openFromList",
                "text": ACTION_TEXT,
                REQUIRED_ACTION: IMPORT_ACTION,
                "requiresSelection": true,
                "enableOnSelect": "single"
            }})
        })
    }

    fn object_page_content(&self, entity: &str) -> Option<Value> {
        (entity == JSON_IMPORT).then(|| {
            json!({"header": {"actions": {ACTION: {
                "press": "jsonimport.ext.ImportDialog.openFromPage",
                "text": ACTION_TEXT,
                REQUIRED_ACTION: IMPORT_ACTION,
                // Importiert wird mit der gesicherten Definition, nicht mit dem Entwurf.
                "visible": "{= !${ui>/isEditable}}"
            }}}})
        })
    }
}

/// Schluessel und Beschriftung des Buttons.
const ACTION: &str = "ImportJsonData";
const ACTION_TEXT: &str = "Import Json Data";

#[derive(Clone)]
struct ImportState {
    app: AppState,
    sandbox: Sandbox,
    running: Arc<Mutex<()>>,
}

#[derive(Deserialize)]
struct Parameters {
    mode: Option<String>,
}

type Failure = (StatusCode, String);

async fn handle(
    State(state): State<ImportState>,
    Path(id): Path<String>,
    Query(parameters): Query<Parameters>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    match run(&state, &id, &parameters, &headers, body).await {
        Ok(report) => Json(report).into_response(),
        Err((status, message)) => {
            (status, Json(json!({"error": {"message": message}}))).into_response()
        }
    }
}

async fn run(
    state: &ImportState,
    id: &str,
    parameters: &Parameters,
    headers: &HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<super::Report, Failure> {
    let bad_request = |message: &str| (StatusCode::BAD_REQUEST, message.to_string());
    let mode = match parameters.mode.as_deref() {
        Some("check") => Mode::Check,
        Some("run") => Mode::Run,
        _ => return Err(bad_request("mode=check oder mode=run erwartet")),
    };
    // Fremde Seiten koennen diesen Typ nicht ohne CORS-Freigabe senden.
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(';').next().map(str::trim) == Some("application/json"));
    if !is_json {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type application/json erwartet".into(),
        ));
    }
    let id = Uuid::parse_str(id).map_err(|_| bad_request("Ungueltige ID"))?;
    let key = EntityKey::new(id, true);
    let ddic = state.app.ddic();
    let denied = |error: ODataError| (error.status, error.message);
    let rights = Rights::of(&state.app).await.map_err(denied)?;
    if let Some(entity) = ddic.active_entity(JSON_IMPORT) {
        let right = Right::Action(IMPORT_ACTION);
        rights.check(entity, &key, right).await.map_err(denied)?;
    }
    let body = body.map_err(|error| match error.status() {
        StatusCode::PAYLOAD_TOO_LARGE => (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("Datei zu gross, erlaubt sind {} MB", MAX_FILE / 1024 / 1024),
        ),
        status => (status, error.body_text()),
    })?;

    let _running = state.running.lock().await;
    let store = state.app.store.as_ref();
    let record = store
        .read_entity(JSON_IMPORT_SET, &key, &ODataQuery::new())
        .await
        .map_err(|error| match error {
            StoreError::NotFound { .. } => (
                StatusCode::NOT_FOUND,
                "Importdefinition nicht gefunden".into(),
            ),
            error => internal(&error),
        })?;
    let definition = definition(|field| record.get(field));
    let report = import_as(
        Some(&rights),
        store,
        &ddic,
        &state.sandbox,
        &definition,
        &body,
        mode,
    )
    .await
    .map_err(|error| match error {
        ImportError::Store(error) => internal(&error),
        error @ ImportError::Forbidden(_) => (StatusCode::FORBIDDEN, error.to_string()),
        ImportError::Script(JqError::Process(error)) => internal(&error),
        error => (StatusCode::BAD_REQUEST, error.to_string()),
    })?;
    // Nur Anzahlen, keine Inhalte aus der Datei.
    info!(
        user = CURRENT_USER
            .try_with(Clone::clone)
            .ok()
            .flatten()
            .as_deref()
            .unwrap_or("-"),
        import = text(record.get(NAME)),
        target = definition.target_entity,
        ?mode,
        created = report.created,
        updated = report.updated,
        unchanged = report.unchanged,
        duplicates = report.duplicates,
        failed = report.failed,
        "json import"
    );
    Ok(report)
}

/// Einzelheiten stehen nur im Log.
fn internal(error: &dyn std::fmt::Display) -> Failure {
    error!("json import: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Import abgebrochen, Einzelheiten stehen im Server-Log".into(),
    )
}

fn text(value: Option<Value>) -> String {
    match value {
        Some(Value::String(text)) => text,
        _ => String::new(),
    }
}

fn definition(field: impl Fn(&str) -> Option<Value>) -> Definition {
    Definition {
        target_entity: text(field(TARGET_ENTITY)),
        script: text(field(SCRIPT)),
        match_fields: text(field(MATCH_FIELDS)),
    }
}

/// Laesst nur gueltige Definitionen aktiv werden. Entwuerfe duerfen unvollstaendig sein.
struct DefinitionHook {
    ddic: Arc<DataDictionary>,
    sandbox: Sandbox,
}

impl DefinitionHook {
    async fn check(
        &self,
        store: &Extender,
        id: Option<&EntityKey>,
        field: impl Fn(&str) -> Option<Value>,
    ) -> Result<(), HookError> {
        let reject = |message: String| Err(HookError::Store(StoreError::Conflict(message)));
        let name = text(field(NAME)).trim().to_string();
        if name.is_empty() {
            return reject("Name fehlt".into());
        }
        let others = store
            .raw()
            .get_collection(JSON_IMPORT_SET, &active_only())
            .await?;
        let taken = |other: &DataRecord| {
            Some(other.id()) != id.map(|key| key.id.clone()) && text(other.get(NAME)).trim() == name
        };
        if others.iter().any(taken) {
            return reject(format!("Name '{name}' ist bereits vergeben"));
        }
        match validate(&self.ddic, &self.sandbox, &definition(field)).await {
            Ok(()) => Ok(()),
            Err(error) => reject(error.to_string()),
        }
    }
}

#[async_trait::async_trait]
impl Hook for DefinitionHook {
    fn read_hooks(&self, _set_name: &str) -> ReadHooks {
        ReadHooks::default()
    }

    async fn before_with_current(
        &self,
        store: &Extender,
        set_name: &str,
        op: Operation,
        key: Option<&EntityKey>,
        value: &mut Value,
        current: &CurrentRecords,
    ) -> Result<(), HookError> {
        if set_name != JSON_IMPORT_SET {
            return Ok(());
        }
        match op {
            Operation::Create if value["IsActiveEntity"] == json!(true) => {
                let id = EntityKey::new_from_json(value);
                self.check(store, id.as_ref(), |field| value.get(field).cloned())
                    .await
            }
            Operation::Patch if key.is_some_and(|key| key.is_active_entity) => {
                let field = |field: &str| {
                    let stored = || current.active.as_ref().and_then(|record| record.get(field));
                    value.get(field).cloned().or_else(stored)
                };
                self.check(store, key, field).await
            }
            Operation::DraftActivate => match &current.draft {
                Some(draft) => self.check(store, key, |field| draft.get(field)).await,
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }
}
