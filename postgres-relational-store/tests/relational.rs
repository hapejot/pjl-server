//! Eigenschaften, die es nur im relationalen Backend gibt: DDL, Migration,
//! Fremdschluessel-Kaskaden und SQL-Uebersetzung - hier gegen Postgres.
//!
//! Spiegelt `sqlite-relational-store/tests/relational.rs`. Die Tests sind
//! absichtlich zeilengleich gehalten, damit man beide Dateien nebeneinander
//! lesen und Abweichungen sofort sehen kann.
//!
//! Voraussetzung wie bei der Verhaltenssuite:
//!
//! ```text
//! docker compose --profile dev up -d postgres
//! cargo test -p postgres-relational-store --features docker-tests
//! ```
#![cfg(feature = "docker-tests")]

use std::ops::Deref;
use std::sync::Arc;

use data_store::conformance::{self, active, draft, uuid, ITEMS, ORDERS};
use data_store::schema::{Column, DataType, EntitySet, Schema, SchemaSource, StaticSchema};
use data_store::{DataStore, DraftDataStore, EntityKey};
use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use odata::query::{BinOp, Expr, ODataQuery, SortDirection};
use postgres_relational_store::PostgresStore;
use serde_json::json;
use tokio_postgres::NoTls;

fn url() -> String {
    std::env::var("PJL_TEST_POSTGRES")
        .unwrap_or_else(|_| "postgres://pjl:pjl@localhost:5433/pjl".into())
}

/// Pool, dessen Verbindungen alle auf dem Testschema stehen.
fn pool_for(schema_name: &str) -> Pool {
    let mut config: tokio_postgres::Config = url().parse().expect("Verbindungszeichenfolge");
    config.options(&format!("-c search_path=\"{schema_name}\""));
    let manager = Manager::from_config(
        config,
        NoTls,
        ManagerConfig {
            recycling_method: RecyclingMethod::Fast,
        },
    );
    Pool::builder(manager).max_size(8).build().expect("pool")
}

/// Eigenes Schema je Test, damit die Tests sich nicht gegenseitig stoeren.
/// Die Datei wird im `Drop` wieder entfernt.
struct Fixture {
    schema: String,
    store: PostgresStore,
}

impl Deref for Fixture {
    type Target = PostgresStore;
    fn deref(&self) -> &PostgresStore {
        &self.store
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let schema = self.schema.clone();
        let url = url();
        tokio::spawn(async move {
            let Ok((client, connection)) = tokio_postgres::connect(&url, NoTls).await else {
                return;
            };
            tokio::spawn(connection);
            let _ = client
                .batch_execute(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
                .await;
        });
    }
}

async fn create_schema(schema_name: &str) {
    let (client, connection) = tokio_postgres::connect(&url(), NoTls)
        .await
        .unwrap_or_else(|e| panic!("keine Verbindung zu {}: {e}", url()));
    tokio::spawn(connection);
    client
        .batch_execute(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema_name}\""))
        .await
        .expect("Testschema anlegen");
}

/// Oeffnet den Store auf einem Schema. Mit demselben Namen erneut aufgerufen,
/// sieht man den Stand des vorherigen Oeffnens - das ist der Ersatz fuer das
/// Neuoeffnen eines Verzeichnisses in SQLite.
async fn open_on(schema_name: &str, source: Arc<dyn SchemaSource>) -> PostgresStore {
    PostgresStore::from_pool(pool_for(schema_name), source)
        .await
        .expect("store")
}

async fn fixture_with(source: Arc<dyn SchemaSource>) -> Fixture {
    let schema = format!("rel_{}", uuid::Uuid::new_v4().simple());
    create_schema(&schema).await;
    let store = open_on(&schema, source).await;
    Fixture { schema, store }
}

async fn store() -> Fixture {
    fixture_with(Arc::new(StaticSchema::new(conformance::schema()))).await
}

async fn seeded() -> Fixture {
    let store = store().await;
    store
        .create_entity(
            "CustomerSet",
            &json!({"ID": uuid(100), "IsActiveEntity": true, "Name": "Mueller GmbH"}),
        )
        .await
        .unwrap();
    store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(1), "IsActiveEntity": true, "Customer_ID": uuid(100),
                    "Amount": 150, "Status": "New"}),
        )
        .await
        .unwrap();
    for (id, material) in [(10, "M-100"), (11, "M-200")] {
        store
            .create_entity(
                ITEMS,
                &json!({"ID": uuid(id), "IsActiveEntity": true, "Order_ID": uuid(1),
                        "Material": material, "Qty": 1}),
            )
            .await
            .unwrap();
    }
    store
}

