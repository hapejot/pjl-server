use super::super::{DdicStore, build, project};
use data_store::{DataStore, EntityKey};
use odata::query::ODataQuery;
use serde_json::{Value, json};

const LIST: &str = "debaebd2-8b12-405d-a582-5565c83f0061";

fn atom(name: &str, edm_type: &str, extra: Value) -> Value {
    let mut atom = json!({"name": name, "label": name, "edm_type": edm_type});
    for (key, value) in extra.as_object().unwrap() {
        atom[key] = value.clone();
    }
    json!({ "Atom": atom })
}

fn dictionary() -> Value {
    json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Account", "package": "test", "type_name_plural": "Accounts",
             "fields": [atom("name", "Edm.String", json!({}))]},
            {"name": "Order", "package": "test", "type_name_plural": "Orders", "fields": [
                atom("title", "Edm.String", json!({"max_length": 80})),
                atom("note", "Edm.String", json!({"multiline": true})),
                atom("url", "Edm.String", json!({"link": true})),
                atom("count", "Edm.Int64", json!({})),
                atom("ratio", "Edm.Double", json!({})),
                atom("active", "Edm.Boolean", json!({})),
                atom("day", "Edm.Date", json!({})),
                atom("moment", "Edm.DateTimeOffset", json!({"precision": 3})),
                atom("guid", "Edm.Guid", json!({})),
                atom("currency", "Edm.String", json!({})),
                {"Measure": {"name": "amount", "label": "Betrag", "kind": "Currency",
                             "unit_field": "currency", "precision": 15, "scale": 2}},
                {"Measure": {"name": "weight", "label": "Gewicht", "kind": "Unit", "unit_field": "currency"}},
                atom("status", "Edm.String", json!({"value_list": {"FieldValueList": {"list_id": LIST, "prefer_dialog": false}}})),
                atom("partner", "Edm.String", json!({"value_list": {"EntityRef": {
                    "entity_set": "AccountSet", "key_property": "ID", "filters": [], "prefer_dialog": true}}})),
                atom("odd", "Edm.String", json!({"link": true, "multiline": true}))]}
        ],
        "relationships": [], "apps": [],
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
        Self {
            store: DdicStore::open(path).unwrap(),
            _directory: directory,
        }
    }

    async fn rows(&self) -> Vec<Value> {
        rows(&self.store).await
    }

    async fn set(&self, field: &str, patch: Value) -> Result<Value, String> {
        set(&self.store, field, patch).await
    }

    fn names_on_disk(&self) -> Vec<String> {
        let disk = self.disk();
        let fields = disk["fields"].as_array().unwrap();
        fields
            .iter()
            .map(|f| {
                let spec = f.get("Atom").or(f.get("Measure")).unwrap();
                spec["name"].as_str().unwrap().to_string()
            })
            .collect()
    }

    fn disk(&self) -> Value {
        let disk: Value =
            serde_json::from_slice(&std::fs::read(&self.store.path).unwrap()).unwrap();
        disk["entities"][1].clone()
    }

    fn field_on_disk(&self, name: &str) -> Value {
        let disk = self.disk();
        let fields = disk["fields"].as_array().unwrap();
        let of = |f: &&Value| {
            f.pointer("/Atom/name").or(f.pointer("/Measure/name")) == Some(&json!(name))
        };
        fields.iter().find(of).unwrap().clone()
    }
}

/// Felder von `Order` in Tabellenreihenfolge.
async fn rows(store: &DdicStore) -> Vec<Value> {
    let order = store
        .get_collection("EntitySet", &ODataQuery::new())
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .find(|e| e["name"] == "Order")
        .unwrap();
    let fields = store
        .get_collection(super::SET, &ODataQuery::new())
        .await
        .unwrap();
    fields
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .filter(|r| r["entity_ID"] == order["ID"])
        .collect()
}

