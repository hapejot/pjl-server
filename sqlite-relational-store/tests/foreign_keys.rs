//! Abgleich der Fremdschluessel, wenn sich die Ownership im Schema aendert.

use std::path::Path;
use std::sync::Arc;

use data_store::conformance::{active, draft, uuid};
use data_store::schema::{
    Association, Cardinality, Column, DataType, EntitySet, ForeignKeySide, Ownership, Schema,
    StaticSchema,
};
use data_store::{DataStore, DraftDataStore};
use odata::query::ODataQuery;
use rusqlite::Connection;
use serde_json::json;
use sqlite_relational_store::RelationalStore;
use tempfile::TempDir;

const CUSTOMERS: &str = "CustomerSet";
const CONTACTS: &str = "ContactSet";
const PHONES: &str = "PhoneSet";

fn text() -> DataType {
    DataType::String {
        max_length: Some(80),
    }
}

fn parent(target: &str, column: &str, ownership: Ownership) -> Association {
    Association {
        name: "Parent".into(),
        target_set: target.into(),
        cardinality: Cardinality::ToOne,
        ownership,
        foreign_key: ForeignKeySide::Here {
            column: column.into(),
        },
        reverse: Some("_Children".into()),
    }
}

fn children(target: &str, column: &str, ownership: Ownership) -> Association {
    Association {
        name: "_Children".into(),
        target_set: target.into(),
        cardinality: Cardinality::ToMany,
        ownership,
        foreign_key: ForeignKeySide::There {
            column: column.into(),
        },
        reverse: Some("Parent".into()),
    }
}

/// Kunde -> Kontakt mit der angegebenen Ownership, Kontakt -> Telefon immer
/// als Komposition.
fn schema(contacts: Ownership) -> Schema {
    let mut customer_id = Column::foreign_key("Customer_ID", CUSTOMERS);
    if contacts == Ownership::Composition {
        customer_id = customer_id.required();
    }
    Schema::builder()
        .set(
            EntitySet::new(CUSTOMERS, "Customer")
                .drafts()
                .column(Column::new("Name", text()))
                .association(children(CONTACTS, "Customer_ID", contacts.clone())),
        )
        .set(
            EntitySet::new(CONTACTS, "Contact")
                .drafts()
                .column(Column::new("Name", text()).with_default(json!("o'N.")))
                .column(customer_id)
                .association(parent(CUSTOMERS, "Customer_ID", contacts))
                .association(children(PHONES, "Contact_ID", Ownership::Composition)),
        )
        .set(
            EntitySet::new(PHONES, "Phone")
                .drafts()
                .column(Column::new("Number", text()))
                .column(Column::foreign_key("Contact_ID", CONTACTS))
                .association(parent(CONTACTS, "Contact_ID", Ownership::Composition)),
        )
        .build()
        .unwrap()
}

async fn open(dir: &Path, contacts: Ownership) -> RelationalStore {
    RelationalStore::open(dir, Arc::new(StaticSchema::new(schema(contacts))))
        .await
        .expect("open")
}

/// Datenbank mit Kunde 1, Kontakt 2 und Telefon 3.
async fn seed(dir: &Path, contacts: Ownership) {
    let store = open(dir, contacts).await;
    for (set, data) in [
        (
            CUSTOMERS,
            json!({"ID": uuid(1), "IsActiveEntity": true, "Name": "Kunde"}),
        ),
        (
            CONTACTS,
            json!({"ID": uuid(2), "IsActiveEntity": true, "Name": "Kontakt", "Customer_ID": uuid(1)}),
        ),
        (
            PHONES,
            json!({"ID": uuid(3), "IsActiveEntity": true, "Number": "123", "Contact_ID": uuid(2)}),
        ),
    ] {
        store.create_entity(set, &data).await.unwrap();
    }
    store.persist().unwrap();
}

fn database(dir: &Path) -> Connection {
    Connection::open(dir.join("data.sqlite")).unwrap()
}