fn bin(op: BinOp, left: Expr, right: Expr) -> Expr {
    Expr::BinaryOp {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

/// `$filter` in `$expand` schraenkt die eingebetteten Saetze ein, nicht die Eltern.
#[tokio::test]
async fn nested_filter_restricts_expanded_records() {
    let store = seeded().await;
    let expand = |nav: &str, filter: &str| {
        let mut query = ODataQuery::new().expand(nav);
        query.expand[0].nested_query.filter = Some(Expr::parse(filter).unwrap());
        query
    };
    for (filter, expected) in [
        ("contains(tolower(Material),'m-2')", 1),
        ("startswith(Material,'M-') and Qty eq 1", 2),
        // Navigation im verschachtelten Filter.
        ("Order/Status eq 'New'", 2),
        ("Material eq 'X'", 0),
    ] {
        let rows = store
            .get_collection(ORDERS, &expand("_Items", filter))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{filter}");
        assert_eq!(
            rows[0]["_Items"].as_array().unwrap().len(),
            expected,
            "{filter}"
        );
    }
    for (filter, found) in [("Name eq 'Mueller GmbH'", true), ("Name eq 'X'", false)] {
        let row = store
            .read_entity(ORDERS, &active(1), &expand("Customer", filter))
            .await
            .unwrap();
        assert_eq!(!row["Customer"].is_null(), found, "{filter}");
    }
}

/// `$orderby`, `$skip` und `$top` in `$expand` gelten je Elternsatz.
#[tokio::test]
async fn nested_orderby_and_paging_apply_per_parent() {
    let store = seeded().await;
    store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(2), "IsActiveEntity": true, "Amount": 480, "Status": "New"}),
        )
        .await
        .unwrap();
    for (id, material) in [(20, "M-300"), (21, "M-500"), (22, "M-400")] {
        store
            .create_entity(
                ITEMS,
                &json!({"ID": uuid(id), "IsActiveEntity": true, "Order_ID": uuid(2),
                        "Material": material, "Qty": 1}),
            )
            .await
            .unwrap();
    }
    let materials = async |direction, skip, top, filter: Option<&str>| {
        let mut query = ODataQuery::new()
            .order_by("Amount", SortDirection::Asc)
            .expand("_Items");
        let nested = &mut query.expand[0].nested_query;
        nested.orderby = ODataQuery::new().order_by("Material", direction).orderby;
        nested.skip = skip;
        nested.top = top;
        nested.filter = filter.map(|f| Expr::parse(f).unwrap());
        let rows = store.get_collection(ORDERS, &query).await.unwrap();
        rows.iter()
            .map(|row| {
                row["_Items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| item["Material"].as_str().unwrap().to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
    };
    use SortDirection::{Asc, Desc};
    assert_eq!(
        materials(Asc, None, None, None).await,
        ["M-100 M-200", "M-300 M-400 M-500"]
    );
    assert_eq!(
        materials(Desc, None, Some(1), None).await,
        ["M-200", "M-500"]
    );
    assert_eq!(
        materials(Asc, Some(1), Some(1), None).await,
        ["M-200", "M-400"]
    );
    assert_eq!(materials(Asc, Some(2), None, None).await, ["", "M-500"]);
    assert_eq!(materials(Asc, None, Some(0), None).await, ["", ""]);
    // Gefiltert wird vor dem Abschneiden.
    assert_eq!(
        materials(Asc, None, Some(1), Some("Material gt 'M-300'")).await,
        ["", "M-400"]
    );

    let mut query = ODataQuery::new().expand("_Items");
    query.expand[0].nested_query.orderby = ODataQuery::new().order_by("GibtsNicht", Asc).orderby;
    assert!(store.get_collection(ORDERS, &query).await.is_err());
}

/// `$count` in `$expand` zaehlt nach dem Filtern, aber vor `$skip` und `$top`.
#[tokio::test]
async fn nested_count_ignores_paging() {
    let store = seeded().await;
    store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(2), "IsActiveEntity": true, "Amount": 480}),
        )
        .await
        .unwrap();
    for (filter, expected) in [(None, 2), (Some("Material eq 'M-200'"), 1)] {
        let mut query = ODataQuery::new()
            .order_by("Amount", SortDirection::Asc)
            .expand("_Items");
        let nested = &mut query.expand[0].nested_query;
        nested.count = true;
        nested.top = Some(1);
        nested.filter = filter.map(|f| Expr::parse(f).unwrap());
        let rows = store.get_collection(ORDERS, &query).await.unwrap();
        assert_eq!(rows[0]["_Items@odata.count"], json!(expected), "{filter:?}");
        assert_eq!(rows[0]["_Items"].as_array().unwrap().len(), 1);
        assert_eq!(rows[1]["_Items@odata.count"], json!(0));
    }
    let rows = store
        .get_collection(ORDERS, &ODataQuery::new().expand("_Items"))
        .await
        .unwrap();
    assert!(rows[0].get("_Items@odata.count").is_none());
}

