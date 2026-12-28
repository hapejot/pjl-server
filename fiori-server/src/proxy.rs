//! Weiterleitungen an andere Dienste, z. B. fuer Bilder und Videos.
//!
//! `GET /proxy/<Entitaet>/<name>/<ID>[/<weitere Abschnitte>]` liest den Datensatz, laesst sein
//! Skript den Pfad bestimmen (`proxy_<name>:` in `<Entitaet>.st`) und holt die Antwort vom
//! Zieldienst. Deklariert werden Weiterleitungen in der `ddic.json` (`proxies` der Entitaet).
//! Die Adresse des Zieldienstes steht nur in der Serverkonfiguration (`PROXY_UPSTREAMS`), ein
//! Skript kann also keine beliebigen Rechner ansprechen.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use data_store::{EntityKey, StoreError, key::KeyValue};
use file_repo::FileRepository;
use odata::query::ODataQuery;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::Url;
use serde_json::{Value, json};
use smalltalk_hooks::SmalltalkHooks;
use spec::{EntityProxy, data_dictionary::DataDictionary};

use crate::AppState;
use crate::extension::{Extension, RouteAccess};
use crate::script_store::StoreAccess;
use crate::smalltalk::{is_user_error, report_script_error, run_script};
use crate::srv::{ODataError, rights::Rights};
use crate::term3270::{ViewFactory, section_view};

/// Name -> Basisadresse der Zieldienste.
pub type Upstreams = BTreeMap<String, Url>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Gilt je Lesevorgang, nicht fuer die ganze Uebertragung: Videos laufen lange.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Alles, was im Pfad einer URL eine eigene Bedeutung haette. `/` bleibt Trennzeichen.
const PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

const REQUEST_HEADERS: [HeaderName; 4] = [
    header::RANGE,
    header::IF_RANGE,
    header::IF_NONE_MATCH,
    header::IF_MODIFIED_SINCE,
];
const RESPONSE_HEADERS: [HeaderName; 7] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_ENCODING,
    header::CONTENT_RANGE,
    header::ACCEPT_RANGES,
    header::ETAG,
    header::LAST_MODIFIED,
];

/// Eintrag aus `PROXY_UPSTREAMS`: `name=http://host/pfad`.
pub fn parse_upstream(text: &str) -> Result<(String, Url), String> {
    let (name, url) = text
        .split_once('=')
        .ok_or("erwartet wird name=http://host/pfad")?;
    let (name, url) = (name.trim(), url.trim());
    if name.is_empty() {
        return Err("Name des Zieldienstes fehlt".into());
    }
    let url = Url::parse(url).map_err(|error| format!("{name}: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("{name}: nur http und https sind erlaubt"));
    }
    // Die Adresse erscheint im Status und im Log.
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!(
            "{name}: Zugangsdaten sind in der Adresse nicht erlaubt"
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(format!("{name}: Adresse ohne ? und # angeben"));
    }
    Ok((name.to_string(), url))
}

/// Jede Entitaet mit Weiterleitungen braucht ein Smalltalk-Skript.
pub fn ensure_scripts(
    ddic: &DataDictionary,
    scripts: Option<&dyn FileRepository>,
) -> anyhow::Result<()> {
    for entity in ddic.entities() {
        let script = format!("{}.st", entity.name());
        anyhow::ensure!(
            entity.proxies().is_empty() || scripts.is_some_and(|repo| repo.exists(&script)),
            "{}: Weiterleitungen brauchen das Skript scripts/{script}",
            entity.name()
        );
    }
    Ok(())
}

/// Haengt den Pfad an die Basisadresse. Ein Teil davon kann aus der Anfrage stammen, deshalb
/// darf er die Basis nicht verlassen und keine Abfrage anhaengen.
fn target_url(base: &Url, path: &str) -> Result<Url, String> {
    let path = path.trim_start_matches('/');
    if path.is_empty() || path.split('/').any(|part| matches!(part, "." | "..")) {
        return Err("unzulaessiger Pfad".into());
    }
    let base = base.as_str().trim_end_matches('/');
    Url::parse(&format!("{base}/{}", utf8_percent_encode(path, PATH)))
        .map_err(|error| error.to_string())
}

/// Umleitungen nur innerhalb des Zieldienstes, sonst koennte er andere Rechner ansprechen lassen.
fn same_origin_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let previous = attempt.previous();
        let same = previous
            .first()
            .is_some_and(|first| first.origin() == attempt.url().origin());
        if same && previous.len() <= 5 {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// Zaehler einer Weiterleitung fuer `/status` und die 3270-Ansicht.
#[derive(Default)]
struct Counters {
    ok: AtomicU64,
    errors: AtomicU64,
    last_ok_ms: AtomicU64,
    last_error: Mutex<Option<(u64, String)>>,
}

fn now_ms() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0)
}

impl Counters {
    fn success(&self) {
        self.ok.fetch_add(1, Ordering::Relaxed);
        self.last_ok_ms.store(now_ms(), Ordering::Relaxed);
    }

