//! `$apply` ueber HTTP, mit Lese-Hooks aus Smalltalk- und Rhai-Skripten.

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use data_store::{DraftDataStore, StaticSchema};
use fiori_server::{
    AppState,
    config::{ServerConfig, ServerMode},
    extension::Extension,
    hook::Extender,
    script::ScriptExtension,
    smalltalk::SmalltalkExtension,
    srv,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use script_hooks::ScriptHooks;
use serde_json::{Value, json};
use smalltalk_hooks::SmalltalkHooks;
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tempfile::TempDir;
use tower::ServiceExt;

/// Kontakte mit Themen ueber eine Zuordnung.
fn dictionary() -> DataDictionary {
    let entity = |name: &str, plural: &str| {
        json!({"name": name, "package": "test", "type_name_plural": plural,
               "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}]})
    };
    let relation = |one: &str, many: &str, nav: &str| {
        json!({"name": format!("{one}_{many}"), "package": "test", "one": one, "one_field": "_Links",
               "many": many, "many_property": nav, "owned": one == "Contact"})
    };
    serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [entity("Contact", "Contacts"), entity("Topic", "Topics"), entity("Link", "Links")],
        "relationships": [relation("Contact", "Link", "contact"), relation("Topic", "Link", "topic")],
        "apps": []
    }))
    .unwrap()
}

async fn state(scripts: &[(&str, &str)]) -> (AppState, TempDir) {
    let dir = TempDir::new().unwrap();
    for (name, source) in scripts {
        std::fs::write(dir.path().join(name), source).unwrap();
    }
    let ddic = dictionary();
    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let mut store: Arc<dyn DraftDataStore> = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    let id = |kind: usize, n: usize| format!("{kind}0000000-0000-4000-8000-{n:012}");
    let create = |set: &'static str, record: Value| {
        let store = store.clone();
        async move { store.create_entity(set, &record).await.unwrap() }
    };
    for (n, name) in ["Rust", "Fiori", "Jazz"].iter().enumerate() {
        create(
            "TopicSet",
            json!({"ID": id(2, n), "name": name, "IsActiveEntity": true}),
        )
        .await;
    }
    for (n, topics) in [&[0, 1][..], &[0], &[0, 1, 2]].iter().enumerate() {
        create(
            "ContactSet",
            json!({"ID": id(1, n), "name": format!("K{n}"), "IsActiveEntity": true}),
        )
        .await;
        for topic in topics.iter() {
            create(
                "LinkSet",
                json!({"ID": id(3, n * 10 + topic), "name": "l", "IsActiveEntity": true,
                       "contact_ID": id(1, n), "topic_ID": id(2, *topic)}),
            )
            .await;
        }
    }
    let hooks = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
        .with_actions(&ddic)
        .unwrap()
        .hooks()
        .into_iter()
        .chain(ScriptExtension::new(ScriptHooks::load(dir.path()).unwrap()).hooks());
    store = Extender::chain(store, hooks);
    let config = Arc::new(ServerConfig::defaults(ServerMode::Runtime));
    (AppState::new(store, config, ddic), dir)
}

async fn get(state: &AppState, set: &str, options: &[(&str, &str)]) -> (StatusCode, Value) {
    let query: Vec<_> = options
        .iter()
        .map(|(name, value)| format!("{name}={}", utf8_percent_encode(value, NON_ALPHANUMERIC)))
        .collect();
    let response = srv::router()
        .with_state(state.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/{set}?{}", query.join("&")))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

/// Themen der Kontakte, die auch das Thema Fiori haben.
const FACETS: &str = "filter(IsActiveEntity eq true and \
    contact/_Links/any(l:l/IsActiveEntity eq true and l/topic/name eq 'Fiori'))\
    /groupby((topic/name),aggregate(contact_ID with countdistinct as n))";

#[tokio::test]
async fn facets_with_counts() {
    let (state, _dir) = state(&[]).await;
    let (status, body) = get(
        &state,
        "LinkSet",
        &[
            ("$apply", FACETS),
            ("$orderby", "n desc,topic/name"),
            ("$top", "2"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "@odata.context": "/Service/$metadata#LinkSet(topic(name),n)",
            "value": [{"topic": {"name": "Fiori"}, "n": 2}, {"topic": {"name": "Rust"}, "n": 2}]
        })
    );
}

#[tokio::test]
async fn invalid_requests_are_rejected() {
    let (state, _dir) = state(&[]).await;
    let count = "aggregate($count as n)";
    for (set, options) in [
        ("LinkSet", vec![("$apply", "groupby((fehlt))")]),
        ("LinkSet", vec![("$apply", "concat(a,b)")]),
        (
            "LinkSet",
            vec![(
                "$apply",
                "filter(topic/_Links/x eq 1)/aggregate($count as n)",
            )],
        ),
        (
            "LinkSet",
            vec![("$apply", count), ("$filter", "name eq 'l'")],
        ),
        ("LinkSet", vec![("$apply", count), ("$count", "true")]),
        ("LinkSet", vec![("$apply", count), ("$orderby", "name")]),
        ("LinkSet/$count", vec![("$apply", count)]),
    ] {
        let (status, body) = get(&state, set, &options).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{set} {options:?}: {body}");
    }
}

#[tokio::test]
async fn scripts_restrict_counts() {
    let count = [("$apply", "aggregate($count as n)")];
    // before_read schraenkt auch Kennzahlen ein.
    let (state_, _dir) = state(&[(
        "Contact.rhai",
        r#"fn before_read(ctx) { ctx.query.filter = eq(prop("name"), text("K1")); ctx }"#,
    )])
    .await;
    let (status, body) = get(&state_, "ContactSet", &count).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["value"], json!([{"n": 1}]));
    // Ueber den Umweg der Zuordnung liefe es nicht.
    let (status, body) = get(&state_, "LinkSet", &[("$apply", FACETS)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.to_string().contains("ContactSet"), "{body}");
    let (status, _) = get(&state_, "LinkSet", &count).await;
    assert_eq!(status, StatusCode::OK);

    // after_read blendet Saetze erst nach dem Lesen aus.
    let (state_, _dir) = state(&[(
        "Topic.st",
        "PjlEntity subclass: Topic [ afterRead: ctx [ self name: '***' ] ]",
    )])
    .await;
    for (set, apply) in [("TopicSet", count[0].1), ("LinkSet", FACETS)] {
        let (status, body) = get(&state_, set, &[("$apply", apply)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{set}");
        assert!(body.to_string().contains("TopicSet"), "{body}");
    }
}