async fn set(store: &DdicStore, field: &str, patch: Value) -> Result<Value, String> {
    let rows = rows(store).await;
    let row = rows.iter().find(|r| r["name"] == field).unwrap();
    store
        .patch_entity(
            super::SET,
            &EntityKey::new_active(row["ID"].as_str().unwrap().to_string()),
            &patch,
        )
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn every_field_has_a_category_and_its_reference() {
    let f = Fixture::new();
    let rows = f.rows().await;
    let actual: Vec<(&str, &str, &Value)> = rows
        .iter()
        .map(|r| {
            (
                r["name"].as_str().unwrap(),
                r["category"].as_str().unwrap(),
                &r["reference"],
            )
        })
        .collect();
    let none = Value::Null;
    let (currency, status, account) = (json!("currency"), json!("Status"), json!("Account"));
    assert_eq!(
        actual,
        [
            ("title", "Text", &none),
            ("note", "Long Text", &none),
            ("url", "Link", &none),
            ("count", "Integer", &none),
            ("ratio", "Decimal", &none),
            ("active", "Yes/No", &none),
            ("day", "Date", &none),
            ("moment", "Timestamp", &none),
            ("guid", "Other", &none),
            ("currency", "Text", &none),
            ("amount", "Amount", &currency),
            ("weight", "Quantity", &currency),
            ("status", "Value List", &status),
            ("partner", "Reference", &account),
            ("odd", "Long Text", &none),
        ]
    );
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["position"], i + 1);
    }
    // Ausgeblendet wird nur, was weder passt noch gesetzt ist.
    let hidden = |name: &str, key: &str| {
        let row = rows.iter().find(|r| r["name"] == name).unwrap();
        row[key] == true
    };
    assert!(!hidden("title", "hide_length") && hidden("title", "hide_precision"));
    assert!(hidden("count", "hide_length") && !hidden("count", "hide_format"));
    assert!(!hidden("moment", "hide_precision"), "Wert ist gesetzt");
    assert!(hidden("amount", "hide_type") && !hidden("title", "hide_type"));
    assert!(!hidden("partner", "hide_lookup") && hidden("status", "hide_lookup"));
    assert!(!hidden("status", "hide_help") && hidden("title", "hide_help"));
}

#[tokio::test]
async fn unrelated_change_keeps_fields_as_they_are() {
    let f = Fixture::new();
    f.set("title", json!({"label": "Titel"})).await.unwrap();
    // `odd` ist Langtext und Link zugleich, das beschreibt keine Art.
    for name in ["odd", "moment", "partner", "amount", "status"] {
        let before = dictionary();
        let fields = before["entities"][1]["fields"].as_array().unwrap();
        let old = fields.iter().find(|field| {
            field
                .pointer("/Atom/name")
                .or(field.pointer("/Measure/name"))
                == Some(&json!(name))
        });
        let mut new = f.field_on_disk(name);
        if name == "partner" {
            assert_eq!(new["Atom"]["value_list"]["EntityRef"]["filters"], json!([]));
        }
        for variant in ["Atom", "Measure"] {
            if let Some(spec) = new.get_mut(variant).and_then(Value::as_object_mut) {
                spec.retain(|_, value| !value.is_null());
            }
        }
        assert_eq!(Some(&new), old, "{name}");
    }
    f.set("odd", json!({"category": "Long Text"}))
        .await
        .unwrap();
    assert_eq!(f.field_on_disk("odd")["Atom"]["link"], true);
}

#[tokio::test]
async fn changed_category_replaces_the_stored_settings() {
    let f = Fixture::new();
    f.set("title", json!({"category": "Integer"}))
        .await
        .unwrap();
    let title = f.field_on_disk("title");
    assert_eq!(title["Atom"]["edm_type"], "Edm.Int32");
    assert!(title["Atom"].get("max_length").is_none_or(Value::is_null));

    f.set("title", json!({"category": "Long Text"}))
        .await
        .unwrap();
    assert_eq!(f.field_on_disk("title")["Atom"]["multiline"], true);
    f.set("title", json!({"category": "Link"})).await.unwrap();
    let title = f.field_on_disk("title");
    assert_eq!(title["Atom"]["link"], true);
    assert!(title["Atom"].get("multiline").is_none());

    // Der genaue Typ bleibt, wenn er zur neuen Art passt oder die Art gleich bleibt.
    f.set("count", json!({"category": "Integer"}))
        .await
        .unwrap();
    assert_eq!(f.field_on_disk("count")["Atom"]["edm_type"], "Edm.Int64");
    f.set("count", json!({"type": "Edm.Double"})).await.unwrap();
    let rows = f.rows().await;
    let count = rows.iter().find(|r| r["name"] == "count").unwrap();
    assert_eq!(count["category"], "Decimal");

    let patch = json!({"category": "Amount", "reference": "currency"});
    f.set("ratio", patch).await.unwrap();
    let ratio = f.field_on_disk("ratio");
    assert_eq!(ratio["Measure"]["kind"], "Currency");
    assert_eq!(ratio["Measure"]["unit_field"], "currency");
    f.set("ratio", json!({"category": "Text"})).await.unwrap();
    assert_eq!(f.field_on_disk("ratio")["Atom"]["edm_type"], "Edm.String");

    let error = f
        .set("title", json!({"category": "Foo"}))
        .await
        .unwrap_err();
    assert!(error.contains("erlaubt: Text"), "{error}");
}

