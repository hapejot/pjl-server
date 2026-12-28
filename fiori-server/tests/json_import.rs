//! JSON-Import mit echtem Store und echtem JQ-Kindprozess.

use std::collections::HashSet;
use std::sync::Arc;

use data_store::{DraftDataStore, EntityKey, StaticSchema};
use fiori_server::hook::{Extender, Hook, HookError, Operation};
use fiori_server::json_import::{Definition, ImportError, Mode, Report, import, validate};
use fiori_server::server::seed_value_lists;
use fiori_server::system_user::{CURRENT_USER, SystemUserHook, ensure_default_user};
use jq_sandbox::{Limits, Sandbox};
use odata::query::ODataQuery;
use serde_json::{Value, json};
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;

fn dictionary() -> DataDictionary {
    let atom = |name: &str, edm: &str, more: Value| {
        let mut atom = json!({"name": name, "label": name, "edm_type": edm});
        for (key, value) in more.as_object().unwrap() {
            atom[key] = value.clone();
        }
        json!({"Atom": atom})
    };
    let text = |name: &str| atom(name, "Edm.String", json!({}));
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "crm"}],
        "value_lists": [{"id": "79714635-4b3e-51a6-be78-dc009beb5f3c", "name": "AccountStatus",
            "values": [{"code": "new", "label": "Neu", "sort": 1},
                       {"code": "active", "label": "Aktiv", "sort": 2}]}],
        "entities": [
            {"name": "Account", "package": "crm", "type_name_plural": "Accounts", "fields": [
                text("name"),
                atom("city", "Edm.String", json!({"max_length": 10})),
                atom("revenue", "Edm.Decimal", json!({"precision": 15, "scale": 2})),
                atom("founded", "Edm.Date", json!({})),
                atom("origin", "Edm.String", json!({"immutable": true})),
                atom("score", "Edm.Int32", json!({"computed": true})),
                atom("status", "Edm.String", json!({"value_list": {"FieldValueList":
                    {"list_id": "79714635-4b3e-51a6-be78-dc009beb5f3c", "prefer_dialog": false}}})),
            ]},
            {"name": "Contact", "package": "crm", "type_name_plural": "Contacts",
             "fields": [text("name"), text("email")]},
            {"name": "Task", "package": "crm", "type_name_plural": "Tasks",
             "fields": [text("name"), text("note")]},
            {"name": "Currency", "package": "crm", "type_name_plural": "Currencies",
             "draft_enabled": false, "primary_key": "code", "fields": [text("code"), text("name")]},
        ],
        "relationships": [
            {"name": "contact_account", "package": "crm", "one": "Account", "one_field": "_Contacts",
             "many": "Contact", "many_property": "account"},
            {"name": "contact_task", "package": "crm", "one": "Contact", "one_field": "_Tasks",
             "many": "Task", "many_property": "contact", "owned": true},
        ],
        "apps": []
    }))
    .unwrap();
    ddic.inject_system_user();
    ddic.apply_value_list_lookups().unwrap();
    ddic
}

/// Lehnt Firmen namens "Verboten" ab, wie es ein Skript der Zielentitaet koennte.
struct Reject;

#[async_trait::async_trait]
impl Hook for Reject {
    fn read_hooks(&self, _set_name: &str) -> data_store::ReadHooks {
        Default::default()
    }

    async fn before(
        &self,
        _store: &Extender,
        _set: &str,
        _op: Operation,
        value: &mut Value,
    ) -> Result<(), HookError> {
        if value["name"] == "Verboten" {
            return Err(HookError::Hook("Firma ist gesperrt".into()));
        }
        Ok(())
    }
}

struct Server {
    store: Arc<dyn DraftDataStore>,
    ddic: DataDictionary,
    sandbox: Sandbox,
}

async fn server() -> Server {
    let base = dictionary();
    let mut ddic = base.clone();
    ddic.activate();
    let schema = spec_schema::schema_from_ddic(&ddic).unwrap();
    let inner = RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
        .await
        .unwrap();
    ensure_default_user(&inner).await.unwrap();
    let audited: HashSet<_> = base
        .entities()
        .iter()
        .filter(|e| e.is_audited())
        .map(|e| e.setname())
        .collect();
    let store = Extender::new(Arc::new(inner), Arc::new(SystemUserHook::new(audited))).unwrap();
    let store = Extender::chain(store, vec![Arc::new(Reject) as Arc<dyn Hook>]);
    seed_value_lists(store.as_ref(), &base).await.unwrap();
    Server {
        store,
        ddic,
        sandbox: Sandbox::new(env!("CARGO_BIN_EXE_pjl-runtime"), Limits::default()),
    }
}