fn foreign_key_targets(dir: &Path, table: &str) -> Vec<String> {
    database(dir)
        .prepare(&format!(
            "SELECT DISTINCT \"table\" FROM pragma_foreign_key_list('{table}') ORDER BY 1"
        ))
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Aus der Komposition wird eine Assoziation: Der Kontakt ist allein
/// bearbeitbar und ueberlebt das Loeschen des Kunden.
#[tokio::test]
async fn former_composition_child_becomes_independent() {
    let dir = TempDir::new().unwrap();
    seed(dir.path(), Ownership::Composition).await;
    assert_eq!(foreign_key_targets(dir.path(), CONTACTS), [CUSTOMERS]);

    let store = open(dir.path(), Ownership::Association).await;
    store.draft_edit(CONTACTS, &active(2)).await.expect("edit");
    store
        .patch_entity(CONTACTS, &draft(2), &json!({"Name": "Neu"}))
        .await
        .unwrap();
    store
        .draft_activate(CONTACTS, &draft(2))
        .await
        .expect("activate");

    store.delete_entity(CUSTOMERS, &active(1)).await.unwrap();
    let contact = store
        .read_entity(CONTACTS, &active(2), &ODataQuery::new())
        .await
        .expect("Kontakt bleibt");
    assert_eq!(contact["Name"], json!("Neu"));
    store
        .read_entity(PHONES, &active(3), &ODataQuery::new())
        .await
        .expect("Telefon bleibt");

    // Die Spalte war als Komposition Pflicht und ist es nicht mehr.
    store
        .create_entity(CONTACTS, &json!({"ID": uuid(4), "IsActiveEntity": true}))
        .await
        .expect("Kontakt ohne Kunde");

    // Die Komposition darunter wirkt weiter: Die Pruefung ist wieder aktiv.
    store.delete_entity(CONTACTS, &active(2)).await.unwrap();
    assert_eq!(store.count_state(PHONES, true), 0);
}

/// Der Neuaufbau behaelt unbekannte Spalten, fremde Constraints, Defaults und Indizes.
#[tokio::test]
async fn rebuild_keeps_everything_else() {
    let dir = TempDir::new().unwrap();
    seed(dir.path(), Ownership::Composition).await;
    database(dir.path())
        .execute_batch(
            "CREATE TABLE Eigen (ID TEXT PRIMARY KEY);
             INSERT INTO Eigen VALUES ('x');
             ALTER TABLE ContactSet ADD COLUMN Alt TEXT REFERENCES Eigen;
             UPDATE ContactSet SET Alt = 'x';
             CREATE INDEX eigener_index ON ContactSet (Alt);",
        )
        .unwrap();

    open(dir.path(), Ownership::Association)
        .await
        .persist()
        .unwrap();

    assert_eq!(foreign_key_targets(dir.path(), CONTACTS), ["Eigen"]);
    assert_eq!(foreign_key_targets(dir.path(), PHONES), [CONTACTS]);
    let db = database(dir.path());
    let one = |sql: &str| db.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(one("SELECT Alt FROM ContactSet"), "x");
    assert_eq!(
        one("SELECT dflt_value FROM pragma_table_info('ContactSet') WHERE name = 'Name'"),
        "'o''N.'"
    );
    assert_eq!(
        one(
            "SELECT group_concat(name) FROM (SELECT name FROM sqlite_master \
             WHERE type = 'index' AND tbl_name = 'ContactSet' AND sql IS NOT NULL ORDER BY name)"
        ),
        "eigener_index,ix_ContactSet_Customer_ID"
    );
}

/// Der umgekehrte Weg: Eine Assoziation wird zur Komposition.
#[tokio::test]
async fn new_composition_gets_its_foreign_key() {
    let dir = TempDir::new().unwrap();
    seed(dir.path(), Ownership::Association).await;
    assert!(foreign_key_targets(dir.path(), CONTACTS).is_empty());

    let store = open(dir.path(), Ownership::Composition).await;
    store.persist().unwrap();
    assert_eq!(foreign_key_targets(dir.path(), CONTACTS), [CUSTOMERS]);
    store.delete_entity(CUSTOMERS, &active(1)).await.unwrap();
    assert_eq!(store.count_state(CONTACTS, true), 0);
}

/// Verwaiste Saetze verhindern den neuen Fremdschluessel, nicht den Start.
#[tokio::test]
async fn orphans_block_the_new_foreign_key_but_are_kept() {
    let dir = TempDir::new().unwrap();
    seed(dir.path(), Ownership::Association).await;
    database(dir.path())
        .execute_batch("DELETE FROM CustomerSet")
        .unwrap();

    let store = open(dir.path(), Ownership::Composition).await;
    assert_eq!(store.count_state(CONTACTS, true), 1);
    assert_eq!(store.count_state(PHONES, true), 1);
    store.persist().unwrap();
    assert!(foreign_key_targets(dir.path(), CONTACTS).is_empty());
}
