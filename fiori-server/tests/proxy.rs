//! Weiterleitungen aus der `ddic.json` gegen einen Zieldienst im selben Prozess.

use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use data_store::{DataStore, DraftDataStore, StaticSchema};
use fiori_server::{
    AppState,
    config::{ServerConfig, ServerMode},
    extension::Extension,
    proxy::{Upstreams, ensure_scripts, parse_upstream},
    smalltalk::SmalltalkExtension,
};
use serde_json::{Value, json};
use smalltalk_hooks::SmalltalkHooks;
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tempfile::TempDir;
use tower::ServiceExt;

const SCRIPT: &str = r#"
PjlEntity subclass: Doc [
    proxy_file: ctx [
        self name = 'leer' ifTrue: [self error: 'Keine Datei'].
        self name = 'defekt' ifTrue: [^self gibtEsNicht].
        self name = 'zahl' ifTrue: [^42].
        self name = 'raus' ifTrue: [^'a/../../geheim'].
        self name = 'schreibt' ifTrue: [self name: 'x'].
        ctx payload size > 0 ifTrue: [^self name, '/', (ctx payload at: 1)].
        ^'/b64/', (PjlBase64 encode: self name)
    ]
]
"#;

type Requests = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// Der Zieldienst antwortet je nach letztem Abschnitt und merkt sich die Anfragen.
async fn upstream() -> (String, Requests) {
    let requests = Requests::default();
    let seen = requests.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let range = headers
            .get(header::RANGE)
            .map(|v| v.to_str().unwrap().to_string());
        seen.lock().unwrap().push((uri.to_string(), range.clone()));
        async move { answer(uri.path(), range.is_some()) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/basis"), requests)
}

fn answer(path: &str, range: bool) -> Response {
    match path.rsplit('/').next().unwrap() {
        "404" => StatusCode::NOT_FOUND.into_response(),
        "500" => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        "fremd" => (
            StatusCode::FOUND,
            [(header::LOCATION, "http://localhost:1/x")],
        )
            .into_response(),
        "intern" => (StatusCode::FOUND, [(header::LOCATION, "/basis/ziel")]).into_response(),
        "typ" => ([(header::CONTENT_TYPE, "image/png")], "bild").into_response(),
        "cookie" => ([(header::SET_COOKIE, "a=b")], "x").into_response(),
        _ if range => (
            StatusCode::PARTIAL_CONTENT,
            [(header::CONTENT_RANGE, "bytes 0-1/4")],
            Body::from("da"),
        )
            .into_response(),
        _ => Body::from("data").into_response(),
    }
}

fn dictionary() -> DataDictionary {
    serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [{
            "name": "Doc", "package": "test", "type_name_plural": "Docs",
            "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}],
            "proxies": [{"name": "file", "upstream": "media",
                         "content_type": "video/mp4", "cache_seconds": 60}]
        }],
        "relationships": [], "apps": []
    }))
    .unwrap()
}

struct Server {
    router: Router,
    store: Arc<RelationalStore>,
    status: Box<dyn Fn() -> Value>,
    _dir: TempDir,
}

async fn server(base: Option<&str>) -> Server {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("Doc.st"), SCRIPT).unwrap();
    let ddic = dictionary();
    let upstreams: Upstreams = base
        .map(|base| parse_upstream(&format!("media={base}")).unwrap())
        .into_iter()
        .collect();
    let proxies = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
        .with_actions(&ddic)
        .unwrap()
        .proxies(&upstreams)
        .unwrap()
        .unwrap();
    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let store = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    let state = AppState::new(
        store.clone(),
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    );
    Server {
        router: proxies.routes(state),
        store,
        status: Box::new(move || proxies.status().unwrap().1),
        _dir: dir,
    }
}

impl Server {
    async fn doc(&self, name: &str) -> String {
        self.store
            .create_entity("DocSet", &json!({"name": name, "IsActiveEntity": true}))
            .await
            .unwrap()
            .id()
            .to_string()
    }

    async fn get(&self, path: &str, range: Option<&str>) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder().uri(path);
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        let response = self
            .router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (
            parts.status,
            parts.headers,
            String::from_utf8(body.to_vec()).unwrap(),
        )
    }
}

#[tokio::test]
async fn forwards_path_range_and_headers() {
    let (base, requests) = upstream().await;
    let server = server(Some(&base)).await;
    let id = server.doc("F:\\d\\ä?.mp4").await;

    let (status, headers, body) = server.get(&format!("/proxy/Doc/file/{id}"), None).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "data"));
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=60");

    let (status, headers, body) = server
        .get(&format!("/proxy/Doc/file/{id}"), Some("bytes=0-1"))
        .await;
    assert_eq!((status, body.as_str()), (StatusCode::PARTIAL_CONTENT, "da"));
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 0-1/4");

    let encoded = "/basis/b64/RjpcZFzDpD8ubXA0".to_string();
    assert_eq!(
        *requests.lock().unwrap(),
        [
            (encoded.clone(), None),
            (encoded, Some("bytes=0-1".to_string()))
        ]
    );
}