#[tokio::test]
async fn references_are_entered_by_name() {
    let f = Fixture::new();
    let patch = json!({"category": "Value List", "reference": "Status"});
    f.set("title", patch).await.unwrap();
    assert_eq!(
        f.field_on_disk("title")["Atom"]["value_list"]["FieldValueList"]["list_id"],
        LIST
    );
    let patch = json!({"category": "Reference", "reference": "Account"});
    f.set("title", patch).await.unwrap();
    let title = f.field_on_disk("title");
    let help = &title["Atom"]["value_list"]["EntityRef"];
    assert_eq!(help["entity_set"], "AccountSet");
    assert_eq!(help["display_property"], "name");
    assert_eq!(help["key_property"], "ID");
    // Den Schluessel uebernimmt ein Feld von anderen mit demselben Ziel.
    f.set("title", json!({"key_property": "name"}))
        .await
        .unwrap();
    let patch = json!({"category": "Reference", "reference": "Account"});
    f.set("url", patch).await.unwrap();
    let url = f.field_on_disk("url");
    assert_eq!(
        url["Atom"]["value_list"]["EntityRef"]["key_property"],
        "name"
    );

    for (field, patch, message) in [
        ("count", json!({"reference": "Status"}), "hat keinen Bezug"),
        (
            "status",
            json!({"reference": "Nope"}),
            "Festwertliste 'Nope'",
        ),
        ("partner", json!({"reference": "Nope"}), "Entitaet 'Nope'"),
        (
            "note",
            json!({"category": "Reference"}),
            "Zielentitaet fehlt",
        ),
        (
            "note",
            json!({"category": "Value List"}),
            "Festwertliste fehlt",
        ),
        ("note", json!({"category": "Amount"}), "Einheitenfeld fehlt"),
    ] {
        let error = f.set(field, patch).await.unwrap_err();
        assert!(error.contains(message), "{field}: {error}");
    }
    let lists = f
        .store
        .get_collection("ValueListSet", &ODataQuery::new())
        .await
        .unwrap();
    // Mit der Liste verliert das Feld seine Art, sonst liesse sie sich nicht loeschen.
    f.store
        .delete_entity(
            "ValueListSet",
            &EntityKey::new_active(lists[0].id().to_string()),
        )
        .await
        .unwrap();
    let rows = f.rows().await;
    let status = rows.iter().find(|r| r["name"] == "status").unwrap();
    assert_eq!(status["category"], "Text");
}

#[tokio::test]
async fn position_sets_the_order_in_the_file() {
    let f = Fixture::new();
    let before = f.names_on_disk();
    // Nach vorn und nach hinten: das Feld steht danach genau an der eingegebenen Position.
    for (field, position, index) in [("day", "2", 1), ("title", "5", 4), ("url", "99", 14)] {
        f.set(field, json!({"position": position})).await.unwrap();
        let names = f.names_on_disk();
        assert_eq!(names[index], field, "{names:?}");
        assert_eq!(names.len(), before.len());
    }
    f.set("note", json!({"position": null})).await.unwrap();
    assert_eq!(f.names_on_disk()[14], "note");
    let error = f.set("day", json!({"position": 0})).await.unwrap_err();
    assert!(error.contains("ganze Zahl"), "{error}");

    // In der Sitzung aendern sich die Nummern, die Zeilen bleiben bis zum Sichern stehen.
    let names = f.names_on_disk();
    let baseline = f.store.snapshot();
    let working = f.store.fork();
    set(&working, &names[3], json!({"position": 1}))
        .await
        .unwrap();
    let session = rows(&working).await;
    assert_eq!(session[3]["name"], names[3].as_str());
    assert_eq!(session[3]["position"], 1);
    assert_eq!(session[0]["position"], 2);
    f.store.save_session(&baseline, &working).unwrap();
    assert_eq!(f.names_on_disk()[0], names[3]);
    assert_eq!(f.rows().await[0]["name"], names[3].as_str());
}

/// Felder aller Dictionaries des Repositorys ueberstehen Lesen und Schreiben samt Reihenfolge.
#[test]
fn repository_fields_survive_a_round_trip() {
    fn clean(value: &Value) -> Value {
        match value {
            Value::Object(object) => object
                .iter()
                .filter(|(_, v)| !v.is_null() && **v != json!(false) && **v != json!([]))
                .map(|(k, v)| (k.clone(), clean(v)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            Value::Array(items) => items.iter().map(clean).collect(),
            other => other.clone(),
        }
    }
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
        let out = build(&base, &sets).unwrap();
        let entities = |v: &Value| v["entities"].as_array().unwrap().clone();
        for (new, old) in entities(&out).iter().zip(entities(&base)) {
            let context = format!("{name}: {}", old["name"]);
            let (new, old) = (new["fields"].as_array(), old["fields"].as_array());
            let (new, old) = (new.unwrap(), old.unwrap());
            assert_eq!(new.len(), old.len(), "{context}");
            for (new, old) in new.iter().zip(old) {
                assert_eq!(clean(new), clean(old), "{context}");
                checked += 1;
            }
        }
    }
    assert!(checked > 100, "{checked}");
}
