//! JSON-Import ueber HTTP: Definition pflegen, Datei senden, Bericht lesen.

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
    routing::get,
};
use data_store::StaticSchema;
use fiori_server::{
    AppState,
    config::{ServerConfig, ServerMode},
    extension::Extension,
    flp,
    hook::Extender,
    json_import::service::JsonImportExtension,
    srv,
    system_user::ensure_default_user,
};
use jq_sandbox::{Limits, Sandbox};
use serde_json::{Value, json};
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tower::ServiceExt;

fn dictionary() -> DataDictionary {
    serde_json::from_value(json!({
        "packages": [{"name": "crm"}],
        "entities": [{"name": "Account", "package": "crm", "type_name_plural": "Accounts",
            "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}]}],
        "relationships": [],
        "apps": []
    }))
    .unwrap()
}

async fn app() -> Router {
    app_for(dictionary()).await
}

async fn app_for(mut ddic: DataDictionary) -> Router {
    ddic.inject_json_import().unwrap();
    ddic.inject_system_user();
    ddic.apply_value_list_lookups().unwrap();
    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let store = RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
        .await
        .unwrap();
    ensure_default_user(&store).await.unwrap();
    let sandbox = Sandbox::new(env!("CARGO_BIN_EXE_pjl-runtime"), Limits::default());
    let extension = JsonImportExtension::new(&ddic, sandbox);
    let store = Extender::chain(Arc::new(store), extension.hooks());
    let config = Arc::new(ServerConfig::defaults(ServerMode::Runtime));
    let state = AppState::new(store, config, ddic);
    Router::new()
        .nest("/Service", srv::router().with_state(state.clone()))
        .merge(extension.routes(state))
}

async fn send(app: &Router, method: Method, uri: &str, body: impl ToString) -> (StatusCode, Value) {
    send_as(app, method, uri, body, "application/json").await
}

async fn send_as(
    app: &Router,
    method: Method,
    uri: &str,
    body: impl ToString,
    content_type: &str,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", content_type)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes).into_owned()));
    (status, body)
}

fn accounts() -> Value {
    json!({"name": "Firmen", "target_entity": "Account", "match_fields": "lower(name)",
           "script": "[.rows[] | {name: .Firma}]", "IsActiveEntity": true})
}

async fn create(app: &Router, definition: Value) -> (StatusCode, Value) {
    send(app, Method::POST, "/Service/JsonImportSet", definition).await
}

#[tokio::test]
async fn check_then_run() {
    let app = app().await;
    let (status, definition) = create(&app, accounts()).await;
    assert_eq!(status, StatusCode::CREATED, "{definition}");
    let id = definition["ID"].as_str().unwrap();
    let file = json!({"rows": [{"Firma": "Muster GmbH"}, {"Firma": "Süd AG"}, {"Firma": null}]});
    let expected = |mode: &str, created: usize, unchanged: usize| {
        json!({"mode": mode, "created": created, "updated": 0, "unchanged": unchanged,
               "duplicates": 0, "failed": 1,
               "errors": [{"row": 3, "message": "Abgleichfelder sind leer"}]})
    };
    for (mode, created, unchanged) in [("check", 2, 0), ("run", 2, 0), ("run", 0, 2)] {
        let uri = format!("/import/{id}?mode={mode}");
        let (status, report) = send(&app, Method::POST, &uri, &file).await;
        assert_eq!(
            (status, report),
            (StatusCode::OK, expected(mode, created, unchanged))
        );
    }
    let (_, stored) = send(&app, Method::GET, "/Service/AccountSet", "").await;
    assert_eq!(stored["value"].as_array().unwrap().len(), 2);
}

/// Kontakte mit dem Modell aus `poc-crm`: Die Datei nennt die Firma beim Namen.
#[tokio::test]
async fn contacts_are_linked_to_their_accounts() {
    let model = serde_json::from_str(include_str!("../../poc-crm/ddic.json")).unwrap();
    let app = app_for(model).await;
    let mut imports = Vec::new();
    for (name, target, match_fields, script) in [
        (
            "Firmen",
            "Account",
            "lower(name)",
            "[.Kunden.rows[] | {name: .Firma} | select(.name)] | unique",
        ),
        (
            "Kontakte",
            "Contact",
            "lower(name), lower(account_ID)",
            "[.Kunden.rows[] | select(.Name) | {name: .Name, account_ID: .Firma, phone: .Telefon}]",
        ),
    ] {
        let definition = json!({"name": name, "target_entity": target,
            "match_fields": match_fields, "script": script, "IsActiveEntity": true});
        let (status, definition) = create(&app, definition).await;
        assert_eq!(status, StatusCode::CREATED, "{definition}");
        imports.push(format!("/import/{}", definition["ID"].as_str().unwrap()));
    }
    let [accounts, contacts] = imports.try_into().unwrap();
    // Anna Muster gibt es in zwei Firmen, das sind zwei Kontakte.
    let mut file = json!({"Kunden": {"rows": [
        {"Firma": "Muster GmbH", "Name": "Anna Muster", "Telefon": "111"},
        {"Firma": "Muster GmbH", "Name": "Bernd Beispiel", "Telefon": 222},
        {"Firma": "Süd AG", "Name": "Anna Muster", "Telefon": null},
        {"Firma": "Süd AG", "Name": null},
        {"Firma": null, "Name": "Ohne Firma"},
    ]}});
    let import = async |uri: &str, mode: &str, file: &Value| {
        let uri = format!("{uri}?mode={mode}");
        let (status, report) = send(&app, Method::POST, &uri, file).await;
        assert_eq!(status, StatusCode::OK, "{report}");
        let counts = ["created", "updated", "unchanged", "failed"]
            .map(|field| report[field].as_u64().unwrap());
        (counts, report["errors"].clone())
    };
    // Kontakt -> (Firma, Telefon), sortiert.
    let stored = async || {
        let uri = "/Service/ContactSet?$expand=account";
        let (status, answer) = send(&app, Method::GET, uri, "").await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let mut contacts: Vec<_> = answer["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| json!([c["name"], c["account"]["name"], c["phone"]]))
            .collect();
        contacts.sort_by_key(Value::to_string);
        json!(contacts)
    };

    // Ohne die Firmen lassen sich die Kontakte nicht zuordnen.
    let (counts, errors) = import(&contacts, "check", &file).await;
    assert_eq!(counts, [1, 0, 0, 3], "{errors}");
    assert!(
        errors[0]["message"]
            .as_str()
            .unwrap()
            .contains("Muster GmbH"),
        "{errors}"
    );

    assert_eq!(import(&accounts, "run", &file).await.0, [2, 0, 0, 0]);
    assert_eq!(import(&contacts, "check", &file).await.0, [4, 0, 0, 0]);
    assert_eq!(stored().await, json!([]), "der Probelauf schreibt nichts");
    assert_eq!(import(&contacts, "run", &file).await.0, [4, 0, 0, 0]);
    let mut expected = json!([
        ["Anna Muster", "Muster GmbH", "111"],
        ["Anna Muster", "Süd AG", null],
        ["Bernd Beispiel", "Muster GmbH", "222"],
        ["Ohne Firma", null, null],
    ]);
    assert_eq!(stored().await, expected);

    // Zweiter Lauf: nur die neue Telefonnummer aendert sich, die Schreibweise der Namen nicht.
    file["Kunden"]["rows"][0]["Telefon"] = json!("999");
    file["Kunden"]["rows"][0]["Name"] = json!("ANNA MUSTER");
    file["Kunden"]["rows"][0]["Firma"] = json!("MUSTER GMBH");
    assert_eq!(import(&contacts, "run", &file).await.0, [0, 1, 3, 0]);
    expected[0][2] = json!("999");
    assert_eq!(stored().await, expected);
}

#[tokio::test]
async fn simultaneous_imports_create_no_duplicates() {
    let app = app().await;
    let (_, definition) = create(&app, accounts()).await;
    let uri = format!("/import/{}?mode=run", definition["ID"].as_str().unwrap());
    let file = json!({"rows": [{"Firma": "A"}, {"Firma": "B"}]});
    let (first, second) = tokio::join!(
        send(&app, Method::POST, &uri, &file),
        send(&app, Method::POST, &uri, &file)
    );
    let created = |answer: &(StatusCode, Value)| answer.1["created"].as_u64().unwrap();
    assert_eq!(created(&first) + created(&second), 2);
}

#[tokio::test]
async fn unsuitable_requests_are_rejected() {
    let app = app().await;
    let (_, definition) = create(&app, accounts()).await;
    let id = definition["ID"].as_str().unwrap();
    let import = format!("/import/{id}?mode=check");
    let unknown = "/import/79714635-4b3e-51a6-be78-dc009beb5f3c?mode=check";
    for (uri, body, expected) in [
        (format!("/import/{id}"), "{}", StatusCode::BAD_REQUEST),
        (
            format!("/import/{id}?mode=los"),
            "{}",
            StatusCode::BAD_REQUEST,
        ),
        ("/import/x?mode=check".into(), "{}", StatusCode::BAD_REQUEST),
        (unknown.into(), "{}", StatusCode::NOT_FOUND),
        (import.clone(), "kein json", StatusCode::BAD_REQUEST),
        (import.clone(), "", StatusCode::BAD_REQUEST),
        (import.clone(), "{}", StatusCode::BAD_REQUEST),
    ] {
        let (status, answer) = send(&app, Method::POST, &uri, body).await;
        assert_eq!(status, expected, "{uri} {body}: {answer}");
        assert!(answer["error"]["message"].is_string(), "{answer}");
    }
    let (status, _) = send_as(&app, Method::POST, &import, "{}", "text/plain").await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    // Mehr als die Vorgabe von axum (2 MB) geht, mehr als 20 MB nicht.
    let file = |megabytes: usize| {
        json!({"rows": [{"Firma": "A"}], "mehr": "x".repeat(megabytes * 1024 * 1024)}).to_string()
    };
    let (status, answer) = send(&app, Method::POST, &import, file(3)).await;
    assert_eq!((status, &answer["created"]), (StatusCode::OK, &json!(1)));
    let (status, answer) = send(&app, Method::POST, &import, file(20)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{answer}");
}

#[tokio::test]
async fn only_valid_definitions_become_active() {
    let app = app().await;
    let (status, definition) = create(&app, accounts()).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = create(&app, accounts()).await;
    assert_eq!(status, StatusCode::CONFLICT, "gleicher Name");
    for (field, value) in [
        ("name", " "),
        ("target_entity", "Unbekannt"),
        ("target_entity", "JsonImport"),
        ("match_fields", ""),
        ("match_fields", "lower(nmae)"),
        ("script", ""),
        ("script", "[.rows[]"),
        ("script", "$ENV"),
    ] {
        let mut invalid = accounts();
        invalid["name"] = json!("Anderer");
        invalid[field] = json!(value);
        let (status, answer) = create(&app, invalid).await;
        assert_eq!(status, StatusCode::CONFLICT, "{field}={value}: {answer}");
    }

    // Aendern: nicht gesendete Felder gelten weiter.
    let id = definition["ID"].as_str().unwrap();
    let active = format!("/Service/JsonImportSet(ID={id},IsActiveEntity=true)");
    let (status, _) = send(&app, Method::PATCH, &active, json!({"script": "[.a"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(&app, Method::PATCH, &active, json!({"script": "[.[]]"})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Bearbeiten wie in der Oberflaeche: Der Entwurf darf falsch sein, aktiv wird er nicht.
    let draft = format!("/Service/JsonImportSet(ID={id},IsActiveEntity=false)");
    let edit = format!("{active}/Service.draftEdit");
    let activate = format!("{draft}/Service.draftActivate");
    let (status, answer) = send(&app, Method::POST, &edit, "{}").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, _) = send(&app, Method::PATCH, &draft, json!({"match_fields": "x"})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, answer) = send(&app, Method::POST, &activate, "{}").await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    // Der offene Entwurf verdeckt den vergebenen Namen nicht.
    let (status, _) = create(&app, accounts()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(&app, Method::PATCH, &draft, json!({"match_fields": "name"})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, answer) = send(&app, Method::POST, &activate, "{}").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

/// Button in Liste und Detailseite, nur in der App der Importdefinitionen.
#[tokio::test]
async fn the_apps_offer_the_button() {
    let mut ddic = dictionary();
    ddic.inject_json_import().unwrap();
    ddic.inject_system_user();
    let sandbox = Sandbox::new("unbenutzt", Limits::default());
    let extension: Arc<dyn Extension> = Arc::new(JsonImportExtension::new(&ddic, sandbox));
    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let store = RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
        .await
        .unwrap();
    let config = Arc::new(ServerConfig::defaults(ServerMode::Runtime));
    let state =
        AppState::new(Arc::new(store), config, ddic).with_extensions(vec![extension.clone()]);
    let app = Router::new()
        .route("/apps/{app}/manifest.json", get(flp::app_manifest_handler))
        .with_state(state.clone())
        .merge(extension.routes(state));

    let list = "/sap.ui5/routing/targets/JsonImportList/options/settings/controlConfiguration\
                /@com.sap.vocabularies.UI.v1.LineItem/actions/ImportJsonData/press";
    let page = "/sap.ui5/routing/targets/JsonImportObjectPage/options/settings/content\
                /header/actions/ImportJsonData/press";
    let uri = "/apps/JsonImport/manifest.json";
    let (_, manifest) = send(&app, Method::GET, uri, "").await;
    for (pointer, function) in [(list, "openFromList"), (page, "openFromPage")] {
        let press = format!("jsonimport.ext.ImportDialog.{function}");
        assert_eq!(manifest.pointer(pointer), Some(&json!(press)));
    }
    let uri = "/apps/SystemUser/manifest.json";
    let (_, manifest) = send(&app, Method::GET, uri, "").await;
    assert!(manifest["sap.ui5"].is_object());
    assert!(!manifest.to_string().contains("ImportJsonData"));
    let (status, _) = send(&app, Method::GET, "/ext/jsonimport/ImportDialog.js", "").await;
    assert_eq!(status, StatusCode::OK);
}

/// Die Auswahlhilfe bietet genau die Entitaeten an, die als Ziel erlaubt sind.
#[test]
fn targets_are_the_entities_of_the_model() {
    let mut ddic = dictionary();
    ddic.inject_json_import().unwrap();
    ddic.inject_system_user();
    ddic.apply_value_list_lookups().unwrap();
    let [list] = ddic.value_lists() else {
        panic!("genau eine Liste erwartet")
    };
    let targets: Vec<_> = list
        .values()
        .iter()
        .map(|v| (v.code(), v.label()))
        .collect();
    assert_eq!(targets, [("Account", "Accounts")]);
}

#[test]
fn the_names_are_reserved() {
    let mut ddic = dictionary();
    ddic.inject_json_import().unwrap();
    assert!(ddic.inject_json_import().is_err());
}