/// `$expand` in `$expand`, ueber ToMany und ToOne hinweg.
#[tokio::test]
async fn nested_expand_is_applied_recursively() {
    let store = seeded().await;
    let mut query = ODataQuery::new().expand("_Items");
    let items = &mut query.expand[0].nested_query;
    **items = ODataQuery::new().expand("Order");
    *items.expand[0].nested_query = ODataQuery::new().expand("Customer").expand("_Items");
    items.expand[0].nested_query.expand[1].nested_query.top = Some(1);

    let row = store.read_entity(ORDERS, &active(1), &query).await.unwrap();
    let items = row["_Items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        assert_eq!(item["Order"]["Customer"]["Name"], json!("Mueller GmbH"));
        assert_eq!(item["Order"]["_Items"].as_array().unwrap().len(), 1);
    }
}

/// `$select` in `$expand` laesst nur die genannten Felder, Schluessel und
/// verschachtelten Navigationen uebrig.
#[tokio::test]
async fn nested_select_limits_embedded_fields() {
    let store = seeded().await;
    let query = |nav: &str, fields: &[&str]| {
        let mut query = ODataQuery::new().expand(nav);
        query.expand[0].nested_query.select = fields.iter().map(|f| f.to_string()).collect();
        query
    };

    // Weder Fremdschluessel noch Sortierfeld sind ausgewaehlt, beide wirken trotzdem.
    let mut items = query("_Items", &["Qty"]);
    let nested = &mut items.expand[0].nested_query;
    nested.orderby = ODataQuery::new()
        .order_by("Material", SortDirection::Desc)
        .orderby;
    nested.expand = ODataQuery::new().expand("Order").expand;
    let row = store.read_entity(ORDERS, &active(1), &items).await.unwrap();
    let embedded = row["_Items"].as_array().unwrap();
    assert_eq!(embedded.len(), 2);
    assert_eq!(embedded[0]["ID"], json!(uuid(11)));
    assert_eq!(embedded[0]["IsActiveEntity"], json!(true));
    assert_eq!(embedded[0]["Qty"], json!(1));
    assert_eq!(embedded[0]["Order"]["Status"], json!("New"));
    for hidden in ["Material", "Order_ID"] {
        assert!(embedded[0].get(hidden).is_none(), "{hidden}");
    }

    let customer = async |fields: &[&str]| {
        store
            .read_entity(ORDERS, &active(1), &query("Customer", fields))
            .await
            .map(|row| row["Customer"].clone())
    };
    assert!(customer(&["ID"]).await.unwrap().get("Name").is_none());
    for fields in [&["Name"][..], &["*"], &[]] {
        assert_eq!(
            customer(fields).await.unwrap()["Name"],
            json!("Mueller GmbH"),
            "{fields:?}"
        );
    }
    assert!(customer(&["GibtsNicht"]).await.is_err());
}

/// `$select` in der Liste: `*` sind alle Felder, Navigationen erscheinen nur mit
/// `$expand`, ein unbekanntes Feld ist ein Fehler statt eines Platzhalters.
#[tokio::test]
async fn select_returns_only_existing_fields() {
    let store = seeded().await;
    let select = async |fields: &[&str], expand: Option<&str>| {
        let mut query = ODataQuery::new();
        query.select = fields.iter().map(|f| f.to_string()).collect();
        if let Some(nav) = expand {
            query = query.expand(nav);
        }
        let rows = store.get_collection(ORDERS, &query).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id(), uuid(1).into());
        assert!(rows[0].is_active_entity());
        Ok::<_, data_store::StoreError>(json!(rows[0]))
    };

    let row = select(&["Status"], None).await.unwrap();
    assert_eq!(row["Status"], json!("New"));
    assert!(row.get("Amount").is_none(), "{row}");

    for fields in [&["*"][..], &["Status", "*"], &[]] {
        let row = select(fields, None).await.unwrap();
        assert_eq!(row["Amount"], json!(150), "{fields:?}");
        assert_eq!(row["Status"], json!("New"), "{fields:?}");
        assert!(row.get("*").is_none(), "{fields:?}");
    }

    let row = select(&["_Items", "Customer"], None).await.unwrap();
    for absent in ["_Items", "Customer", "Customer_ID", "Amount"] {
        assert!(row.get(absent).is_none(), "{absent}: {row}");
    }
    let row = select(&["Status", "Customer"], Some("Customer"))
        .await
        .unwrap();
    assert_eq!(row["Customer"]["Name"], json!("Mueller GmbH"));
    assert!(row.get("Customer_ID").is_none(), "{row}");

    // Eigenschaften des Draft-Modells sind gueltig, auch ohne eigene Spalte.
    let draft_fields = ["DraftMessages", "DraftAdministrativeData", "SiblingEntity"];
    let row = select(&draft_fields, None).await.unwrap();
    assert!(row.get("Amount").is_none(), "{row}");

    assert!(matches!(
        select(&["Status", "GibtsNicht"], None).await,
        Err(data_store::StoreError::PropertyNotFound(_))
    ));
    let unknown = ODataQuery::new().select("GibtsNicht");
    assert!(matches!(
        store.read_entity(ORDERS, &active(1), &unknown).await,
        Err(data_store::StoreError::PropertyNotFound(_))
    ));
}

