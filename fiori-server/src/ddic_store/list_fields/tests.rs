use super::super::{BuildContext, DdicStore, EntitySet, project};
use data_store::{DataStore, EntityKey};
use odata::query::ODataQuery;
use serde_json::{Value, json};

const LIST: &str = "debaebd2-8b12-405d-a582-5565c83f0061";

fn atom(name: &str, edm_type: &str) -> Value {
    json!({"Atom": {"name": name, "label": name, "edm_type": edm_type}})
}

fn dictionary() -> Value {
    json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Account", "package": "test", "type_name_plural": "Accounts",
             "fields": [atom("name", "Edm.String"), atom("city", "Edm.String")]},
            {"name": "Order", "package": "test", "type_name_plural": "Orders",
             "list_views": [
                {"name": "short", "role": "sales", "columns": ["title"]},
                {"name": "default", "role": "all",
                 "columns": ["title", {"field": "account", "width": "9em", "priority": "high"}]}],
             "selection_fields": ["account", "title"],
             "filter_defaults": {"active": true},
             "fields": [
                atom("title", "Edm.String"), atom("active", "Edm.Boolean"),
                {"Atom": {"name": "status", "label": "Status", "edm_type": "Edm.String",
                    "value_list": {"FieldValueList": {"list_id": LIST, "prefer_dialog": false}}}},
                atom("currency", "Edm.String"),
                {"Measure": {"name": "amount", "label": "Betrag", "kind": "Currency", "unit_field": "currency"}}]}
        ],
        "relationships": [{"name": "r", "package": "test", "one": "Account", "one_field": "_Orders",
                           "many": "Order", "many_property": "account", "many_label": "Kunde"}],
        "apps": [],
        "value_lists": [{"id": LIST, "name": "Status", "values": [{"code": "open", "label": "Offen", "sort": 0}]}]
    })
}

struct Fixture {
    _directory: tempfile::TempDir,
    store: DdicStore,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path().join("ddic.json");
        std::fs::write(&path, dictionary().to_string()).unwrap();
        let store = DdicStore::open(path).unwrap();
        Self {
            _directory: directory,
            store,
        }
    }

    fn order(&self) -> Value {
        let disk: Value =
            serde_json::from_slice(&std::fs::read(&self.store.path).unwrap()).unwrap();
        disk["entities"][1].clone()
    }
}

async fn all(store: &DdicStore, set: &str) -> Vec<Value> {
    let records = store.get_collection(set, &ODataQuery::new()).await.unwrap();
    records
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect()
}

async fn find(store: &DdicStore, set: &str, key: &str, name: &str) -> Value {
    let rows = all(store, set).await;
    let mut entity = String::new();
    if set != "EntitySet" {
        for e in all(store, "EntitySet").await {
            if e["name"] == "Order" {
                entity = e["ID"].as_str().unwrap().into();
            }
        }
    }
    rows.into_iter()
        .find(|r| r[key] == name && (entity.is_empty() || r["entity_ID"] == entity.as_str()))
        .unwrap_or_else(|| panic!("{set}: {name} fehlt"))
}

fn key(row: &Value) -> EntityKey {
    EntityKey::new_active(row["ID"].as_str().unwrap().to_string())
}

async fn set(store: &DdicStore, field: &str, patch: Value) -> Result<Value, String> {
    let row = find(store, super::FIELDS, "field", field).await;
    store
        .patch_entity(super::FIELDS, &key(&row), &patch)
        .await
        .map_err(|e| e.to_string())
}