#[tokio::test]
async fn upstream_answers_are_mapped() {
    let (base, requests) = upstream().await;
    let server = server(Some(&base)).await;
    let id = server.doc("a b").await;
    let url = |last: &str| format!("/proxy/Doc/file/{id}/{last}");

    assert_eq!(server.get(&url("404"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        server.get(&url("500"), None).await.0,
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        server.get(&url("fremd"), None).await.0,
        StatusCode::BAD_GATEWAY,
        "keine Umleitung auf andere Rechner"
    );
    assert_eq!(server.get(&url("intern"), None).await.2, "data");
    let (_, headers, _) = server.get(&url("typ"), None).await;
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    let (_, headers, _) = server.get(&url("cookie"), None).await;
    assert!(!headers.contains_key(header::SET_COOKIE));
    // Eine Abfrage im letzten Abschnitt bleibt Teil des Pfads.
    server.get(&url("x%3Fy=1"), None).await;
    let last = requests.lock().unwrap().last().unwrap().0.clone();
    assert_eq!(last, "/basis/a%20b/x%3Fy=1");
    let before = requests.lock().unwrap().len();
    assert_eq!(
        server.get(&url("%2E%2E"), None).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(requests.lock().unwrap().len(), before);

    let status = (server.status)();
    assert_eq!(status["Doc.file"]["ok"], 4);
    assert_eq!(status["Doc.file"]["errors"], 4);
}

#[tokio::test]
async fn script_decides_and_failures_are_reported() {
    let (base, requests) = upstream().await;
    let server = server(Some(&base)).await;
    for (name, expected) in [
        ("leer", StatusCode::NOT_FOUND),
        ("defekt", StatusCode::INTERNAL_SERVER_ERROR),
        ("zahl", StatusCode::INTERNAL_SERVER_ERROR),
        ("raus", StatusCode::BAD_REQUEST),
        ("schreibt", StatusCode::NOT_FOUND),
    ] {
        let id = server.doc(name).await;
        let (status, _, body) = server.get(&format!("/proxy/Doc/file/{id}"), None).await;
        assert_eq!(status, expected, "{name}: {body}");
        if name == "leer" {
            assert_eq!(body, "Keine Datei");
        }
    }
    let unknown = "10000000-0000-4000-8000-000000000001";
    for path in [
        format!("/proxy/Doc/file/{unknown}"),
        "/proxy/Doc/file/kein-schluessel".into(),
        format!("/proxy/Doc/andere/{unknown}"),
        format!("/proxy/Andere/file/{unknown}"),
    ] {
        assert_eq!(
            server.get(&path, None).await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn drafts_are_served_and_active_records_win() {
    let (base, requests) = upstream().await;
    let server = server(Some(&base)).await;
    let draft = server
        .store
        .create_entity("DocSet", &json!({"name": "entwurf"}))
        .await
        .unwrap()
        .key();
    let url = format!("/proxy/Doc/file/{}/1", draft.id);
    assert_eq!(server.get(&url, None).await.0, StatusCode::OK);
    server.store.draft_activate("DocSet", &draft).await.unwrap();
    server
        .store
        .draft_edit(
            "DocSet",
            &data_store::EntityKey::new(draft.id.clone(), true),
        )
        .await
        .unwrap();
    server
        .store
        .patch_entity("DocSet", &draft, &json!({"name": "neu"}))
        .await
        .unwrap();
    assert_eq!(server.get(&url, None).await.0, StatusCode::OK);
    let paths: Vec<_> = requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.0.clone())
        .collect();
    assert_eq!(paths, ["/basis/entwurf/1", "/basis/entwurf/1"]);
}

#[tokio::test]
async fn missing_or_unreachable_upstream() {
    let unconfigured = server(None).await;
    let id = unconfigured.doc("a").await;
    let url = format!("/proxy/Doc/file/{id}");
    let (status, _, body) = unconfigured.get(&url, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("media"), "{body}");

    // Port wieder frei: dort antwortet niemand.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let unreachable = server(Some(&format!("http://{address}"))).await;
    let id = unreachable.doc("a").await;
    let (status, _, body) = unreachable
        .get(&format!("/proxy/Doc/file/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(!body.contains("127.0.0.1"), "{body}");
}

#[test]
fn proxies_need_script_and_method() {
    let dir = TempDir::new().unwrap();
    let error = ensure_scripts(&dictionary(), None).unwrap_err().to_string();
    assert!(error.contains("scripts/Doc.st"), "{error}");

    std::fs::write(dir.path().join("Doc.st"), "PjlEntity subclass: Doc [ ]").unwrap();
    let error = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
        .with_actions(&dictionary())
        .unwrap()
        .proxies(&Upstreams::new())
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("proxy_file:"), "{error}");
}
