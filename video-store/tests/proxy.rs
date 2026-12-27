//! Pfade der Weiterleitungen aus `scripts/Video.st` mit dem echten Modell.

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::{
    body::Body,
    http::{Request, StatusCode, Uri},
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use data_store::{DataStore, StaticSchema};
use fiori_server::{
    config::{ServerConfig, ServerMode},
    extension::Extension,
    proxy::parse_upstream,
    smalltalk::SmalltalkExtension,
    AppState,
};
use serde_json::{json, Value};
use smalltalk_hooks::SmalltalkHooks;
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tower::ServiceExt;

const AGENT: &str = "a0000000-0000-4000-8000-000000000001";
const HOST: &str = "d0000000-0000-4000-8000-000000000001";

fn id(kind: u8, n: usize) -> String {
    format!("{kind}0000000-0000-4000-8000-{n:012}")
}

#[tokio::test]
async fn thumbnail_and_stream_paths() {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let upstream = Router::new().fallback(move |uri: Uri| {
        log.lock().unwrap().push(uri.to_string());
        async { "x" }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ddic: DataDictionary =
        serde_json::from_slice(&std::fs::read(root.join("ddic.json")).unwrap()).unwrap();
    let upstreams = [parse_upstream(&format!("media=http://{address}/proxy")).unwrap()]
        .into_iter()
        .collect();
    let proxies = SmalltalkExtension::new(SmalltalkHooks::load(root.join("scripts")).unwrap())
        .with_actions(&ddic)
        .unwrap()
        .proxies(&upstreams)
        .unwrap()
        .expect("Weiterleitungen im Modell");
    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let store = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    let create = |set: &'static str, mut record: Value| {
        let store = store.clone();
        async move {
            record["IsActiveEntity"] = json!(true);
            store.create_entity(set, &record).await.unwrap();
        }
    };
    create("AgentSet", json!({"ID": AGENT, "name": "agent"})).await;
    create("HostSet", json!({"ID": HOST, "name": "host"})).await;
    let files = [
        ("/mnt/33/peter", "cb/a.mp4", "/mnt/33/peter/cb/a.mp4"),
        ("/mnt/33/", "ä b.mp4", "/mnt/33/ä b.mp4"),
        ("F:\\", "d/sub/x.mp4", "F:\\d\\sub\\x.mp4"),
    ];
    for (n, (mount, relative, _)) in files.iter().enumerate() {
        create(
            "VolumeSet",
            json!({"ID": id(2, n), "name": "v", "host_ID": HOST, "mount_path": mount}),
        )
        .await;
        create(
            "VideoSet",
            json!({"ID": id(1, n), "name": "v", "agent_ID": AGENT}),
        )
        .await;
        create(
            "FileSet",
            json!({"ID": id(3, n), "name": "f", "video_ID": id(1, n), "volume_ID": id(2, n),
                   "relative_path": relative}),
        )
        .await;
    }
    create("VideoSet", json!({"ID": id(1, 8), "name": "ohne Agent"})).await;
    create(
        "VideoSet",
        json!({"ID": id(1, 9), "name": "ohne Datei", "agent_ID": AGENT}),
    )
    .await;

    let router = proxies.routes(AppState::new(
        store,
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    ));
    let get = |path: String| {
        let request = Request::builder()
            .uri(format!("/proxy/Video/{path}"))
            .body(Body::empty())
            .unwrap();
        let response = router.clone().oneshot(request);
        async move { response.await.unwrap().status() }
    };

    assert_eq!(
        get(format!("thumbnail/{}/7", id(1, 0))).await,
        StatusCode::OK
    );
    let mut expected = vec![format!("/proxy/{AGENT}/thumbnail/{}/7", id(1, 0))];
    for (n, (_, _, path)) in files.iter().enumerate() {
        assert_eq!(get(format!("stream/{}", id(1, n))).await, StatusCode::OK);
        expected.push(format!("/proxy/{AGENT}/stream/{}", STANDARD.encode(path)));
    }
    assert_eq!(*seen.lock().unwrap(), expected);

    for path in [
        format!("thumbnail/{}", id(1, 0)),
        format!("thumbnail/{}/0", id(1, 8)),
        format!("stream/{}", id(1, 9)),
    ] {
        assert_eq!(get(path.clone()).await, StatusCode::NOT_FOUND, "{path}");
    }
}