fn definition(target: &str, match_fields: &str, script: &str) -> Definition {
    Definition {
        target_entity: target.into(),
        script: script.into(),
        match_fields: match_fields.into(),
    }
}

impl Server {
    async fn try_import(
        &self,
        definition: &Definition,
        rows: Value,
        mode: Mode,
    ) -> Result<Report, ImportError> {
        import(
            self.store.as_ref(),
            &self.ddic,
            &self.sandbox,
            definition,
            rows.to_string().as_bytes(),
            mode,
        )
        .await
    }

    /// Import ohne Umformung.
    async fn import(&self, target: &str, match_fields: &str, rows: Value) -> Report {
        self.try_import(&definition(target, match_fields, "."), rows, Mode::Run)
            .await
            .unwrap()
    }

    async fn all(&self, set: &str) -> Vec<Value> {
        let mut rows: Vec<Value> = self
            .store
            .get_collection(set, &ODataQuery::new())
            .await
            .unwrap()
            .iter()
            .map(|record| serde_json::to_value(record).unwrap())
            .collect();
        rows.sort_by_key(|row| row["name"].to_string());
        rows
    }

    async fn open_draft(&self, set: &str, id: &Value) {
        let key = EntityKey::new_active(id.as_str().unwrap());
        self.store.draft_edit(set, &key).await.unwrap();
    }
}

/// (neu, geaendert, unveraendert, doppelt, fehlerhaft)
fn counts(report: &Report) -> (usize, usize, usize, usize, usize) {
    (
        report.created,
        report.updated,
        report.unchanged,
        report.duplicates,
        report.failed,
    )
}

fn messages(report: &Report) -> Vec<String> {
    report
        .errors
        .iter()
        .map(|error| format!("{}: {}", error.row, error.message))
        .collect()
}

#[tokio::test]
async fn accounts_and_contacts_from_one_file() {
    let server = server().await;
    let file = json!({"Kunden": {"rows": [
        {"Firma": "Muster GmbH", "Name": "Anna Test"},
        {"Firma": "Muster GmbH", "Name": "Ben Test"},
        {"Firma": "A/B GmbH", "Name": "Anna Test"},
        {"Firma": "Nur Firma KG", "Name": null},
        {"Firma": null, "Name": "Ohne Firma"},
    ]}});
    let accounts = definition(
        "Account",
        "lower(name)",
        "[.Kunden.rows[] | select(.Firma) | {name: .Firma}] | unique",
    );
    let contacts = definition(
        "Contact",
        "name, account_ID",
        "[.Kunden.rows[] | select(.Name) | {name: .Name, account_ID: .Firma}] | unique",
    );

    let check = server
        .try_import(&accounts, file.clone(), Mode::Check)
        .await
        .unwrap();
    assert_eq!(counts(&check), (3, 0, 0, 0, 0));
    assert!(server.all("AccountSet").await.is_empty());

    for expected in [
        ((3, 0, 0, 0, 0), (4, 0, 0, 0, 0)),
        ((0, 0, 3, 0, 0), (0, 0, 4, 0, 0)),
    ] {
        let first = server
            .try_import(&accounts, file.clone(), Mode::Run)
            .await
            .unwrap();
        let second = server
            .try_import(&contacts, file.clone(), Mode::Run)
            .await
            .unwrap();
        assert_eq!((counts(&first), counts(&second)), expected, "{second:?}");
    }

    let accounts = server.all("AccountSet").await;
    let contacts = server.all("ContactSet").await;
    let account_of = |contact: &Value| {
        accounts
            .iter()
            .find(|a| a["ID"] == contact["account_ID"])
            .map(|a| a["name"].as_str().unwrap())
    };
    let mut pairs: Vec<_> = contacts
        .iter()
        .map(|c| (c["name"].as_str().unwrap(), account_of(c)))
        .collect();
    pairs.sort();
    assert_eq!(
        pairs,
        [
            ("Anna Test", Some("A/B GmbH")),
            ("Anna Test", Some("Muster GmbH")),
            ("Ben Test", Some("Muster GmbH")),
            ("Ohne Firma", None),
        ]
    );
    assert!(contacts.iter().all(|c| c["IsActiveEntity"] == json!(true)));
}