// ---------------------------------------------------------------------------
// Schema-Durchsetzung
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_field_on_create_is_rejected() {
    let store = store().await;
    let err = store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(1), "IsActiveEntity": true, "Bogus": 1}),
        )
        .await
        .expect_err("unbekanntes Feld muss auffallen");
    assert!(err.to_string().contains("Bogus"), "{err}");
}

#[tokio::test]
async fn unknown_field_on_patch_is_rejected() {
    let store = seeded().await;
    assert!(store
        .patch_entity(ORDERS, &active(1), &json!({"Bogus": 1}))
        .await
        .is_err());
}

#[tokio::test]
async fn unknown_entity_set_is_rejected() {
    let store = store().await;
    assert!(store
        .get_collection("NichtDaSet", &ODataQuery::new())
        .await
        .is_err());
}

#[tokio::test]
async fn type_mismatch_is_reported() {
    let store = store().await;
    let err = store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(1), "IsActiveEntity": true, "Amount": {"nested": true}}),
        )
        .await
        .expect_err("Objekt passt nicht in eine Int-Spalte");
    assert!(err.to_string().contains("Amount"), "{err}");
}

// ---------------------------------------------------------------------------
// SQL-Uebersetzung
// ---------------------------------------------------------------------------

#[tokio::test]
async fn filter_on_unknown_column_is_an_error_not_an_empty_result() {
    let store = seeded().await;
    let query = ODataQuery::new().filter(bin(
        BinOp::Eq,
        Expr::Identifier("Nope".into()),
        Expr::String("x".into()),
    ));
    let err = store
        .get_collection(ORDERS, &query)
        .await
        .expect_err("Tippfehler darf nicht als 'kein Treffer' durchgehen");
    assert!(err.to_string().contains("Nope"), "{err}");
}

#[tokio::test]
async fn untranslatable_function_fails_loudly() {
    let store = seeded().await;
    let query = ODataQuery::new().filter(Expr::FunctionCall {
        name: "floor".into(),
        args: vec![Expr::Identifier("Amount".into())],
    });
    let err = store
        .get_collection(ORDERS, &query)
        .await
        .expect_err("floor ist nicht uebersetzbar - lieber Fehler als falsches Ergebnis");
    assert!(err.to_string().contains("floor"), "{err}");
}

#[tokio::test]
async fn collection_paths_without_lambda_are_rejected() {
    let store = seeded().await;
    let query = lambda_query("_Items/Material eq 'M-100'");
    assert!(store.get_collection(ORDERS, &query).await.is_err());
}

fn lambda_query(filter: &str) -> ODataQuery {
    ODataQuery::new().filter(Expr::parse(filter).expect("parst"))
}

#[tokio::test]
async fn to_one_filter_uses_the_visible_associated_record() {
    let store = seeded().await;
    let customer = lambda_query("Customer/Name eq 'Mueller GmbH'");
    assert_eq!(
        store.get_collection(ORDERS, &customer).await.unwrap().len(),
        1
    );

    store.draft_edit(ORDERS, &active(1)).await.unwrap();
    assert_eq!(
        store.get_collection(ORDERS, &customer).await.unwrap().len(),
        1
    );

    store.draft_edit("CustomerSet", &active(100)).await.unwrap();
    store
        .patch_entity(
            "CustomerSet",
            &draft(100),
            &json!({"Name": "Changed customer"}),
        )
        .await
        .unwrap();
    assert!(store
        .get_collection(ORDERS, &customer)
        .await
        .unwrap()
        .is_empty());
    let changed = lambda_query("Customer/Name eq 'Changed customer'");
    assert_eq!(
        store.get_collection(ORDERS, &changed).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn explicit_active_filter_can_read_a_record_with_a_draft() {
    let store = seeded().await;
    store.draft_edit(ORDERS, &active(1)).await.unwrap();

    let active_only = lambda_query("IsActiveEntity eq true and Amount eq 150");
    let rows = store.get_collection(ORDERS, &active_only).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].is_active_entity());
    assert_eq!(store.count(ORDERS, &active_only).await, 1);

    let default = lambda_query("Amount eq 150");
    let rows = store.get_collection(ORDERS, &default).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].is_active_entity());
}

#[tokio::test]
async fn any_lambda_selects_parents_with_a_matching_child() {
    let store = seeded().await;
    let hit = lambda_query("_Items/any(i: i/Material eq 'M-100')");
    assert_eq!(store.get_collection(ORDERS, &hit).await.unwrap().len(), 1);
    let miss = lambda_query("_Items/any(i: i/Material eq 'M-999')");
    assert_eq!(store.get_collection(ORDERS, &miss).await.unwrap().len(), 0);
}