    fn failure(&self, message: String) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some((now_ms(), message));
    }

    fn json(&self) -> Value {
        let last_ok = self.last_ok_ms.load(Ordering::Relaxed);
        let last_error = self
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        json!({
            "ok": self.ok.load(Ordering::Relaxed),
            "errors": self.errors.load(Ordering::Relaxed),
            "last_ok_ms": (last_ok != 0).then_some(last_ok),
            "last_error_ms": last_error.as_ref().map(|(at, _)| at),
            "last_error": last_error.map(|(_, message)| message).unwrap_or_default(),
        })
    }
}

struct Target {
    entity: String,
    set: String,
    draft_enabled: bool,
    proxy: EntityProxy,
    /// `None`: nicht konfiguriert, die Weiterleitung antwortet mit 503.
    base: Option<Url>,
    counters: Counters,
}

/// Schluessel: Entitaet und Name der Weiterleitung.
type Targets = BTreeMap<(String, String), Target>;

pub struct ProxyExtension {
    shared: Arc<Shared>,
}

struct Shared {
    hooks: Arc<SmalltalkHooks>,
    ddic: Arc<DataDictionary>,
    targets: Targets,
    client: reqwest::Client,
}

impl ProxyExtension {
    /// `ddic` ist das aktivierte Dictionary. `None`, wenn es keine Weiterleitungen gibt.
    pub(crate) fn new(
        hooks: Arc<SmalltalkHooks>,
        ddic: Arc<DataDictionary>,
        upstreams: &Upstreams,
    ) -> anyhow::Result<Option<Self>> {
        let mut targets = Targets::new();
        for entity in ddic.entities() {
            for proxy in entity.proxies() {
                let label = format!("{}.{}", entity.name(), proxy.name);
                anyhow::ensure!(
                    !proxy.name.is_empty()
                        && proxy
                            .name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_'),
                    "{label}: ungueltiger Name einer Weiterleitung"
                );
                anyhow::ensure!(
                    hooks.has_proxy(entity.name(), &proxy.name),
                    "{}: Methode proxy_{}: fehlt",
                    entity.name(),
                    proxy.name
                );
                if let Some(kind) = &proxy.content_type {
                    HeaderValue::from_str(kind)
                        .with_context(|| format!("{label}: ungueltiger content_type"))?;
                }
                let base = upstreams.get(&proxy.upstream).cloned();
                if base.is_none() {
                    tracing::warn!(
                        "Weiterleitung {label}: Zieldienst '{}' fehlt in PROXY_UPSTREAMS",
                        proxy.upstream
                    );
                }
                let target = Target {
                    entity: entity.name().to_string(),
                    set: entity.setname(),
                    draft_enabled: entity.draft_enabled(),
                    proxy: proxy.clone(),
                    base,
                    counters: Counters::default(),
                };
                let key = (entity.name().to_string(), proxy.name.clone());
                anyhow::ensure!(
                    targets.insert(key, target).is_none(),
                    "{label}: doppelte Weiterleitung"
                );
            }
        }
        if targets.is_empty() {
            return Ok(None);
        }
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .redirect(same_origin_redirects())
            .build()
            .context("HTTP-Client fuer Weiterleitungen")?;
        Ok(Some(Self {
            shared: Arc::new(Shared {
                hooks,
                ddic,
                targets,
                client,
            }),
        }))
    }
}

impl Shared {
    fn status(&self) -> Value {
        self.targets
            .values()
            .map(|target| {
                let mut value = target.counters.json();
                value["upstream"] = json!(target.base.as_ref().map(Url::as_str));
                (format!("{}.{}", target.entity, target.proxy.name), value)
            })
            .collect::<serde_json::Map<_, _>>()
            .into()
    }
}

impl Extension for ProxyExtension {
    fn routes(&self, app: AppState) -> Router {
        Router::new()
            .route("/proxy/{entity}/{name}/{*rest}", get(handle))
            .with_state((app, self.shared.clone()))
    }

    fn route_access(&self) -> Vec<(&'static str, RouteAccess)> {
        vec![("/proxy/{entity}/{name}/{*rest}", RouteAccess::Checked)]
    }

    fn status(&self) -> Option<(String, Value)> {
        Some(("proxies".into(), self.shared.status()))
    }

    fn status_views(&self) -> Vec<(&'static str, ViewFactory)> {
        let shared = self.shared.clone();
        vec![(
            "proxy",
            section_view("Weiterleitungen", move || shared.status()),
        )]
    }
}

/// Antwort an den Browser; Einzelheiten wie die Zieladresse stehen nur im Log.
struct Failure {
    status: StatusCode,
    message: String,
}

fn failure(status: StatusCode, message: impl Into<String>) -> Failure {
    Failure {
        status,
        message: message.into(),
    }
}