async fn order_id(store: &DdicStore) -> String {
    let order = find(store, "EntitySet", "name", "Order").await;
    order["ID"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn every_field_has_one_row_with_used_ones_first() {
    let f = Fixture::new();
    let id = order_id(&f.store).await;
    let rows: Vec<Value> = all(&f.store, super::FIELDS)
        .await
        .into_iter()
        .filter(|r| r["entity_ID"] == id.as_str())
        .collect();
    let names: Vec<&str> = rows.iter().map(|r| r["field"].as_str().unwrap()).collect();
    assert_eq!(
        names[..6],
        ["title", "account", "active", "status", "currency", "amount"]
    );
    assert_eq!(names.len(), 6 + spec::system_user::audit_fields().len());
    assert_eq!(rows[1]["label"], "Kunde");
    assert_eq!(rows[1]["column_pos"], 2);
    assert_eq!(rows[1]["width"], "9em");
    assert_eq!(rows[1]["filter_pos"], 1);
    assert_eq!(rows[2]["filter_default"], "true");
    assert_eq!(rows[3]["value_list"], "Status");
}

#[tokio::test]
async fn unrelated_change_keeps_list_settings() {
    let f = Fixture::new();
    let order = find(&f.store, "EntitySet", "name", "Order").await;
    f.store
        .patch_entity("EntitySet", &key(&order), &json!({"plural": "Aufträge"}))
        .await
        .unwrap();
    let before = &dictionary()["entities"][1];
    for key in ["list_views", "selection_fields", "filter_defaults"] {
        assert_eq!(f.order()[key], before[key], "{key}");
    }
}

#[tokio::test]
async fn taken_position_moves_the_others() {
    let f = Fixture::new();
    // Der Browser kann Zahlen als Text schicken.
    let row = set(
        &f.store,
        "status",
        json!({"column_pos": "1", "filter_pos": 9}),
    )
    .await;
    assert_eq!(row.unwrap()["column_pos"], 1);
    let order = f.order();
    assert_eq!(
        order["list_views"][1],
        json!({"name": "default", "role": "all", "columns": [
            {"field": "status"}, "title", {"field": "account", "width": "9em", "priority": "high"}]})
    );
    assert_eq!(
        order["selection_fields"],
        json!(["account", "title", "status"])
    );
    // Nach dem Speichern lueckenlos.
    let status = find(&f.store, super::FIELDS, "field", "status").await;
    assert_eq!(status["filter_pos"], 3);

    set(
        &f.store,
        "title",
        json!({"column_pos": "", "filter_pos": null}),
    )
    .await
    .unwrap();
    let order = f.order();
    assert_eq!(
        order["list_views"][1]["columns"][1]["field"], "account",
        "{order}"
    );
    assert_eq!(order["selection_fields"], json!(["account", "status"]));
}

#[tokio::test]
async fn session_keeps_row_order_until_save() {
    let f = Fixture::new();
    let baseline = f.store.snapshot();
    let working = f.store.fork();
    let names =
        |rows: Vec<Value>| -> Vec<Value> { rows.into_iter().map(|r| r["field"].clone()).collect() };
    let before = names(all(&working, super::FIELDS).await);
    set(&working, "status", json!({"column_pos": 1}))
        .await
        .unwrap();
    assert_eq!(names(all(&working, super::FIELDS).await), before);
    f.store.save_session(&baseline, &working).unwrap();
    assert_ne!(names(all(&f.store, super::FIELDS).await), before);
    let columns = &f.order()["list_views"][1]["columns"];
    assert_eq!(columns[0]["field"], "status");
}

#[tokio::test]
async fn invalid_input_is_rejected() {
    let f = Fixture::new();
    for (field, patch, message) in [
        ("title", json!({"column_pos": 0}), "ganze Zahl"),
        ("title", json!({"column_pos": "x"}), "ganze Zahl"),
        ("title", json!({"width": "breit"}), "Breite"),
        ("amount", json!({"filter_pos": 1}), "kein Filter"),
        (
            "status",
            json!({"filter_default": "Offen"}),
            "erlaubt: open",
        ),
        ("active", json!({"filter_default": "ja"}), "true oder false"),
        ("account", json!({"filter_default": "x"}), "vorbelegen"),
    ] {
        let error = set(&f.store, field, patch).await.unwrap_err();
        assert!(error.contains(message), "{field}: {error}");
    }
    let before = &dictionary()["entities"][1];
    assert_eq!(f.order()["list_views"], before["list_views"]);
}

#[tokio::test]
async fn filter_defaults_follow_type_and_value_list() {
    let f = Fixture::new();
    set(&f.store, "status", json!({"filter_default": "open"}))
        .await
        .unwrap();
    set(&f.store, "active", json!({"filter_default": "false"}))
        .await
        .unwrap();
    assert_eq!(
        f.order()["filter_defaults"],
        json!({"active": false, "status": "open"})
    );
    let values = all(&f.store, "ValueSet").await;
    assert_eq!(values[0]["list_name"], "Status");
}

#[tokio::test]
async fn renamed_field_keeps_its_settings_and_deleted_field_loses_them() {
    let f = Fixture::new();
    let title = find(&f.store, "FieldSet", "name", "title").await;
    f.store
        .patch_entity("FieldSet", &key(&title), &json!({"name": "subject"}))
        .await
        .unwrap();
    let order = f.order();
    assert_eq!(order["list_views"][0]["columns"][0]["field"], "subject");
    assert_eq!(order["list_views"][1]["columns"][0]["field"], "subject");
    assert_eq!(order["selection_fields"], json!(["account", "subject"]));

    // `short` zeigt nur dieses Feld und verschwindet nicht stillschweigend.
    let error = f.store.delete_entity("FieldSet", &key(&title)).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("'short' braucht"), "{error}");
    set_in(&f.store, "short", "status", json!({"column_pos": 2}))
        .await
        .unwrap();
    f.store
        .delete_entity("FieldSet", &key(&title))
        .await
        .unwrap();
    let order = f.order();
    assert_eq!(
        order["list_views"],
        json!([
            {"name": "short", "role": "sales", "columns": [{"field": "status"}]},
            {"name": "default", "role": "all",
             "columns": [{"field": "account", "width": "9em", "priority": "high"}]}
        ])
    );
    assert_eq!(order["selection_fields"], json!(["account"]));
}

#[tokio::test]
async fn new_field_gets_a_row_at_once() {
    let f = Fixture::new();
    let working = f.store.fork();
    let id = order_id(&working).await;
    let field = working
        .create_entity("FieldSet", &json!({"entity_ID": id, "kind": "Atom"}))
        .await
        .unwrap();
    let count = all(&working, super::FIELDS).await.len();
    let field = json!({"ID": field.id().to_string()});
    working
        .patch_entity("FieldSet", &key(&field), &json!({"name": "extra"}))
        .await
        .unwrap();
    assert_eq!(all(&working, super::FIELDS).await.len(), count + 1);
    set(&working, "extra", json!({"width": "5em"}))
        .await
        .unwrap();
    // Ein voruebergehend geleerter Name verliert die Angaben nicht.
    for name in ["", "other"] {
        working
            .patch_entity("FieldSet", &key(&field), &json!({"name": name}))
            .await
            .unwrap();
    }
    let row = find(&working, super::FIELDS, "field", "other").await;
    assert_eq!(row["width"], "5em");
}

async fn add_view(store: &DdicStore, name: &str) -> Result<Value, String> {
    let id = order_id(store).await;
    store
        .create_entity(super::VIEWS, &json!({"entity_ID": id, "name": name}))
        .await
        .map(|r| serde_json::to_value(r).unwrap())
        .map_err(|e| e.to_string())
}

/// Zeile `field` der Ansicht `view` aendern.
async fn set_in(store: &DdicStore, view: &str, field: &str, patch: Value) -> Result<(), String> {
    let view = find(store, super::VIEWS, "name", view).await;
    let row = all(store, super::VIEW_FIELDS)
        .await
        .into_iter()
        .find(|r| r["view_ID"] == view["ID"] && r["field"] == field)
        .unwrap_or_else(|| panic!("{field} fehlt"));
    store
        .patch_entity(super::VIEW_FIELDS, &key(&row), &patch)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn view(order: &Value, name: &str) -> Value {
    let views = order["list_views"].as_array().unwrap();
    let view = views.iter().find(|v| v["name"] == name);
    view.unwrap_or_else(|| panic!("{name} fehlt")).clone()
}

#[tokio::test]
async fn new_views_start_as_a_copy_of_the_list() {
    let f = Fixture::new();
    add_path(&f.store, "account/city").await.unwrap();
    let default = view(&f.order(), "default");
    let created = add_view(&f.store, "wide").await.unwrap();
    assert_eq!(created["tab"], true);
    let columns = json!([{"field": "title"}, default["columns"][1], {"field": "account/city"}]);
    assert_eq!(
        view(&f.order(), "wide"),
        json!({"name": "wide", "columns": columns})
    );

    // Im Entwurf stehen die Spalten sofort oben.
    let working = f.store.fork();
    let draft = add_view(&working, "draft").await.unwrap();
    let rows = all(&working, super::VIEW_FIELDS).await;
    let first = rows.iter().filter(|r| r["view_ID"] == draft["ID"]).take(3);
    let first: Vec<&Value> = first.map(|r| &r["field"]).collect();
    assert_eq!(first, ["title", "account", "account/city"]);

    // Danach sind beide unabhaengig.
    set_in(&f.store, "wide", "account", json!({"column_pos": null}))
        .await
        .unwrap();
    set_in(
        &f.store,
        "wide",
        "status",
        json!({"column_pos": 1, "width": "4em"}),
    )
    .await
    .unwrap();
    set(&f.store, "title", json!({"width": "20em"}))
        .await
        .unwrap();
    assert_eq!(
        view(&f.order(), "wide")["columns"],
        json!([{"field": "status", "width": "4em"}, {"field": "title"}, {"field": "account/city"}])
    );
    assert_eq!(default_columns(&f.order()).as_array().unwrap().len(), 3);

    let entity = json!({"name": "Bare", "package_ID": find(&f.store, "EntitySet", "name", "Order").await["package_ID"]});
    let bare = f.store.create_entity("EntitySet", &entity).await.unwrap();
    let data = json!({"entity_ID": bare.id(), "name": "short"});
    f.store.create_entity(super::VIEWS, &data).await.unwrap();
    let disk: Value = serde_json::from_slice(&std::fs::read(&f.store.path).unwrap()).unwrap();
    assert_eq!(
        disk["entities"][2]["list_views"],
        json!([{"name": "short", "columns": [{"field": "name"}]}])
    );
}

#[tokio::test]
async fn title_and_tab_are_written_only_when_set() {
    let f = Fixture::new();
    let before = f.order()["list_views"].clone();
    let short = find(&f.store, super::VIEWS, "name", "short").await;
    let patch = async |patch: Value| {
        f.store
            .patch_entity(super::VIEWS, &key(&short), &patch)
            .await
            .unwrap();
        view(&f.order(), "short")
    };
    let changed = patch(json!({"title": "Kurzliste", "tab": false})).await;
    assert_eq!(
        changed,
        json!({"name": "short", "role": "sales", "title": "Kurzliste", "tab": false, "columns": ["title"]})
    );
    patch(json!({"title": "", "tab": true})).await;
    assert_eq!(f.order()["list_views"], before);
}

#[tokio::test]
async fn view_names_are_checked() {
    let f = Fixture::new();
    for (name, message) in [
        ("default", "'List'"),
        ("short", "gibt es schon"),
        ("my view", "Leerzeichen"),
        ("_without_account", "vergibt der Server"),
    ] {
        let error = add_view(&f.store, name).await.unwrap_err();
        assert!(error.contains(message), "{name}: {error}");
    }
    add_view(&f.store, "wide").await.unwrap();
    let error = set_in(&f.store, "wide", "title", json!({"column_pos": null})).await;
    assert_eq!(error, Ok(()));
    let error = set_in(&f.store, "wide", "account", json!({"column_pos": null})).await;
    assert!(error.unwrap_err().contains("mindestens eine Spalte"));
}

async fn facet(store: &DdicStore) -> Value {
    all(store, super::FACETS).await.remove(0)
}

#[tokio::test]
async fn facets_choose_a_view_and_follow_its_name() {
    let f = Fixture::new();
    let entities = all(&f.store, "EntitySet").await;
    let account = entities.iter().find(|e| e["name"] == "Account").unwrap();
    let data = |view: &str| json!({"entity_ID": account["ID"], "facet": "_Orders", "view": view});
    let error = f.store.create_entity(super::FACETS, &data("shrt")).await;
    let error = error.unwrap_err().to_string();
    assert!(
        error.contains("Account: Facette '_Orders'") && error.contains("'shrt'"),
        "{error}"
    );
    f.store
        .create_entity(super::FACETS, &data("short"))
        .await
        .unwrap();
    assert_eq!(facet(&f.store).await["target_entity"], "Order");

    let short = find(&f.store, super::VIEWS, "name", "short").await;
    assert_eq!(
        (&short["used_by"], &short["unused"]),
        (&json!("Account/_Orders"), &json!(false))
    );
    let account_view = || {
        let disk: Value = serde_json::from_slice(&std::fs::read(&f.store.path).unwrap()).unwrap();
        disk["entities"][0]["facets"][0]["view"].clone()
    };
    // Auch wenn der Name in der Sitzung zwischendurch leer ist.
    let baseline = f.store.snapshot();
    let working = f.store.fork();
    for name in [json!(null), json!("compact")] {
        working
            .patch_entity(super::VIEWS, &key(&short), &json!({"name": name}))
            .await
            .unwrap();
    }
    f.store.save_session(&baseline, &working).unwrap();
    assert_eq!(account_view(), "compact");
    assert_eq!(view(&f.order(), "compact")["role"], "sales");

    // Gilt auch nach erneutem Oeffnen, und eine neue Wahl loest die alte ab.
    let store = DdicStore::open(&f.store.path).unwrap();
    let compact = find(&store, super::VIEWS, "name", "compact").await;
    let error = store.delete_entity(super::VIEWS, &key(&compact)).await;
    assert!(error.unwrap_err().to_string().contains("'_Orders'"));
    let chosen = facet(&store).await;
    store
        .patch_entity(super::FACETS, &key(&chosen), &json!({"view": "default"}))
        .await
        .unwrap();
    assert_eq!(account_view(), "default");
    store
        .delete_entity(super::VIEWS, &key(&compact))
        .await
        .unwrap();
    assert!(all(&store, super::VIEW_FIELDS).await.is_empty());
    assert_eq!(f.order()["list_views"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn value_help_offers_the_views_of_an_entity() {
    let f = Fixture::new();
    let names: Vec<Value> = all(&f.store, "EntityMemberSet")
        .await
        .into_iter()
        .filter(|m| m["usage"] == "list_view" && m["entity"] == "Order")
        .map(|m| m["name"].clone())
        .collect();
    assert_eq!(names, ["short", "default"]);
}

#[test]
fn settings_of_unknown_fields_are_kept() {
    let mut base = dictionary();
    base["entities"][1]["list_views"][1]["columns"] = json!(["title", "_Lines/item/name"]);
    let sets = project(&base);
    let unknown = sets[super::FIELDS]
        .iter()
        .find(|r| r.get("field") == Some(json!("_Lines/item/name")))
        .unwrap();
    assert_eq!(unknown.get("label"), Some(json!(super::UNKNOWN_FIELD)));
    let entities = EntitySet(&BuildContext::new(&base, &sets)).build().unwrap();
    assert_eq!(entities[1]["list_views"], base["entities"][1]["list_views"]);
}

async fn add_path(store: &DdicStore, path: &str) -> Result<Value, String> {
    let id = order_id(store).await;
    store
        .create_entity(super::FIELDS, &json!({"entity_ID": id, "field": path}))
        .await
        .map(|r| serde_json::to_value(r).unwrap())
        .map_err(|e| e.to_string())
}

fn default_columns(order: &Value) -> Value {
    order["list_views"][1]["columns"].clone()
}

#[tokio::test]
async fn path_rows_become_columns_and_filters() {
    let f = Fixture::new();
    let row = add_path(&f.store, " account/name ").await.unwrap();
    assert_eq!(row["column_pos"], 3);
    let row = find(&f.store, super::FIELDS, "field", "account/name").await;
    assert_eq!(row["label"], "Kunde / name");
    assert_eq!(row["own_row"], true);
    assert_eq!(row["owner"], "Order");
    set(
        &f.store,
        "account/name",
        json!({"width": "8em", "filter_pos": 1}),
    )
    .await
    .unwrap();
    let order = f.order();
    assert_eq!(
        default_columns(&order)[2],
        json!({"field": "account/name", "width": "8em"})
    );
    assert_eq!(
        order["selection_fields"],
        json!(["account/name", "account", "title"])
    );

    f.store
        .delete_entity(super::FIELDS, &key(&row))
        .await
        .unwrap();
    let order = f.order();
    assert_eq!(default_columns(&order).as_array().unwrap().len(), 2);
    assert_eq!(order["selection_fields"], json!(["account", "title"]));
}

#[tokio::test]
async fn invalid_paths_are_rejected() {
    let f = Fixture::new();
    for (path, message) in [
        ("title", "kein Pfad"),
        ("account/nope", "'nope' gibt es in 'Account' nicht"),
        ("nope/name", "'nope' gibt es in 'Order' nicht"),
        ("title/name", "keine Verknüpfung"),
        ("account/_Orders", "eine Sammlung"),
        ("account/_Orders/title", "Über eine Sammlung"),
        ("account/", "gibt es in 'Account' nicht"),
    ] {
        let error = add_path(&f.store, path).await.unwrap_err();
        assert!(error.contains(message), "{path}: {error}");
    }
    add_path(&f.store, "account/name").await.unwrap();
    let error = add_path(&f.store, "account/name").await.unwrap_err();
    assert!(error.contains("schon eine Zeile"), "{error}");
    let error = set(&f.store, "account/name", json!({"filter_default": "x"}))
        .await
        .unwrap_err();
    assert!(error.contains("vorbelegen"), "{error}");

    // Zeilen eigener Felder bleiben, und ihr Name steht im Abschnitt "Fields".
    let error = set(&f.store, "title", json!({"field": "account/name"}))
        .await
        .unwrap_err();
    assert!(error.contains("nicht aendern"), "{error}");
}

/// Die Oberflaeche loescht nur Pfadzeilen, die Entitaet selbst aber samt allen Zeilen.
#[tokio::test]
async fn only_path_rows_can_be_deleted_on_their_own() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let f = Fixture::new();
    add_path(&f.store, "account/name").await.unwrap();
    let store = std::sync::Arc::new(DdicStore::open(&f.store.path).unwrap());
    let row = |field: &'static str| find(&store, super::FIELDS, "field", field);
    let targets = [
        (super::FIELDS, row("title").await, 409),
        (super::FIELDS, row("account/name").await, 204),
        (
            "EntitySet",
            find(&store, "EntitySet", "name", "Order").await,
            204,
        ),
    ];
    let router = crate::srv::router().with_state(crate::AppState::designer(store.clone()));
    for (set, row, status) in targets {
        let request = Request::delete(format!("/{set}({})", row["ID"].as_str().unwrap()));
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{set}: {row}");
    }
}

/// Audit-Felder ergaenzt die Laufzeit erst beim Laden, sie stehen nicht in `ddic.json`.
#[tokio::test]
async fn audit_fields_can_be_columns_and_filters() {
    let f = Fixture::new();
    for (pos, field) in spec::system_user::audit_fields().iter().enumerate() {
        let patch = json!({"column_pos": pos + 3, "filter_pos": pos + 3});
        set(&f.store, field.name(), patch).await.unwrap();
    }
    for path in ["account/ChangedAt", "account/CreatedBy", "Owner/fullname"] {
        add_path(&f.store, path).await.unwrap();
        set(&f.store, path, json!({"filter_pos": 1})).await.unwrap();
    }
    let row = find(&f.store, super::FIELDS, "field", "Owner/fullname").await;
    assert_eq!(row["label"], "Owner / Full Name");
    set_in(&f.store, "short", "CreatedAt", json!({"column_pos": 2}))
        .await
        .unwrap();
    let order = f.order();
    assert_eq!(default_columns(&order).as_array().unwrap().len(), 10);
    assert!(!order["fields"].to_string().contains("CreatedAt"));

    let error = add_path(&f.store, "Owner/nope").await.unwrap_err();
    assert!(error.contains("in 'SystemUser' nicht"), "{error}");
    let entities = all(&f.store, "EntitySet").await;
    assert_eq!(entities.len(), 2, "SystemUser gehoert nicht zum Modell");
}

/// Fuehrt das Modell den Benutzer selbst, gelten auch dessen eigene Felder.
#[tokio::test]
async fn audit_paths_reach_fields_of_an_own_system_user() {
    let f = Fixture::new();
    let entities = all(&f.store, "EntitySet").await;
    let package = &entities[0]["package_ID"];
    let user = json!({"name": "SystemUser", "title": "Benutzer", "package_ID": package});
    let user = f.store.create_entity("EntitySet", &user).await.unwrap();
    // `name` legt der Designer mit der Entitaet an.
    let field = json!({"entity_ID": user.id(), "name": "department", "label": "Abteilung",
        "edm_type": "Edm.String"});
    f.store.create_entity("FieldSet", &field).await.unwrap();
    for path in ["Owner/department", "Owner/name", "Owner/fullname"] {
        add_path(&f.store, path).await.unwrap();
        set(&f.store, path, json!({"column_pos": 1})).await.unwrap();
    }
}

/// Ueber eine Sammlung sind nur direkte Felder moeglich, und nur als Spalte.
#[tokio::test]
async fn paths_over_a_collection_are_columns_only() {
    let f = Fixture::new();
    let accounts = all(&f.store, "EntitySet").await;
    let account = accounts.iter().find(|e| e["name"] == "Account").unwrap();
    let create = |path: &str| json!({"entity_ID": account["ID"], "field": path});
    for path in [
        "_Orders/account",
        "_Orders/status",
        "_Orders/account/name",
        "_Orders/CreatedBy",
    ] {
        let error = f
            .store
            .create_entity(super::FIELDS, &create(path))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Über eine Sammlung"), "{error}");
    }
    let row = f
        .store
        .create_entity(super::FIELDS, &create("_Orders/title"))
        .await
        .unwrap();
    let error = f
        .store
        .patch_entity(
            super::FIELDS,
            &EntityKey::new_active(row.id().to_string()),
            &json!({"filter_pos": 1}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("kein Filter"), "{error}");
}

/// Eine neue Zeile entsteht leer; ohne Pfad oder Angaben entfaellt sie beim Sichern.
#[tokio::test]
async fn empty_rows_last_until_save() {
    let f = Fixture::new();
    let id = order_id(&f.store).await;
    let baseline = f.store.snapshot();
    let working = f.store.fork();
    let mut keys = Vec::new();
    for _ in 0..2 {
        let row = working
            .create_entity(super::FIELDS, &json!({"entity_ID": id}))
            .await
            .unwrap();
        keys.push(EntityKey::new_active(row.id().to_string()));
    }
    let patch = json!({"field": "account/name"});
    working
        .patch_entity(super::FIELDS, &keys[0], &patch)
        .await
        .unwrap();
    let error = working
        .patch_entity(super::FIELDS, &keys[1], &patch)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("schon eine Zeile"), "{error}");
    let names: Vec<Value> = all(&working, super::FIELDS)
        .await
        .into_iter()
        .filter(|r| r["entity_ID"] == id.as_str())
        .map(|r| r["field"].clone())
        .collect();
    assert_eq!(names[2], "account/name", "hinter den belegten Zeilen");
    f.store.save_session(&baseline, &working).unwrap();
    assert_eq!(
        default_columns(&f.order())[2],
        json!({"field": "account/name"})
    );
    let own = all(&f.store, super::FIELDS).await;
    assert_eq!(own.iter().filter(|r| r["own_row"] == true).count(), 1);
}

/// Pfade folgen Umbenennungen auf dem ganzen Weg, auch in anderen Entitaeten und nach einem
/// erneuten Oeffnen.
#[tokio::test]
async fn paths_follow_renamed_and_deleted_parts() {
    let f = Fixture::new();
    let id = order_id(&f.store).await;
    add_path(&f.store, "account/city").await.unwrap();
    let short = find(&f.store, super::VIEWS, "name", "short").await;
    let column = json!({"view_ID": short["ID"], "field": "account/city"});
    f.store
        .create_entity(super::VIEW_FIELDS, &column)
        .await
        .unwrap();
    let store = DdicStore::open(&f.store.path).unwrap();
    let paths = || {
        let order = f.order();
        (
            order["list_views"][0]["columns"][1]["field"].clone(),
            order["list_views"][1]["columns"][2]["field"].clone(),
        )
    };
    let fields = all(&store, "FieldSet").await;
    let city = fields
        .iter()
        .find(|r| r["name"] == "city" && r["entity_ID"] != id.as_str())
        .unwrap();
    store
        .patch_entity("FieldSet", &key(city), &json!({"name": "town"}))
        .await
        .unwrap();
    assert_eq!(paths(), (json!("account/town"), json!("account/town")));

    let relation = all(&store, "RelationSet").await.remove(0);
    store
        .patch_entity(
            "RelationSet",
            &key(&relation),
            &json!({"target_field": "customer"}),
        )
        .await
        .unwrap();
    assert_eq!(paths(), (json!("customer/town"), json!("customer/town")));

    // Ein geleerter Name in der Sitzung trennt den Pfad nicht vom Feld.
    let baseline = store.snapshot();
    let working = store.fork();
    for new in [json!(null), json!("place")] {
        working
            .patch_entity("FieldSet", &key(city), &json!({"name": new}))
            .await
            .unwrap();
    }
    store.save_session(&baseline, &working).unwrap();
    assert_eq!(paths(), (json!("customer/place"), json!("customer/place")));

    store
        .delete_entity("RelationSet", &key(&relation))
        .await
        .unwrap();
    let order = f.order();
    assert_eq!(order["list_views"][0]["columns"], json!(["title"]));
    assert_eq!(default_columns(&order), json!(["title"]));
}

/// Alle Dictionaries des Repositorys behalten beim Lesen und Schreiben ihre Listenangaben.
#[test]
fn repository_dictionaries_survive_a_round_trip() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut checked = 0;
    for name in [
        "export",
        "link-import",
        "poc-crm",
        "video-store",
        "vorfertigung",
    ] {
        let path = root.join(name).join("ddic.json");
        let base: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut sets = project(&base);
        super::super::link_value_helps(&mut sets).unwrap();
        super::super::prepare_save(&mut sets).unwrap();
        // Auch mehrstufige Pfade ueber Sammlungen (video-store) verhindern das Sichern nicht.
        super::super::build(&base, &sets).unwrap_or_else(|e| panic!("{name}: {e}"));
        let entities = EntitySet(&BuildContext::new(&base, &sets)).build().unwrap();
        for (new, old) in entities.iter().zip(base["entities"].as_array().unwrap()) {
            for key in ["list_views", "selection_fields", "filter_defaults"] {
                assert_eq!(new.get(key), old.get(key), "{name}: {}.{key}", old["name"]);
                checked += usize::from(old.get(key).is_some());
            }
        }
    }
    assert!(checked > 10);
}

/// Loeschen und den Pfad aendern geht nur in eigenen Zeilen, und die Tabelle laedt sich neu.
#[tokio::test]
async fn metadata_describes_own_rows_and_reloading() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let f = Fixture::new();
    let store = std::sync::Arc::new(DdicStore::open(&f.store.path).unwrap());
    let state = crate::AppState::designer(store.clone()).with_sticky_sessions(store);
    let request = Request::builder().uri("/$metadata").body(Body::empty());
    let response = crate::srv::router()
        .with_state(state)
        .oneshot(request.unwrap())
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(bytes.to_vec()).unwrap();
    let block = |start: &str, end: &str| {
        let rest = body
            .split_once(start)
            .unwrap_or_else(|| panic!("{start} fehlt"))
            .1;
        rest.split_once(end).unwrap().0.to_string()
    };
    for (set, deletable) in [
        ("EntityListFieldSet", "Path=\"own_row\""),
        ("EntityViewFieldSet", "Path=\"own_row\""),
        ("EntityListViewSet", "Path=\"unused\""),
    ] {
        let capabilities = block(
            &format!("Target=\"Service.EntityContainer/{set}\">"),
            "</Annotations>",
        );
        for (property, value) in [("Insertable", "Bool=\"true\""), ("Deletable", deletable)] {
            let expected = format!("Property=\"{property}\" {value}");
            assert!(capabilities.contains(&expected), "{set}: {capabilities}");
        }
    }
    assert!(body.contains(
        "Target=\"Service.EntityListField/field\"><Annotation Term=\"Common.FieldControl\" Path=\"field_control\"/>"
    ));
    let navigation = block("<NavigationProperty Name=\"_ListFields\"", ">");
    assert!(navigation.contains("Partner=\"entity\""), "{navigation}");
    let annotations = block(
        "<Annotations Target=\"Service.EntityListField\">",
        "</Annotations>",
    );
    assert!(annotations.contains("TargetEntities"), "{annotations}");
    assert!(annotations.contains("entity/_ListFields"), "{annotations}");
}