#[tokio::test]
async fn all_lambda_requires_every_child_to_match() {
    let store = seeded().await;
    let all_qty_one = lambda_query("_Items/all(i: i/Qty eq 1)");
    assert_eq!(
        store
            .get_collection(ORDERS, &all_qty_one)
            .await
            .unwrap()
            .len(),
        1
    );
    let all_m100 = lambda_query("_Items/all(i: i/Material eq 'M-100')");
    assert_eq!(
        store.get_collection(ORDERS, &all_m100).await.unwrap().len(),
        0
    );
}

#[tokio::test]
async fn lambda_over_empty_collection_any_false_all_true() {
    let store = seeded().await;
    store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(2), "IsActiveEntity": true, "Customer_ID": uuid(100),
                    "Amount": 5, "Status": "Open"}),
        )
        .await
        .unwrap();
    // Auftrag 2 hat keine Positionen.
    let any = lambda_query("_Items/any(i: i/Qty eq 1)");
    assert_eq!(store.get_collection(ORDERS, &any).await.unwrap().len(), 1);
    let all = lambda_query("_Items/all(i: i/Qty eq 1)");
    assert_eq!(store.get_collection(ORDERS, &all).await.unwrap().len(), 2);
}

#[tokio::test]
async fn lambda_predicate_can_follow_to_one_navigations() {
    let store = seeded().await;
    let query = lambda_query("_Items/any(i: i/Order/Customer/Name eq 'Mueller GmbH')");
    assert_eq!(store.get_collection(ORDERS, &query).await.unwrap().len(), 1);
}

#[tokio::test]
async fn sibling_lambdas_are_anded_on_the_same_parent() {
    let store = seeded().await;
    store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(2), "IsActiveEntity": true, "Customer_ID": uuid(100),
                    "Amount": 5, "Status": "Open"}),
        )
        .await
        .unwrap();
    store
        .create_entity(
            ITEMS,
            &json!({"ID": uuid(12), "IsActiveEntity": true, "Order_ID": uuid(2),
                    "Material": "M-100", "Qty": 1}),
        )
        .await
        .unwrap();
    // Auftrag 1 hat M-100 und M-200, Auftrag 2 nur M-100.
    let both = lambda_query(
        "_Items/any(i: i/Material eq 'M-100') and _Items/any(j: j/Material eq 'M-200')",
    );
    assert_eq!(store.get_collection(ORDERS, &both).await.unwrap().len(), 1);
    let same_var = lambda_query(
        "_Items/any(i: i/Material eq 'M-100') and _Items/any(i: i/Material eq 'M-200')",
    );
    assert_eq!(
        store.get_collection(ORDERS, &same_var).await.unwrap().len(),
        1
    );
    let one = lambda_query("_Items/any(i: i/Material eq 'M-100')");
    assert_eq!(store.get_collection(ORDERS, &one).await.unwrap().len(), 2);
}

#[tokio::test]
async fn string_functions_translate_to_sql() {
    let store = seeded().await;
    let cases = vec![
        (
            "contains",
            vec![Expr::Identifier("Status".into()), Expr::String("e".into())],
        ),
        (
            "startswith",
            vec![Expr::Identifier("Status".into()), Expr::String("Ne".into())],
        ),
        (
            "endswith",
            vec![Expr::Identifier("Status".into()), Expr::String("ew".into())],
        ),
    ];
    for (name, args) in cases {
        let query = ODataQuery::new().filter(Expr::FunctionCall {
            name: name.into(),
            args,
        });
        let result = store.get_collection(ORDERS, &query).await.expect(name);
        assert_eq!(result.len(), 1, "{name} sollte 'New' treffen");
    }
}

