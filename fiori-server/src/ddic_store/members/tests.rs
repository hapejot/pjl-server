use super::super::{DdicStore, build, project};
use data_store::{DataStore, EntityKey};
use odata::query::ODataQuery;
use serde_json::{Value, json};

const LIST: &str = "debaebd2-8b12-405d-a582-5565c83f0061";

fn dictionary() -> Value {
    let atom = |name: &str, edm_type: &str| json!({"Atom": {"name": name, "label": name, "edm_type": edm_type}});
    json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Account", "package": "test", "type_name_plural": "Accounts",
             "draft_enabled": false, "primary_key": "code",
             "fields": [atom("code", "Edm.String"), atom("name", "Edm.String")]},
            {"name": "Order", "package": "test", "type_name_plural": "Orders",
             "list_views": [{"name": "default", "columns": [{"field": "title"}]}],
             "fields": [
                atom("title", "Edm.String"), atom("day", "Edm.Date"),
                {"Atom": {"name": "note", "label": "Notiz", "edm_type": "Edm.String", "multiline": true}},
                {"Atom": {"name": "partner", "label": "P", "edm_type": "Edm.String", "value_list": {"EntityRef": {
                    "entity_set": "AccountSet", "key_property": "code", "display_property": "name",
                    "filters": [{"local_property": "title", "target_property": "name"}], "prefer_dialog": false}}}},
                {"Atom": {"name": "status", "label": "Status", "edm_type": "Edm.String",
                    "value_list": {"FieldValueList": {"list_id": LIST, "prefer_dialog": false}}}}]},
        ],
        "relationships": [{"name": "r", "package": "test", "one": "Account", "one_field": "_Orders",
                           "many": "Order", "many_property": "account", "many_label": "Kunde"}],
        "apps": [],
        "value_lists": [{"id": LIST, "name": "Status", "values": [{"code": "open", "label": "Offen", "sort": 0}]}]
    })
}

fn open() -> (tempfile::TempDir, DdicStore) {
    let directory = tempfile::TempDir::new().unwrap();
    let path = directory.path().join("ddic.json");
    std::fs::write(&path, dictionary().to_string()).unwrap();
    (directory, DdicStore::open(path).unwrap())
}

async fn all(store: &DdicStore, set: &str) -> Vec<Value> {
    store
        .get_collection(set, &ODataQuery::new())
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect()
}

async fn entity_id(store: &DdicStore, name: &str) -> String {
    let entities = all(store, "EntitySet").await;
    let entity = entities.iter().find(|e| e["name"] == name).unwrap();
    entity["ID"].as_str().unwrap().to_string()
}

async fn names(store: &DdicStore, entity: &str, usage: &str) -> Vec<String> {
    let id = entity_id(store, entity).await;
    let mut names: Vec<String> = all(store, super::SET)
        .await
        .iter()
        .filter(|m| m["entity_ID"] == id.as_str() && m["usage"] == usage)
        .map(|m| m["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn members_match_their_usage() {
    let (_directory, store) = open();
    assert_eq!(
        names(&store, "Order", "text").await,
        ["note", "partner", "title"]
    );
    assert_eq!(
        names(&store, "Order", "column").await,
        ["account", "day", "note", "partner", "status", "title"]
    );
    let paths = names(&store, "Order", "path").await;
    assert!(paths.contains(&"account/name".to_string()), "{paths:?}");
    assert!(!paths.iter().any(|p| p.starts_with("status/")), "{paths:?}");
    let columns = names(&store, "Order", "view_column").await;
    assert!(
        columns.contains(&"title".to_string()) && columns.contains(&"account/name".to_string())
    );
    // Ueber eine Sammlung nur einfache Felder: Verknuepfungen zeigt Fiori dort nicht an.
    let paths = names(&store, "Account", "path").await;
    assert!(paths.contains(&"_Orders/title".to_string()), "{paths:?}");
    for hidden in ["_Orders/account", "_Orders/status"] {
        assert!(!paths.contains(&hidden.to_string()), "{hidden}");
    }
    assert_eq!(
        names(&store, "Order", "property").await,
        [
            "ID",
            "account_code",
            "day",
            "note",
            "partner",
            "status_ID",
            "title"
        ]
    );
    assert_eq!(
        names(&store, "Order", "facet").await,
        ["Default", "General", "note"]
    );
    assert_eq!(
        names(&store, "Account", "facet").await,
        ["Default", "General", "_Orders"]
    );
    // Eigener Primaerschluessel statt `ID`.
    assert_eq!(names(&store, "Account", "property").await, ["code", "name"]);
}

#[tokio::test]
async fn unsaved_fields_are_offered_in_the_session_only() {
    let (_directory, store) = open();
    let working = store.fork();
    let id = entity_id(&store, "Order").await;
    working
        .create_entity(
            "FieldSet",
            &json!({"name": "extra", "entity_ID": id, "kind": "Atom", "type": "Edm.String"}),
        )
        .await
        .unwrap();
    assert!(
        names(&working, "Order", "text")
            .await
            .contains(&"extra".to_string())
    );
    assert!(
        !names(&store, "Order", "text")
            .await
            .contains(&"extra".to_string())
    );
}

#[tokio::test]
async fn children_know_the_entity_they_choose_from() {
    let (_directory, store) = open();
    let filter = &all(&store, "ValueHelpFilterSet").await[0];
    assert_eq!(filter["owner"], "Order");
    assert_eq!(filter["target_entity"], "Account");

    let fields = all(&store, "FieldSet").await;
    let partner = fields.iter().find(|f| f["name"] == "partner").unwrap();
    assert_eq!(partner["target_entity"], "Account");
    let key =
        EntityKey::new_active(uuid::Uuid::parse_str(partner["ID"].as_str().unwrap()).unwrap());
    let working = store.fork();
    working
        .patch_entity("FieldSet", &key, &json!({"entity_set": "OrderSet"}))
        .await
        .unwrap();
    let fields = all(&working, "FieldSet").await;
    let partner = fields.iter().find(|f| f["name"] == "partner").unwrap();
    assert_eq!(partner["target_entity"], "Order");
}

#[test]
fn derived_ids_are_not_saved() {
    let base = dictionary();
    let mut sets = project(&base);
    super::link_owners(&mut sets).unwrap();
    super::link_value_lists(&mut sets).unwrap();
    let saved = build(&base, &sets).unwrap().to_string();
    assert!(!saved.contains("\"owner"), "{saved}");
    assert!(!saved.contains("\"target_entity\""), "{saved}");
    assert!(!saved.contains("list_name"), "{saved}");
    assert!(!saved.contains("\"value_list\":\"("), "{saved}");
}
