//! `$search` ueber HTTP: Liste, `$count`, Navigation, `$batch`, Wertehilfe und Metadaten.

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use data_store::{DataStore, EntityKey, StaticSchema};
use fiori_server::{
    AppState, batch,
    config::{ServerConfig, ServerMode},
    srv,
};
use serde_json::{Value, json};
use spec::{
    AtomValueList, EntitySpec, FieldSpec, Relationship, data_dictionary::DataDictionary,
    package::Package,
};
use sqlite_relational_store::RelationalStore;
use tower::ServiceExt;

const PROJECT: &str = "10000000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "10000000-0000-4000-8000-000000000002";

fn dictionary() -> DataDictionary {
    let text = |name: &str| FieldSpec::string(name, name, 80);
    let mut ddic = DataDictionary::empty();
    ddic.add_package(Package::new("test"));
    ddic.add_entity(
        EntitySpec::new("Project", "test", "Projects")
            .without_audit()
            .field(text("name"))
            .field(text("city"))
            .field(FieldSpec::atom("size", "Size", "Edm.Int32")),
    );
    ddic.add_entity(
        EntitySpec::new("Task", "test", "Tasks")
            .without_audit()
            .field(text("name")),
    );
    let mut note = EntitySpec::new("Note", "test", "Notes")
        .without_audit()
        .field(text("name"))
        .field(text("internal"))
        .field(
            FieldSpec::atom("project_name", "Project", "Edm.String")
                .with_value_list(AtomValueList::entity_ref("ProjectSet", "name", None).dialog()),
        )
        .field(
            FieldSpec::atom("secret_name", "Secret", "Edm.String")
                .with_value_list(AtomValueList::entity_ref("SecretSet", "name", None).dialog()),
        );
    note.set_search_fields(Some(vec!["name".into()]));
    ddic.add_entity(note);
    let mut secret = EntitySpec::new("Secret", "test", "Secrets")
        .without_audit()
        .field(text("name"));
    secret.set_search_fields(Some(vec![]));
    ddic.add_entity(secret);
    ddic.add_relationship(
        Relationship::new("project_tasks", "test")
            .with_one("Project", "_Tasks")
            .with_many("Task", "project")
            .owned(),
    );
    ddic
}

async fn app() -> AppState {
    let base = dictionary();
    let mut active = base.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let store = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    for (set, body) in [
        (
            "ProjectSet",
            json!({"ID": PROJECT, "name": "Alpha Portal", "city": "Köln", "size": 42}),
        ),
        (
            "ProjectSet",
            json!({"ID": OTHER_PROJECT, "name": "Beta Portal", "city": "Berlin"}),
        ),
        ("ProjectSet", json!({"name": "ÄRGER 100%"})),
        ("TaskSet", json!({"name": "Plan", "project_ID": PROJECT})),
        ("TaskSet", json!({"name": "Test", "project_ID": PROJECT})),
        (
            "TaskSet",
            json!({"name": "Plan", "project_ID": OTHER_PROJECT}),
        ),
        ("NoteSet", json!({"name": "Public", "internal": "hidden"})),
    ] {
        let mut body = body;
        body["IsActiveEntity"] = json!(true);
        store.create_entity(set, &body).await.unwrap();
    }
    AppState::new(
        store,
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        base,
    )
}