/// Werte gehen als Parameter in die Anweisung - ein Anfuehrungszeichen im
/// Suchbegriff darf nichts kaputt machen.
#[tokio::test]
async fn filter_values_are_bound_not_interpolated() {
    let store = seeded().await;
    let query = ODataQuery::new().filter(bin(
        BinOp::Eq,
        Expr::Identifier("Status".into()),
        Expr::String("'; DROP TABLE \"OrderSet\"; --".into()),
    ));
    assert_eq!(store.get_collection(ORDERS, &query).await.unwrap().len(), 0);
    // Tabelle steht noch.
    assert_eq!(
        store
            .get_collection(ORDERS, &ODataQuery::new())
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn orderby_on_unknown_column_is_an_error() {
    let store = seeded().await;
    let query = ODataQuery::new().order_by("Nope", SortDirection::Asc);
    assert!(store.get_collection(ORDERS, &query).await.is_err());
}

/// `$orderby` ueber eine einwertige Navigation, wie es eine Verknuepfungsspalte der Liste schickt.
#[tokio::test]
async fn orderby_follows_a_to_one_navigation() {
    let store = seeded().await;
    // Ohne Kunde: NULL steht aufsteigend vorn.
    store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(3), "IsActiveEntity": true, "Amount": 1, "Status": "New"}),
        )
        .await
        .unwrap();
    store
        .create_entity(
            "CustomerSet",
            &json!({"ID": uuid(101), "IsActiveEntity": true, "Name": "Schmidt AG"}),
        )
        .await
        .unwrap();
    store
        .create_entity(
            ORDERS,
            &json!({"ID": uuid(2), "IsActiveEntity": true, "Customer_ID": uuid(101), "Amount": 480}),
        )
        .await
        .unwrap();
    let amounts = async |query: ODataQuery| {
        let rows = store.get_collection(ORDERS, &query).await.unwrap();
        rows.iter()
            .map(|row| row["Amount"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    use SortDirection::{Asc, Desc};
    let by_name = |direction| ODataQuery::new().order_by("Customer/Name", direction);
    assert_eq!(amounts(by_name(Asc)).await, [1, 150, 480]);
    assert_eq!(amounts(by_name(Desc)).await, [480, 150, 1]);

    // Die Navigationsspalte muss nicht in `$select` stehen; Filter und Seiten wirken weiter.
    let mut query = by_name(Desc).filter(bin(
        BinOp::Gt,
        Expr::Identifier("Amount".into()),
        Expr::Number(100.0),
    ));
    query.select = vec!["Amount".into()];
    query.top = Some(1);
    assert_eq!(amounts(query).await, [480]);

    // Ein Entwurf des Kunden zaehlt vor dessen aktivem Stand, wie in `$filter`.
    store
        .create_entity(
            "CustomerSet",
            &json!({"ID": uuid(101), "IsActiveEntity": false, "Name": "Aachen AG"}),
        )
        .await
        .unwrap();
    assert_eq!(amounts(by_name(Asc)).await, [1, 480, 150]);

    // Auch in der Sortierung eines `$expand`.
    let mut query = ODataQuery::new().expand("_Items");
    query.expand[0].nested_query.orderby = ODataQuery::new()
        .order_by("Order/Customer/Name", Asc)
        .order_by("Material", Desc)
        .orderby;
    let rows = store.get_collection(ORDERS, &query).await.unwrap();
    let order = rows.iter().find(|row| row["Amount"] == 150).unwrap();
    let materials: Vec<_> = order["_Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["Material"])
        .collect();
    assert_eq!(materials, ["M-200", "M-100"]);

    // Eine Collection hat keinen eindeutigen Wert.
    let query = ODataQuery::new().order_by("_Items/Material", Asc);
    assert!(store.get_collection(ORDERS, &query).await.is_err());
}

#[tokio::test]
async fn not_and_null_comparison_translate() {
    let store = seeded().await;
    let query = ODataQuery::new().filter(Expr::UnaryNot(Box::new(bin(
        BinOp::Eq,
        Expr::Identifier("Status".into()),
        Expr::String("New".into()),
    ))));
    assert_eq!(store.get_collection(ORDERS, &query).await.unwrap().len(), 0);

    let is_null = ODataQuery::new().filter(bin(
        BinOp::Eq,
        Expr::Identifier("Status".into()),
        Expr::Null,
    ));
    assert_eq!(
        store.get_collection(ORDERS, &is_null).await.unwrap().len(),
        0
    );
}

// ---------------------------------------------------------------------------
// Fremdschluessel und Kaskaden
// ---------------------------------------------------------------------------

/// Beweist, dass die Kaskade die Datenbank macht: `delete_entity_tree_only`
/// setzt genau ein DELETE ab, die Kinder verschwinden trotzdem.
#[tokio::test]
async fn composition_cascade_is_enforced_by_the_database() {
    let store = seeded().await;
    assert_eq!(store.count_state(ITEMS, true).await, 2);
    store
        .delete_entity_tree_only(ORDERS, &active(1))
        .await
        .expect("delete");
    assert_eq!(
        store.count_state(ITEMS, true).await,
        0,
        "ON DELETE CASCADE muss die Positionen mitnehmen"
    );
}

#[tokio::test]
async fn child_under_missing_parent_is_rejected() {
    let store = store().await;
    let err = store
        .create_entity(
            ITEMS,
            &json!({"ID": uuid(10), "IsActiveEntity": true, "Order_ID": uuid(999),
                    "Material": "M-1", "Qty": 1}),
        )
        .await
        .expect_err("Position ohne Auftrag");
    assert!(format!("{err}").contains("999") || format!("{err}").contains("nicht gefunden"));
}

/// Der Fremdschluessel schliesst `IsActiveEntity` ein: ein Draft-Kind kann
/// nicht unter einem rein aktiven Parent haengen.
#[tokio::test]
async fn draft_child_requires_a_draft_parent() {
    let store = seeded().await;
    let err = store
        .create_entity(
            ITEMS,
            &json!({"ID": uuid(13), "IsActiveEntity": false, "Order_ID": uuid(1),
                    "Material": "M-3", "Qty": 1}),
        )
        .await
        .expect_err("kein Draft-Parent vorhanden");
    assert!(!format!("{err}").is_empty());
}

// ---------------------------------------------------------------------------
// Abgeleitete Draft-Flags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn has_draft_entity_is_computed_from_the_sibling() {
    let store = seeded().await;
    let before = store
        .read_entity(ORDERS, &active(1), &ODataQuery::new())
        .await
        .unwrap();
    assert!(!before.has_draft_entity());

    store.draft_edit(ORDERS, &active(1)).await.unwrap();

    let after = store
        .read_entity(ORDERS, &active(1), &ODataQuery::new())
        .await
        .unwrap();
    assert!(
        after.has_draft_entity(),
        "abgeleitet aus der Existenz des Drafts, nicht gespeichert"
    );
    let draft_row = store
        .read_entity(ORDERS, &draft(1), &ODataQuery::new())
        .await
        .unwrap();
    assert!(draft_row.has_active_entity());
}

// ---------------------------------------------------------------------------
// DDL / Migration
// ---------------------------------------------------------------------------

fn schema_v1() -> Schema {
    Schema::builder()
        .set(
            EntitySet::new("ThingSet", "Thing")
                .drafts()
                .column(Column::new(
                    "Name",
                    DataType::String {
                        max_length: Some(10),
                    },
                )),
        )
        .build()
        .unwrap()
}

fn schema_v2() -> Schema {
    Schema::builder()
        .set(
            EntitySet::new("ThingSet", "Thing")
                .drafts()
                .column(Column::new(
                    "Name",
                    DataType::String {
                        max_length: Some(10),
                    },
                ))
                .column(Column::new(
                    "Note",
                    DataType::String {
                        max_length: Some(99),
                    },
                )),
        )
        .build()
        .unwrap()
}

#[tokio::test]
async fn additive_migration_adds_columns_and_keeps_data() {
    let first = fixture_with(Arc::new(StaticSchema::new(schema_v1()))).await;
    first
        .create_entity(
            "ThingSet",
            &json!({"ID": uuid(1), "IsActiveEntity": true, "Name": "alt"}),
        )
        .await
        .unwrap();

    let store = open_on(
        &first.schema,
        Arc::new(StaticSchema::with_revision(schema_v2(), 2)),
    )
    .await;

    let read = store
        .read_entity("ThingSet", &active(1), &ODataQuery::new())
        .await
        .expect("Bestandsdaten ueberleben");
    assert_eq!(read["Name"], json!("alt"));
    assert_eq!(read["Note"], json!(null), "neue Spalte ist NULL");

    store
        .patch_entity("ThingSet", &active(1), &json!({"Note": "neu"}))
        .await
        .expect("neue Spalte ist beschreibbar");
}

#[tokio::test]
async fn destructive_changes_are_reported_not_applied() {
    let first = fixture_with(Arc::new(StaticSchema::with_revision(schema_v2(), 2))).await;
    // Zurueck auf v1: 'Note' ist im Schema weg, in der Datenbank noch da.
    let store = open_on(&first.schema, Arc::new(StaticSchema::new(schema_v1()))).await;
    let pending = store.pending_destructive_changes().await.unwrap();
    assert!(
        pending.iter().any(|p| p.contains("Note")),
        "Spaltenverlust muss gemeldet werden: {pending:?}"
    );
}

#[tokio::test]
async fn reopening_with_the_same_revision_is_a_no_op() {
    let store = store().await;
    assert!(
        !store.refresh_schema().await.unwrap(),
        "keine Migration noetig"
    );
}

// ---------------------------------------------------------------------------
// Typen
// ---------------------------------------------------------------------------

#[tokio::test]
async fn decimals_keep_their_precision() {
    let schema = Schema::builder()
        .set(
            EntitySet::new("MoneySet", "Money")
                .drafts()
                .column(Column::new(
                    "Amount",
                    DataType::Decimal {
                        precision: 15,
                        scale: 2,
                    },
                )),
        )
        .build()
        .unwrap();
    let store = fixture_with(Arc::new(StaticSchema::new(schema))).await;
    store
        .create_entity(
            "MoneySet",
            &json!({"ID": uuid(1), "IsActiveEntity": true, "Amount": 1234.56}),
        )
        .await
        .unwrap();
    let read = store
        .read_entity("MoneySet", &active(1), &ODataQuery::new())
        .await
        .unwrap();
    // Dezimalzahlen gehen als JSON-String hinaus, siehe `param_to_json`.
    assert_eq!(read["Amount"], json!("1234.56"));
}

#[tokio::test]
async fn count_state_distinguishes_drafts() {
    let store = seeded().await;
    assert_eq!(store.count_state(ORDERS, true).await, 1);
    assert_eq!(store.count_state(ORDERS, false).await, 0);
    store.draft_edit(ORDERS, &active(1)).await.unwrap();
    assert_eq!(store.count_state(ORDERS, false).await, 1);
}

#[tokio::test]
async fn navigation_builder_is_not_supported() {
    // Metadaten kommen ausschliesslich ueber die SchemaSource.
    let store = seeded().await;
    store.set_navigations(vec![]); // wirkungslos, aber kein Fehler
    assert_eq!(store.count_state(ORDERS, true).await, 1);
}

#[tokio::test]
async fn sibling_of_missing_record_is_an_error() {
    let store = seeded().await;
    assert!(store.read_sibling_entity(ORDERS, &active(1)).await.is_err());
    let _ = EntityKey::new(uuid(1), true);
}

// ---------------------------------------------------------------------------
// Transaktionen
// ---------------------------------------------------------------------------

/// Schema mit einer Pflichtspalte, damit ein Schreibversuch gezielt an der
/// Datenbank scheitern kann.
fn strict_schema() -> Schema {
    Schema::builder()
        .set(
            EntitySet::new("TicketSet", "Ticket")
                .drafts()
                .column(Column::new("Titel", DataType::String { max_length: None }).required()),
        )
        .build()
        .expect("Schema")
}

async fn strict_store() -> Fixture {
    fixture_with(Arc::new(StaticSchema::new(strict_schema()))).await
}

/// Ein Draft entsteht in zwei Anweisungen: erst die Verwaltungsdaten, dann
/// der Satz selbst. Scheitert die zweite, darf die erste nicht stehen
/// bleiben - ein Draft-Kopf ohne Satz ist von aussen nicht mehr erreichbar
/// und damit auch nicht mehr aufraeumbar.
#[tokio::test]
async fn a_failed_create_leaves_no_orphaned_draft_administration() {
    let store = strict_store().await;
    assert_eq!(store.count_draft_admin().await, 0);

    let result = store
        .create_entity(
            "TicketSet",
            &json!({"ID": uuid(1), "IsActiveEntity": false}),
        )
        .await;
    assert!(result.is_err(), "Pflichtspalte fehlt, das muss scheitern");

    assert_eq!(
        store.count_draft_admin().await,
        0,
        "die Verwaltungsdaten des gescheiterten Drafts sind zurueckgerollt"
    );
    assert_eq!(store.count_state("TicketSet", false).await, 0);
}

/// Der Gegenbeweis: gelingt das Anlegen, stehen beide Teile.
#[tokio::test]
async fn a_successful_create_writes_record_and_administration_together() {
    let store = strict_store().await;
    store
        .create_entity(
            "TicketSet",
            &json!({"ID": uuid(1), "IsActiveEntity": false, "Titel": "Drucker klemmt"}),
        )
        .await
        .expect("Anlegen gelingt");
    assert_eq!(store.count_state("TicketSet", false).await, 1);
    assert_eq!(store.count_draft_admin().await, 1);
}

/// Ein gescheitertes Patch darf den gespeicherten Satz nicht halb
/// veraendert zuruecklassen.
#[tokio::test]
async fn a_failed_patch_changes_nothing() {
    let store = strict_store().await;
    store
        .create_entity(
            "TicketSet",
            &json!({"ID": uuid(1), "IsActiveEntity": false, "Titel": "Drucker klemmt"}),
        )
        .await
        .unwrap();

    let key = EntityKey::new(uuid(1), false);
    let result = store
        .patch_entity("TicketSet", &key, &json!({"Titel": null}))
        .await;
    assert!(result.is_err(), "Pflichtspalte darf nicht geleert werden");

    let record = store
        .read_entity("TicketSet", &key, &ODataQuery::new())
        .await
        .unwrap();
    assert_eq!(record.get("Titel"), Some(json!("Drucker klemmt")));
    assert_eq!(store.count_draft_admin().await, 1);
}

/// Regression: ein verworfener Entwurf hinterliess seine Verwaltungszeile
/// in `DraftAdministrativeData` (sie wurde nie entfernt).
#[tokio::test]
async fn discarded_draft_removes_its_admin_row() {
    let store = seeded().await;
    let before = store.count_draft_admin().await;
    store.draft_edit(ORDERS, &active(1)).await.unwrap();
    // Jeder Knoten des Entwurfsbaums (Auftrag plus Positionen) hat eine Zeile.
    assert!(store.count_draft_admin().await > before);
    store.delete_entity(ORDERS, &draft(1)).await.unwrap();
    assert_eq!(store.count_draft_admin().await, before);
}

/// Regression: auch die Aktivierung entfernt die Verwaltungszeile des Entwurfs.
#[tokio::test]
async fn activated_draft_removes_its_admin_row() {
    let store = seeded().await;
    let before = store.count_draft_admin().await;
    store.draft_edit(ORDERS, &active(1)).await.unwrap();
    assert!(store.count_draft_admin().await > before);
    store.draft_activate(ORDERS, &draft(1)).await.unwrap();
    assert_eq!(store.count_draft_admin().await, before);
}

#[tokio::test]
async fn grouped_counts() {
    conformance::aggregates(&*store().await).await;
}