async fn handle(
    State((app, shared)): State<(AppState, Arc<Shared>)>,
    Path((entity, name, rest)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(target) = shared.targets.get(&(entity, name)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match forward(&app, &shared, target, &rest, &headers).await {
        Ok(response) => {
            target.counters.success();
            response
        }
        Err(Failure { status, message }) => {
            tracing::warn!(
                "Weiterleitung {}.{} {rest:?}: {status} {message}",
                target.entity,
                target.proxy.name
            );
            target.counters.failure(format!("{status}: {message}"));
            (status, message).into_response()
        }
    }
}

async fn forward(
    app: &AppState,
    shared: &Shared,
    target: &Target,
    rest: &str,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    let base = target.base.as_ref().ok_or_else(|| {
        failure(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "Zieldienst '{}' ist nicht konfiguriert",
                target.proxy.upstream
            ),
        )
    })?;
    let mut parts = rest.split('/');
    let id = parts.next().unwrap_or_default();
    let parameters: Vec<&str> = parts.collect();
    let record = read_record(app, target, id).await?;
    let access = StoreAccess::new(app.store.clone(), shared.ddic.clone());
    let path = run_script(access, || {
        shared
            .hooks
            .proxy_path(&target.entity, &target.proxy.name, &record, &parameters)
    })
    .map_err(|error| {
        // `self error:` meldet, dass es zu diesem Satz nichts gibt.
        let status = if is_user_error(&error) {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        failure(status, report_script_error(&error))
    })?;
    let url = target_url(base, &path).map_err(|e| failure(StatusCode::BAD_REQUEST, e))?;

    let mut request = shared.client.get(url.clone());
    for name in REQUEST_HEADERS {
        if let Some(value) = headers.get(&name) {
            request = request.header(name, value.clone());
        }
    }
    let upstream = request.send().await.map_err(|error| {
        tracing::warn!("GET {url}: {error:?}");
        if error.is_timeout() {
            failure(StatusCode::GATEWAY_TIMEOUT, "Zieldienst antwortet nicht")
        } else {
            failure(StatusCode::BAD_GATEWAY, "Zieldienst nicht erreichbar")
        }
    })?;
    let status = upstream.status();
    match status {
        StatusCode::OK
        | StatusCode::PARTIAL_CONTENT
        | StatusCode::NOT_MODIFIED
        | StatusCode::RANGE_NOT_SATISFIABLE => {}
        _ => {
            tracing::warn!("GET {url}: {status}");
            let reported = match status {
                StatusCode::NOT_FOUND => StatusCode::NOT_FOUND,
                _ => StatusCode::BAD_GATEWAY,
            };
            return Err(failure(reported, format!("Zieldienst antwortet {status}")));
        }
    }

    let mut out = HeaderMap::new();
    for name in RESPONSE_HEADERS {
        if let Some(value) = upstream.headers().get(&name) {
            out.insert(name, value.clone());
        }
    }
    if let Some(kind) = &target.proxy.content_type {
        // `application/octet-stream` heisst nur "unbekannt"; mit `nosniff` bliebe es dabei.
        let known = out
            .get(header::CONTENT_TYPE)
            .is_some_and(|kind| kind != "application/octet-stream");
        if !known {
            out.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(kind).expect("beim Start geprueft"),
            );
        }
    }
    if let Some(seconds) = target.proxy.cache_seconds {
        if status != StatusCode::RANGE_NOT_SATISFIABLE {
            out.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_str(&format!("private, max-age={seconds}"))
                    .expect("Zahl im Header"),
            );
        }
    }
    if app.config.roles && !out.contains_key(header::CACHE_CONTROL) {
        // Die Antwort gilt nur fuer Benutzer mit Leserecht.
        out.insert(header::CACHE_CONTROL, HeaderValue::from_static("private"));
    }
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok((status, out, Body::from_stream(upstream.bytes_stream())).into_response())
}

/// Der aktive Satz, sonst der Entwurf. Der Benutzer muss ihn lesen duerfen.
async fn read_record(app: &AppState, target: &Target, id: &str) -> Result<Value, Failure> {
    let versions: &[bool] = if target.draft_enabled {
        &[true, false]
    } else {
        &[true]
    };
    let denied = |error: ODataError| failure(error.status, error.message);
    let rights = Rights::of(app).await.map_err(denied)?;
    let ddic = app.ddic();
    let entity = ddic
        .active_entity(&target.entity)
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "Unbekannte Entitaet"))?;
    rights.enter(entity).map_err(denied)?;
    for active in versions {
        let key = EntityKey::new(KeyValue::parse(id), *active);
        match app
            .store
            .read_entity(&target.set, &key, &ODataQuery::new())
            .await
        {
            Ok(record) => {
                rights.readable(entity, &record).await.map_err(denied)?;
                return serde_json::to_value(record)
                    .map_err(|e| failure(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
            }
            Err(StoreError::NotFound { .. }) => {}
            Err(error @ StoreError::Forbidden(_)) => {
                return Err(failure(StatusCode::FORBIDDEN, error.to_string()));
            }
            Err(error) => {
                return Err(failure(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    error.to_string(),
                ));
            }
        }
    }
    Err(failure(StatusCode::NOT_FOUND, "Datensatz nicht gefunden"))
}

#[cfg(test)]
mod tests;