async fn send(state: &AppState, request: Request<Body>) -> (StatusCode, String) {
    let response = batch::router(srv::router(), state.clone())
        .with_state(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

async fn get(state: &AppState, uri: &str) -> (StatusCode, String) {
    send(state, Request::get(uri).body(Body::empty()).unwrap()).await
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b if b.is_ascii_alphanumeric() => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// Namen der Treffer; prueft nebenbei, dass `@odata.count` dazu passt.
async fn names(state: &AppState, path: &str, search: &str, options: &str) -> Vec<String> {
    let uri = format!(
        "{path}?$search={}&$count=true&$orderby=name{options}",
        encode(search)
    );
    let (status, body) = get(state, &uri).await;
    assert_eq!(status, StatusCode::OK, "{search}: {body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    let rows = body["value"].as_array().unwrap();
    assert_eq!(body["@odata.count"], rows.len(), "{search}");
    rows.iter()
        .map(|row| row["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn search_matches_text_fields_case_insensitively() {
    let state = app().await;
    for (search, expected) in [
        ("portal", vec!["Alpha Portal", "Beta Portal"]),
        (r#""ALPHA""#, vec!["Alpha Portal"]),
        // Begriffe duerfen in verschiedenen Feldern stehen.
        (r#""portal" "berlin""#, vec!["Beta Portal"]),
        (r#""alpha portal""#, vec!["Alpha Portal"]),
        (r#""portal alpha""#, vec![]),
        ("köln OR ärger", vec!["Alpha Portal", "ÄRGER 100%"]),
        // Auch Saetze mit leerem Feld (hier `city`) erfuellen NOT.
        ("NOT portal", vec!["ÄRGER 100%"]),
        // Kein Platzhalter und keine Suche in Zahlenfeldern.
        ("%", vec!["ÄRGER 100%"]),
        ("42", vec![]),
        ("' OR '1'='1", vec![]),
        ("zzz", vec![]),
        // Operator ohne Begriff ist ein Suchwort ("Portal" enthaelt "or").
        ("portal OR", vec!["Alpha Portal", "Beta Portal"]),
        ("ärger OR", vec![]),
        ("AND", vec![]),
    ] {
        assert_eq!(
            names(&state, "/ProjectSet", search, "").await,
            expected,
            "{search}"
        );
    }
    assert_eq!(names(&state, "/ProjectSet", " ", "").await.len(), 3);
}

#[tokio::test]
async fn search_combines_with_filter_paging_and_count() {
    let state = app().await;
    assert_eq!(
        names(
            &state,
            "/ProjectSet",
            "portal",
            "&$filter=city%20eq%20%27Berlin%27%20or%20city%20eq%20%27Bonn%27"
        )
        .await,
        ["Beta Portal"]
    );
    let (_, count) = get(&state, "/ProjectSet/$count?$search=portal").await;
    assert_eq!(count, "2");
    let (_, body) = get(
        &state,
        "/ProjectSet?$search=portal&$count=true&$orderby=name&$top=1&$skip=1",
    )
    .await;
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["@odata.count"], 2);
    assert_eq!(body["value"].as_array().unwrap().len(), 1);
    assert_eq!(body["value"][0]["name"], "Beta Portal");
}

#[tokio::test]
async fn search_finds_draft_instead_of_shadowed_active_record() {
    let state = app().await;
    state
        .store
        .draft_edit("ProjectSet", &EntityKey::new_active(PROJECT))
        .await
        .unwrap();
    state
        .store
        .patch_entity(
            "ProjectSet",
            &EntityKey::new_active(PROJECT).sibling(),
            &json!({"name": "Gamma"}),
        )
        .await
        .unwrap();
    assert_eq!(names(&state, "/ProjectSet", "gamma", "").await, ["Gamma"]);
    assert!(names(&state, "/ProjectSet", "alpha", "").await.is_empty());
}

#[tokio::test]
async fn search_stays_within_the_parent_of_a_navigation() {
    let state = app().await;
    let path = format!("/ProjectSet(ID={PROJECT},IsActiveEntity=true)/_Tasks");
    assert_eq!(names(&state, &path, "plan", "").await, ["Plan"]);
    assert_eq!(names(&state, "/TaskSet", "plan", "").await.len(), 2);
}

#[tokio::test]
async fn search_and_filter_work_inside_expand() {
    let state = app().await;
    let tasks = |project: &Value| -> Vec<String> {
        let mut names: Vec<String> = project["_Tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| task["name"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        names
    };
    let single = format!("/ProjectSet(ID={PROJECT},IsActiveEntity=true)");
    for (options, expected) in [
        ("$search=PLAN", vec!["Plan"]),
        ("$search=plan%20OR%20test", vec!["Plan", "Test"]),
        // Trennzeichen innerhalb einer Phrase gehoeren zum Suchtext.
        ("$search=%22plan%3B%20%28x%22;$select=name", vec![]),
        ("$filter=name%20eq%20%27Test%27", vec!["Test"]),
        ("$search=plan;$filter=name%20eq%20%27Test%27", vec![]),
        ("$select=name", vec!["Plan", "Test"]),
        ("$orderby=name%20desc;$top=1", vec!["Test"]),
        ("$orderby=name;$skip=1;$top=5", vec!["Test"]),
        (
            "$search=plan%20OR%20test;$orderby=name;$top=1",
            vec!["Plan"],
        ),
    ] {
        let (status, body) = get(&state, &format!("{single}?$expand=_Tasks({options})")).await;
        assert_eq!(status, StatusCode::OK, "{options}: {body}");
        let project: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(tasks(&project), expected, "{options}");
    }

    // In der Liste bleibt der Satz stehen, nur die Unterliste wird eingeschraenkt.
    let (_, body) = get(
        &state,
        "/ProjectSet?$search=portal&$orderby=name&$expand=_Tasks($search=test)",
    )
    .await;
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(tasks(&body["value"][0]), ["Test"]);
    assert!(tasks(&body["value"][1]).is_empty());

    let nested = "$select=ID;$expand=project($select=name)";
    let (_, body) = get(&state, &format!("{single}?$expand=_Tasks({nested})")).await;
    let body: Value = serde_json::from_str(&body).unwrap();
    let task = &body["_Tasks"][0];
    assert!(task.get("name").is_none(), "{task}");
    assert_eq!(task["project"]["name"], "Alpha Portal");
    assert!(task["project"].get("city").is_none(), "{task}");

    let nested = "$count=true;$top=1;$orderby=name;$expand=project($expand=_Tasks($search=test))";
    let (status, body) = get(&state, &format!("{single}?$expand=_Tasks({nested})")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["_Tasks@odata.count"], 2, "{body}");
    assert_eq!(tasks(&body), ["Plan"]);
    let project = &body["_Tasks"][0]["project"];
    assert_eq!(project["name"], "Alpha Portal");
    assert_eq!(tasks(project), ["Test"]);

    let (status, _) = get(
        &state,
        &format!("{single}?$expand=_Tasks($search=%22offen)"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn search_works_in_batch() {
    let state = app().await;
    let body = "--b\r\nContent-Type: application/http\r\nContent-Transfer-Encoding: binary\r\n\r\n\
        GET ProjectSet?$search=%22portal%22%20%22k%C3%B6ln%22 HTTP/1.1\r\nAccept: application/json\r\n\r\n\r\n--b--\r\n";
    let (status, body) = send(
        &state,
        Request::post("/$batch")
            .header("content-type", "multipart/mixed; boundary=b")
            .body(Body::from(body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Alpha Portal"), "{body}");
    assert!(!body.contains("Beta Portal"), "{body}");
}

#[tokio::test]
async fn search_fields_restrict_or_disable_the_search() {
    let state = app().await;
    assert_eq!(names(&state, "/NoteSet", "public", "").await, ["Public"]);
    assert!(names(&state, "/NoteSet", "hidden", "").await.is_empty());
    let (status, body) = get(&state, "/SecretSet?$search=x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = get(&state, "/ProjectSet?$search=%22offen").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn metadata_announces_where_search_is_available() {
    let state = app().await;
    let (status, xml) = get(&state, "/$metadata").await;
    assert_eq!(status, StatusCode::OK, "{xml}");
    let restricted: Vec<&str> = xml
        .split("<Annotations Target=\"")
        .filter(|block| block.contains("SearchRestrictions"))
        .map(|block| block.split('"').next().unwrap())
        .collect();
    assert_eq!(restricted, ["Service.EntityContainer/SecretSet"]);

    let search_supported = |property: &str| {
        xml.split(&format!("<Annotations Target=\"Service.{property}\">"))
            .nth(1)
            .unwrap()
            .split("</Annotations>")
            .next()
            .unwrap()
            .contains(r#"Property="SearchSupported" Bool="true""#)
    };
    assert!(search_supported("Note/project_name"));
    assert!(!search_supported("Note/secret_name"));
    assert!(search_supported("Task/project_ID"));
}

/// `$select` ueber HTTP, in der Liste und in `$expand`.
#[tokio::test]
async fn select_star_returns_all_fields_and_unknown_fields_are_rejected() {
    let state = app().await;
    let (status, body) = get(&state, "/ProjectSet?$select=*&$search=alpha").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["value"][0]["city"], "Köln");
    assert!(body["value"][0].get("*").is_none(), "{body}");

    for uri in [
        "/ProjectSet?$select=name,gibtsnicht",
        "/ProjectSet?$expand=_Tasks($select=gibtsnicht)",
    ] {
        let (status, body) = get(&state, uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert!(body.contains("gibtsnicht"), "{body}");
    }
}

/// `$select` beim Lesen eines einzelnen Satzes, direkt und ueber eine Navigation.
#[tokio::test]
async fn select_limits_a_single_record() {
    let state = app().await;
    let single = format!("/ProjectSet(ID={PROJECT},IsActiveEntity=true)");
    let read = async |uri: String| -> Value {
        let (status, body) = get(&state, &uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        serde_json::from_str(&body).unwrap()
    };

    let project = read(format!("{single}?$select=name")).await;
    assert_eq!(project["name"], "Alpha Portal");
    assert_eq!(project["ID"], PROJECT);
    assert_eq!(project["IsActiveEntity"], true);
    assert!(project["@odata.context"].is_string());
    for hidden in ["city", "size", "_Tasks"] {
        assert!(project.get(hidden).is_none(), "{hidden}: {project}");
    }

    for options in ["", "?$select=*"] {
        let project = read(format!("{single}{options}")).await;
        assert_eq!(project["city"], "Köln", "{options}");
        assert!(project.get("*").is_none());
    }

    // Eine Navigation erscheint nur mit `$expand`.
    let project = read(format!("{single}?$select=name,_Tasks")).await;
    assert!(project.get("_Tasks").is_none(), "{project}");
    let project = read(format!("{single}?$select=name&$expand=_Tasks($count=true)")).await;
    assert_eq!(project["_Tasks"].as_array().unwrap().len(), 2);
    assert_eq!(project["_Tasks@odata.count"], 2);
    assert!(project.get("city").is_none(), "{project}");

    // Der Fremdschluessel ist nicht ausgewaehlt, die Zuordnung wird trotzdem geprueft.
    let tasks = read(format!("{single}/_Tasks?$select=name")).await;
    let task = tasks["value"][0]["ID"].as_str().unwrap().to_string();
    let uri = format!("{single}/_Tasks(ID={task},IsActiveEntity=true)?$select=name");
    let task = read(uri).await;
    assert!(task["name"].is_string());
    assert!(task.get("project_ID").is_none(), "{task}");
    let project = read(format!(
        "/TaskSet(ID={},IsActiveEntity=true)/project?$select=city",
        task["ID"].as_str().unwrap()
    ))
    .await;
    assert_eq!(project["city"], "Köln");
    assert!(project.get("name").is_none(), "{project}");

    let (status, body) = get(&state, &format!("{single}?$select=gibtsnicht")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}
