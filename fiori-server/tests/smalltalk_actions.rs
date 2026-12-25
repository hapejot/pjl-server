use std::sync::Arc;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use data_store::{DataStore, DraftDataStore, StaticSchema};
use fiori_server::{
    AppState,
    config::{ServerConfig, ServerMode},
    extension::{Extension, ensure_actions_bound},
    script::ScriptExtension,
    smalltalk::SmalltalkExtension,
    srv,
};
use script_hooks::ScriptHooks;
use serde_json::{Value, json};
use smalltalk_hooks::SmalltalkHooks;
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tempfile::TempDir;
use tower::ServiceExt;

const ORDER_SCRIPT: &str = r#"
PjlEntity subclass: OrderSet [
    action_start: ctx [
        (ctx record at: 'status') = 'planned'
            ifFalse: [self error: 'already started'].
        ctx patch: (PjlJsonObject basicNew).
        ctx patch initialize.
        ctx patch at: 'status' put: 'started'.
        ^ctx
    ]
    action_bad: ctx [
        ctx patch: (PjlJsonObject basicNew).
        ctx patch initialize.
        ctx patch at: 'ID' put: 'other'.
        ^ctx
    ]
]
"#;

fn dictionary() -> DataDictionary {
    serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [{
            "name": "Order", "package": "test", "type_name_plural": "Orders",
            "fields": [
                {"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}},
                {"Atom": {"name": "status", "label": "Status", "edm_type": "Edm.String"}}
            ],
            "actions": [
                {"name": "start", "label": "Start", "header": true},
                {"name": "bad", "label": "Bad"}
            ]
        }],
        "relationships": [], "apps": []
    }))
    .unwrap()
}

async fn request(state: &AppState, method: Method, path: &str) -> (StatusCode, String) {
    let response = srv::router()
        .with_state(state.clone())
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn smalltalk_action_patches_status_in_store() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("OrderSet.st"), ORDER_SCRIPT).unwrap();
    let ddic = dictionary();
    let extension = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
        .with_actions(&ddic)
        .unwrap();
    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let store = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    let created = store
        .create_entity("OrderSet", &json!({"name": "A", "status": "planned"}))
        .await
        .unwrap();
    let key = created.key();
    store.draft_activate("OrderSet", &key).await.unwrap();
    let state = AppState::new(
        store.clone(),
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    )
    .with_extensions(vec![Arc::new(extension)]);

    let (status, metadata) = request(&state, Method::GET, "/$metadata").await;
    assert_eq!(status, StatusCode::OK);
    assert!(metadata.contains("<Action Name=\"start\""));

    let active_key = data_store::EntityKey::new(key.id.clone(), true);
    let uri = format!("/OrderSet(ID={},IsActiveEntity=true)/Service.start", key.id);
    let (status, body) = request(&state, Method::POST, &uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["status"],
        "started"
    );
    let stored = store
        .read_entity("OrderSet", &active_key, &odata::query::ODataQuery::new())
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(stored).unwrap()["status"], "started");

    let (status, body) = request(&state, Method::POST, &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("already started"), "{body}");

    let (status, body) = request(
        &state,
        Method::POST,
        &format!("/OrderSet(ID={},IsActiveEntity=true)/Service.bad", key.id),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("'ID'"), "{body}");
}

#[test]
fn missing_smalltalk_action_method_is_rejected() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("OrderSet.st"),
        "PjlEntity subclass: OrderSet [\n    action_start: ctx [ ^ctx ]\n]\n",
    )
    .unwrap();
    let result = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
        .with_actions(&dictionary());
    assert!(result.err().unwrap().to_string().contains("action_bad"));
}

const STATUS_LIST: &str = "26ab814e-7770-5cd7-a984-67a8b2e9180b";

/// Wie im Workbench-Projekt: `status` hat eine Festwertliste und wird im
/// aktiven Modell zum Lookup mit Spalte `status_ID`.
fn value_list_dictionary() -> DataDictionary {
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "value_lists": [{"name": "TaskStatus", "id": STATUS_LIST, "values": [
            {"code": "open", "label": "Offen", "sort": 1},
            {"code": "in_progress", "label": "In Arbeit", "sort": 2}
        ]}],
        "entities": [
            {"name": "Task", "package": "test", "type_name_plural": "Tasks",
             "fields": [
                {"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}},
                {"Atom": {"name": "status", "label": "Status", "edm_type": "Edm.String",
                    "value_list": {"FieldValueList": {"list_id": STATUS_LIST, "prefer_dialog": false}}}}
             ],
             "actions": [
                {"name": "start", "label": "Start"},
                {"name": "unknown", "label": "Unknown"},
                {"name": "customer", "label": "Customer"}
             ]},
            {"name": "Customer", "package": "test", "type_name_plural": "Customers",
             "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}]}
        ],
        "relationships": [], "apps": []
    }))
    .unwrap();
    ddic.apply_value_list_lookups().unwrap();
    ddic
}