#[tokio::test]
async fn existing_records_are_matched_and_only_changes_are_written() {
    let server = server().await;
    server
        .store
        .create_entity(
            "AccountSet",
            &json!({"name": "Müller AG", "city": "Ulm", "revenue": "1.50", "IsActiveEntity": true}),
        )
        .await
        .unwrap();

    let same = json!([{"name": "Müller AG", "revenue": 1.5}]);
    assert_eq!(
        counts(&server.import("Account", "name", same).await),
        (0, 0, 1, 0, 0)
    );

    let rows = json!([{"name": "MÜLLER AG", "city": "Bonn"}]);
    let report = server.import("Account", "lower(name)", rows.clone()).await;
    assert_eq!(counts(&report), (0, 1, 0, 0, 0));
    let accounts = server.all("AccountSet").await;
    assert_eq!(accounts.len(), 1);
    // Die Schreibweise im Bestand bleibt, ebenso nicht gelieferte Felder.
    assert_eq!(accounts[0]["name"], "Müller AG");
    assert_eq!(accounts[0]["city"], "Bonn");
    assert_eq!(accounts[0]["revenue"], "1.50");

    let exact = json!([{"name": "müller ag"}]);
    assert_eq!(
        counts(&server.import("Account", "name", exact).await),
        (1, 0, 0, 0, 0)
    );
    let report = server.import("Account", "upper(name)", rows).await;
    assert_eq!(
        messages(&report),
        ["1: Abgleich nicht eindeutig: 2 vorhandene Saetze"]
    );
}

#[tokio::test]
async fn repeated_rows_in_the_file() {
    let server = server().await;
    let rows = json!([
        {"name": "Muster GmbH", "city": "Ulm"},
        {"name": " muster gmbh ", "city": "Ulm"},
        {"name": "Muster GmbH", "city": "Bonn"},
        {"name": null, "city": "Bonn"},
        {"name": "  "},
    ]);
    let report = server.import("Account", "lower(name)", rows).await;
    assert_eq!(counts(&report), (1, 0, 0, 1, 3));
    assert_eq!(
        messages(&report),
        [
            "3: Gleiche Abgleichfelder wie Satz 1, aber andere Werte",
            "4: Abgleichfelder sind leer",
            "5: Abgleichfelder sind leer",
        ]
    );
    assert_eq!(server.all("AccountSet").await[0]["name"], "Muster GmbH");
}

#[tokio::test]
async fn bad_rows_do_not_stop_the_others() {
    let server = server().await;
    let rows = json!([
        {"name": "Gut 1", "founded": "2020-01-31", "status_ID": "active"},
        {"name": "Zu lang", "city": "Garmisch-Partenkirchen"},
        {"name": "Tippfehler", "stadt": "Ulm"},
        {"name": "Datum", "founded": "31.01.2020"},
        {"name": "Berechnet", "score": 5},
        {"name": "Audit", "CreatedAt": "2020-01-01T00:00:00Z"},
        {"name": "Schluessel", "ID": "79714635-4b3e-51a6-be78-dc009beb5f3c"},
        "kein Objekt",
        {"name": "Verboten"},
        {"name": "Gut 2", "status_ID": "Neu"},
    ]);
    let report = server.import("Account", "name", rows).await;
    assert_eq!((report.created, report.failed), (2, 8), "{report:?}");
    let rows: Vec<_> = report.errors.iter().map(|error| error.row).collect();
    assert_eq!(rows, [2, 3, 4, 5, 6, 7, 8, 9]);
    assert!(
        messages(&report)[7].contains("Firma ist gesperrt"),
        "{report:?}"
    );

    let accounts = server.all("AccountSet").await;
    let status = server.all("AccountStatusSet").await;
    let label = |account: &Value| {
        status
            .iter()
            .find(|s| s["ID"] == account["status_ID"])
            .unwrap()["value"]
            .clone()
    };
    assert_eq!(accounts.len(), 2);
    assert_eq!(
        (label(&accounts[0]), label(&accounts[1])),
        (json!("active"), json!("new"))
    );
}

