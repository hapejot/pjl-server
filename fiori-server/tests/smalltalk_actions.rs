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
PjlEntity subclass: Order [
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
    std::fs::write(dir.path().join("Order.st"), ORDER_SCRIPT).unwrap();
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
        dir.path().join("Order.st"),
        "PjlEntity subclass: Order [\n    action_start: ctx [ ^ctx ]\n]\n",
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
        dir.path().join("Task.st"),
        r#"
PjlEntity subclass: Task [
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
    let smalltalk = dir.path().join("Task.st");
    std::fs::write(
        &smalltalk,
        "PjlEntity subclass: Task [\n    action_start: ctx [ ^ctx ]\n    action_unknown: ctx [ ^ctx ]\n    action_customer: ctx [ ^ctx ]\n]\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("Customer.rhai"),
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
    assert!(error.contains("Task: Aktion 'start'"), "{error}");
}

#[tokio::test]
async fn smalltalk_self_changes_reach_the_store() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("Order.st"),
        r#"
PjlEntity subclass: Order [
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

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn slow_script_does_not_block_other_tasks() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("Order.st"),
        "PjlEntity subclass: Order [ beforeCreate: ctx [ | i | i := 0. [i < 20000] whileTrue: [i := i + 1] ] ]",
    )
    .unwrap();
    let mut active = dictionary();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let mut store: Arc<dyn DraftDataStore> = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    for hook in SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap()).hooks() {
        store = fiori_server::hook::Extender::new(store, hook).unwrap();
    }
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let finished = done.clone();
    let script = tokio::spawn(async move {
        store.create_entity("OrderSet", &json!({})).await.unwrap();
        finished.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    // Der einzige Worker fuehrt das Skript aus; diese Aufgabe muss trotzdem laufen.
    let other = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        done.load(std::sync::atomic::Ordering::SeqCst)
    });
    assert!(!other.await.unwrap(), "die andere Aufgabe hat gewartet");
    script.await.unwrap();
}

#[tokio::test]
async fn unavailable_action_is_hidden_and_rejected() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("Order.st"),
        "PjlEntity subclass: Order [ action_start: ctx [ self status: 'started' ] action_bad: ctx [ ^ctx ] ]",
    )
    .unwrap();
    let mut model = serde_json::to_value(dictionary()).unwrap();
    model["entities"][0]["actions"][0]["available_if"] =
        json!({"field": "status", "equals": "planned"});
    let ddic: DataDictionary = serde_json::from_value(model).unwrap();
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
        .create_entity(
            "OrderSet",
            &json!({"name": "A", "status": "planned", "IsActiveEntity": true}),
        )
        .await
        .unwrap();
    let state = AppState::new(
        store,
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    )
    .with_extensions(vec![Arc::new(extension)]);

    let (_, metadata) = request(&state, Method::GET, "/$metadata").await;
    assert!(
        metadata.contains("<Ne><Path>status</Path><String>planned</String></Ne>"),
        "{metadata}"
    );
    let uri = format!(
        "/OrderSet(ID={},IsActiveEntity=true)/Service.start",
        created.id()
    );
    let (status, body) = request(&state, Method::POST, &uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(&state, Method::POST, &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("'Start' geht nur, wenn Status planned ist"),
        "{body}"
    );
}

/// Mehrere Werte einer Festwertliste: Metadaten und Pruefung verwenden die ID des Eintrags.
#[tokio::test]
async fn action_is_available_for_several_list_values() {
    const LIST: &str = "1f057ed4-cc46-48f4-87ef-f005e060063b";
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("Order.st"),
        "PjlEntity subclass: Order [ action_start: ctx [ self at: 'status' put: 'started' ] action_bad: ctx [ ^ctx ] ]",
    )
    .unwrap();
    let mut model = serde_json::to_value(dictionary()).unwrap();
    model["entities"][0]["actions"][0]["available_if"] =
        json!({"field": "status", "in": ["planned", "waiting", null]});
    model["entities"][0]["fields"][1]["Atom"]["value_list"] =
        json!({"FieldValueList": {"list_id": LIST, "prefer_dialog": false}});
    model["value_lists"] = json!([{"id": LIST, "name": "OrderStatus", "values": [
        {"code": "planned", "label": "Geplant"}, {"code": "waiting", "label": "Wartet"},
        {"code": "started", "label": "Begonnen"}]}]);
    let mut ddic: DataDictionary = serde_json::from_value(model).unwrap();
    ddic.apply_value_list_lookups().unwrap();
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
    let state = AppState::new(
        store.clone(),
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    )
    .with_extensions(vec![Arc::new(extension)]);

    let id = |code: &str| spec::value_list::entry_id(LIST, code).to_string();
    let term =
        |op: &str, path: &str, value: &str| format!("<{op}><Path>{path}</Path>{value}</{op}>");
    let [planned, waiting] = ["planned", "waiting"].map(|c| format!("<String>{}</String>", id(c)));
    let nested = |op: &str, join: &str, path: &str| {
        format!(
            "<{join}><{join}>{}{}</{join}>{}</{join}>",
            term(op, path, &planned),
            term(op, path, &waiting),
            term(op, path, "<Null/>")
        )
    };
    let (_, metadata) = request(&state, Method::GET, "/$metadata").await;
    for expected in [
        nested("Eq", "Or", "in/status_ID"),
        nested("Ne", "And", "status_ID"),
    ] {
        assert!(metadata.contains(&expected), "{expected} fehlt: {metadata}");
    }

    for (value, allowed) in [
        (json!(id("planned")), true),
        (json!(id("waiting")), true),
        (Value::Null, true),
        (json!(id("started")), false),
    ] {
        let created = store
            .create_entity(
                "OrderSet",
                &json!({"name": "A", "status_ID": value, "IsActiveEntity": true}),
            )
            .await
            .unwrap();
        let uri = format!(
            "/OrderSet(ID={},IsActiveEntity=true)/Service.start",
            created.id()
        );
        let (status, body) = request(&state, Method::POST, &uri).await;
        if allowed {
            assert_eq!(status, StatusCode::OK, "{value}: {body}");
            assert!(body.contains(&id("started")), "{body}");
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(
                body.contains("'Start' geht nur, wenn Status Geplant, Wartet oder leer ist"),
                "{body}"
            );
        }
    }
}