#[tokio::test]
async fn smalltalk_action_sets_value_list_field_by_code() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("TaskSet.st"),
        r#"
PjlEntity subclass: TaskSet [
    action_start: ctx [
        ctx patch: (PjlJsonObject basicNew).
        ctx patch initialize.
        ctx patch at: 'status' put: 'in_progress'.
        ^ctx
    ]
    action_unknown: ctx [
        ctx patch: (PjlJsonObject basicNew).
        ctx patch initialize.
        ctx patch at: 'status' put: 'active'.
        ^ctx
    ]
    action_customer: ctx [ ^ctx ]
]
"#,
    )
    .unwrap();
    let base = value_list_dictionary();
    let extension = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
        .with_actions(&base)
        .unwrap();
    let mut active = base.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let store = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    fiori_server::server::seed_value_lists(store.as_ref(), &active)
        .await
        .unwrap();
    let created = store
        .create_entity("TaskSet", &json!({"name": "A"}))
        .await
        .unwrap();
    let key = created.key();
    store.draft_activate("TaskSet", &key).await.unwrap();
    let state = AppState::new(
        store.clone(),
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        base,
    )
    .with_extensions(vec![Arc::new(extension)]);

    let task = format!("/TaskSet(ID={},IsActiveEntity=true)", key.id);
    let (status, body) = request(&state, Method::POST, &format!("{task}/Service.start")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(
        &state,
        Method::GET,
        &format!("{task}?$expand=status($select=value)"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["status"]["value"],
        "in_progress"
    );

    let (status, body) = request(&state, Method::POST, &format!("{task}/Service.unknown")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("erlaubt: open, in_progress"), "{body}");
}

#[test]
fn rhai_and_smalltalk_actions_coexist() {
    let dir = TempDir::new().unwrap();
    let smalltalk = dir.path().join("TaskSet.st");
    std::fs::write(
        &smalltalk,
        "PjlEntity subclass: TaskSet [\n    action_start: ctx [ ^ctx ]\n    action_unknown: ctx [ ^ctx ]\n    action_customer: ctx [ ^ctx ]\n]\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("CustomerSet.rhai"),
        "fn beforeCreate(ctx) { ctx }",
    )
    .unwrap();
    let ddic = value_list_dictionary();
    let extensions = || -> Vec<Arc<dyn Extension>> {
        let smalltalk = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
            .with_actions(&ddic)
            .unwrap();
        let rhai = ScriptExtension::new(ScriptHooks::load(dir.path()).unwrap())
            .with_actions(&ddic)
            .unwrap();
        vec![Arc::new(smalltalk), Arc::new(rhai)]
    };
    ensure_actions_bound(&ddic, &extensions()).unwrap();

    std::fs::remove_file(&smalltalk).unwrap();
    let error = ensure_actions_bound(&ddic, &extensions())
        .unwrap_err()
        .to_string();
    assert!(error.contains("TaskSet: Aktion 'start'"), "{error}");
}

#[tokio::test]
async fn smalltalk_self_changes_reach_the_store() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("OrderSet.st"),
        r#"
PjlEntity subclass: OrderSet [
    beforeCreate: ctx [ self status = nil ifTrue: [self status: 'planned'] ]
    beforeDraftActivate: ctx [
        self name = nil ifTrue: [self error: 'Name fehlt'].
        self name: self name, ' (', self status, ')'
    ]
    action_start: ctx [ self status: 'started' ]
    action_bad: ctx [ self at: 'ID' put: 'other' ]
]
"#,
    )
    .unwrap();
    let ddic = dictionary();
    let extension = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
        .with_actions(&ddic)
        .unwrap();
    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let mut store: Arc<dyn DraftDataStore> = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    for hook in extension.hooks() {
        store = fiori_server::hook::Extender::new(store, hook).unwrap();
    }

    let unnamed = store.create_entity("OrderSet", &json!({})).await.unwrap();
    let error = store
        .draft_activate("OrderSet", &unnamed.key())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Name fehlt"), "{error}");

    let key = store
        .create_entity("OrderSet", &json!({"name": "A"}))
        .await
        .unwrap()
        .key();
    let result = store.draft_activate("OrderSet", &key).await.unwrap();
    assert_eq!(result["name"], "A (planned)");
    let state = AppState::new(
        store.clone(),
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    )
    .with_extensions(vec![Arc::new(extension)]);
    let uri = format!("/OrderSet(ID={},IsActiveEntity=true)", key.id);
    let (status, body) = request(&state, Method::POST, &format!("{uri}/Service.start")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(&state, Method::GET, &uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(stored["name"], "A (planned)");
    assert_eq!(stored["status"], "started");
}