/// `lower` und `upper` gelten bei Verweisen fuer den Namen in der Datei.
#[tokio::test]
async fn references_can_ignore_case() {
    let server = server().await;
    let accounts = json!([
        {"name": "Müller GmbH"}, {"name": "Zwilling"}, {"name": "ZWILLING"},
    ]);
    server.import("Account", "name", accounts).await;
    let contacts = json!([
        {"name": "Anna", "account_ID": "MÜLLER gmbh"},
        {"name": "Bernd", "account_ID": "Zwilling"},
        {"name": "Clara", "account_ID": "zwilling"},
        {"name": "Dora", "account_ID": "Müller"},
    ]);
    let exact = server
        .import("Contact", "name, account_ID", contacts.clone())
        .await;
    assert_eq!((exact.created, exact.failed), (1, 3), "{exact:?}");
    for (fields, created) in [
        ("name, lower(account_ID)", 1),
        ("name, upper(account_ID)", 0),
    ] {
        let report = server.import("Contact", fields, contacts.clone()).await;
        // Der genaue Treffer "Zwilling" geht vor, "zwilling" passt auf zwei Firmen.
        assert_eq!((report.created, report.failed), (created, 2), "{report:?}");
        assert_eq!(report.unchanged, 2 - created);
        assert!(messages(&report)[0].contains("nicht eindeutig (2 Saetze)"));
        assert!(messages(&report)[1].contains("kein Satz 'Müller'"));
    }

    // Auch ueber den Elternsatz und bei Codes aus Festwertlisten.
    let tasks = json!([{"name": "Anruf", "contact_ID": "müller gmbh/ANNA"}]);
    let report = server
        .import("Task", "name, lower(contact_ID)", tasks)
        .await;
    assert_eq!((report.created, report.failed), (1, 0), "{report:?}");
    let accounts = json!([{"name": "Neu", "status_ID": "ACTIVE"}]);
    let report = server
        .import("Account", "name, lower(status_ID)", accounts)
        .await;
    assert_eq!((report.created, report.failed), (1, 0), "{report:?}");
}

#[tokio::test]
async fn references_must_be_unique() {
    let server = server().await;
    let accounts = json!([
        {"name": "Doppelt", "city": "Ulm"}, {"name": "Doppelt", "city": "Bonn"},
        {"name": "Eins"}, {"name": "Zwei/Drei"},
    ]);
    server.import("Account", "name, city", accounts).await;
    let contacts = json!([
        {"name": "Anna", "account_ID": "Doppelt"},
        {"name": "Anna", "account_ID": "Fehlt"},
        {"name": "Anna", "account_ID": "79714635-4b3e-51a6-be78-dc009beb5f3c"},
        {"name": "Anna", "account_ID": "Eins"},
        {"name": "Anna", "account_ID": "Zwei/Drei"},
    ]);
    let report = server.import("Contact", "name, account_ID", contacts).await;
    assert_eq!((report.created, report.failed), (2, 3));
    assert!(messages(&report)[0].contains("nicht eindeutig (2 Saetze)"));

    // Gleichnamige Kontakte lassen sich ueber die Firma unterscheiden.
    let tasks = json!([
        {"name": "Anruf", "contact_ID": "Anna"},
        {"name": "Anruf", "contact_ID": "Eins/Anna"},
        {"name": "Brief", "contact_ID": "Zwei/Drei/Anna"},
    ]);
    let report = server.import("Task", "name, contact_ID", tasks).await;
    assert_eq!((report.created, report.failed), (2, 1), "{report:?}");
}

#[tokio::test]
async fn open_drafts_are_not_overwritten() {
    let server = server().await;
    server
        .import(
            "Contact",
            "name",
            json!([{"name": "Anna"}, {"name": "Ben"}]),
        )
        .await;
    let task = json!([{"name": "Anruf", "note": "alt", "contact_ID": "Anna"}]);
    server.import("Task", "name", task).await;
    let anna = server.all("ContactSet").await[0]["ID"].clone();
    server.open_draft("ContactSet", &anna).await;

    let rows = json!([{"name": "Anna", "email": "a@example.org"}, {"name": "Ben", "email": "b@example.org"}]);
    let report = server.import("Contact", "name", rows).await;
    assert_eq!(counts(&report), (0, 1, 0, 0, 1));
    assert_eq!(
        messages(&report),
        ["1: Der Datensatz hat einen offenen Entwurf"]
    );
    // Gleiche Werte sind trotz Entwurf kein Fehler.
    let report = server
        .import("Contact", "name", json!([{"name": "Anna"}]))
        .await;
    assert_eq!(counts(&report), (0, 0, 1, 0, 0));

    let rows = json!([
        {"name": "Anruf", "note": "neu"},
        {"name": "Brief", "contact_ID": "Anna"},
        {"name": "Mail", "contact_ID": "Ben"},
    ]);
    let report = server.import("Task", "name", rows).await;
    assert_eq!(counts(&report), (1, 0, 0, 0, 2), "{report:?}");
}

#[tokio::test]
async fn immutable_fields_and_own_keys() {
    let server = server().await;
    let rows = json!([{"name": "A", "origin": "Messe"}]);
    assert_eq!(
        counts(&server.import("Account", "name", rows.clone()).await),
        (1, 0, 0, 0, 0)
    );
    assert_eq!(
        counts(&server.import("Account", "name", rows).await),
        (0, 0, 1, 0, 0)
    );
    let report = server
        .import("Account", "name", json!([{"name": "A", "origin": "Web"}]))
        .await;
    assert_eq!(
        messages(&report),
        ["1: Feld 'origin' ist nach dem Anlegen nicht aenderbar"]
    );

    let rows = json!([{"code": "EUR", "name": "Euro"}, {"code": "USD", "name": "Dollar"}]);
    assert_eq!(
        counts(&server.import("Currency", "code", rows).await),
        (2, 0, 0, 0, 0)
    );
    let rows = json!([{"code": "EUR", "name": "Euro (neu)"}, {"name": "ohne Code"}]);
    assert_eq!(
        counts(&server.import("Currency", "code", rows).await),
        (0, 1, 0, 0, 1)
    );
    let rows = json!([{"code": "USD", "name": "Anderer Name"}, {"name": "ohne Code"}]);
    let report = server.import("Currency", "name", rows).await;
    assert_eq!(
        messages(&report),
        [
            "1: Schluessel 'USD' ist bereits vergeben",
            "2: Schluessel 'code' fehlt"
        ]
    );
}

#[tokio::test]
async fn audit_fields_name_the_importing_user() {
    let server = server().await;
    CURRENT_USER
        .scope(
            Some("import@example.org".into()),
            server.import("Account", "name", json!([{"name": "A"}])),
        )
        .await;
    let account = &server.all("AccountSet").await[0];
    let users = server.all("SystemUserSet").await;
    let creator = users.iter().find(|u| u["ID"] == account["CreatedBy_ID"]);
    assert_eq!(creator.unwrap()["name"], "import@example.org");
    assert!(account["CreatedAt"].is_string());
}

#[tokio::test]
async fn many_rows_and_many_errors() {
    let server = server().await;
    let rows: Vec<_> = (0..3000)
        .map(|n| json!({"name": format!("Firma {n}")}))
        .collect();
    let report = server.import("Account", "name", json!(rows)).await;
    assert_eq!(report.created, 3000);
    assert_eq!(
        server
            .import("Account", "name", json!(rows))
            .await
            .unchanged,
        3000
    );
    let bad: Vec<_> = (0..300).map(|n| json!({"nmae": n})).collect();
    let report = server.import("Account", "name", json!(bad)).await;
    assert_eq!((report.failed, report.errors.len()), (300, 100));
}

#[tokio::test]
async fn definitions_and_script_results_are_checked() {
    let server = server().await;
    let check = async |target: &str, fields: &str, script: &str| {
        validate(
            &server.ddic,
            &server.sandbox,
            &definition(target, fields, script),
        )
        .await
        .map_err(|error| error.to_string())
    };
    check("Contact", "lower(name), account_ID", "[.[]]")
        .await
        .unwrap();
    for (target, fields, script) in [
        ("Gibtsnicht", "name", "."),
        ("SystemUser", "name", "."),
        ("AccountStatus", "name", "."),
        ("Account", "", "."),
        ("Account", "nmae", "."),
        ("Account", "ID", "."),
        ("Account", "score", "."),
        ("Account", "lower(revenue)", "."),
        ("Account", "name", " "),
        ("Account", "name", "[.[]"),
        ("Account", "name", "env"),
    ] {
        assert!(
            check(target, fields, script).await.is_err(),
            "{target}/{fields}/{script}"
        );
    }
    for script in [".[]", ".[0]", "empty", "error(\"nein\")"] {
        let result = server
            .try_import(
                &definition("Account", "name", script),
                json!([{"name": "A"}, {"name": "B"}]),
                Mode::Run,
            )
            .await;
        assert!(result.is_err(), "{script}");
    }
    assert!(server.all("AccountSet").await.is_empty());
}
