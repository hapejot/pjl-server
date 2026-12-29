//! Datenbankzugriff aus Smalltalk-Skripten: suchen, anlegen, aendern, loeschen.

use std::collections::HashSet;
use std::sync::Arc;

use data_store::{DraftDataStore, EntityKey, StaticSchema};
use fiori_server::{
    AppState,
    config::{ServerConfig, ServerMode},
    extension::Extension,
    hook::Extender,
    smalltalk::SmalltalkExtension,
    srv,
    system_user::{CURRENT_USER, SystemUserHook, ensure_default_user},
};
use odata::query::ODataQuery;
use serde_json::{Value, json};
use smalltalk_hooks::SmalltalkHooks;
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tempfile::TempDir;
use tower::ServiceExt;

fn dictionary(with_action: bool) -> DataDictionary {
    let text =
        |name: &str| json!({"Atom": {"name": name, "label": name, "edm_type": "Edm.String"}});
    let actions = if with_action {
        json!([{"name": "run", "label": "Run"}])
    } else {
        json!([])
    };
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Site", "package": "test", "type_name_plural": "Sites",
             "fields": [text("host"), text("name"),
                {"Atom": {"name": "hits", "label": "Hits", "edm_type": "Edm.Int32"}},
                {"Atom": {"name": "seen", "label": "Seen", "edm_type": "Edm.String", "computed": true}}]},
            {"name": "Link", "package": "test", "type_name_plural": "Links",
             "fields": [text("url"), text("host"), text("result"),
                {"Atom": {"name": "origin", "label": "Origin", "edm_type": "Edm.String", "immutable": true}},
                {"Atom": {"name": "state", "label": "State", "edm_type": "Edm.String", "computed": true}}],
             "actions": actions},
            {"name": "LinkParameter", "package": "test", "type_name_plural": "LinkParameters",
             "fields": [text("name"), text("value")]},
            {"name": "Tag", "package": "test", "type_name_plural": "Tags",
             "draft_enabled": false, "fields": [text("name")]}
        ],
        "relationships": [
            {"name": "link_parameters", "package": "test", "one": "Link", "one_field": "_Parameters",
             "many": "LinkParameter", "many_property": "link", "owned": true}
        ],
        "apps": []
    }))
    .unwrap();
    ddic.inject_system_user();
    ddic
}

struct Server {
    store: Arc<dyn DraftDataStore>,
    state: AppState,
    _dir: TempDir,
}

/// Server mit Benutzerverwaltung und den angegebenen Skripten.
async fn server(scripts: &[(&str, &str)]) -> Server {
    let dir = TempDir::new().unwrap();
    for (entity, source) in scripts {
        std::fs::write(dir.path().join(format!("{entity}.st")), source).unwrap();
    }
    let ddic = dictionary(
        scripts
            .iter()
            .any(|(_, source)| source.contains("action_run")),
    );
    let hooks = SmalltalkHooks::load(dir.path()).unwrap();
    let extension = SmalltalkExtension::new(hooks).with_actions(&ddic).unwrap();
    let status = extension.status().unwrap().1;
    assert_eq!(status["errors"], json!({}), "{status}");

    let mut active = ddic.clone();
    active.activate();
    let schema = spec_schema::schema_from_ddic(&active).unwrap();
    let inner = Arc::new(
        RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap(),
    );
    ensure_default_user(inner.as_ref()).await.unwrap();
    let audited: HashSet<_> = ddic.entities().iter().map(|e| e.setname()).collect();
    let store = Extender::new(inner, Arc::new(SystemUserHook::new(audited))).unwrap();
    let store = Extender::chain(store, extension.hooks());
    let state = AppState::new(
        store.clone(),
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    )
    .with_extensions(vec![Arc::new(extension)]);
    Server {
        store,
        state,
        _dir: dir,
    }
}

impl Server {
    /// Legt einen aktiven Link an; `beforeCreate:` ist der Einstieg der Testskripte.
    async fn link(&self, data: Value) -> Result<Value, String> {
        let mut data = data;
        data["IsActiveEntity"] = json!(true);
        self.store
            .create_entity("LinkSet", &data)
            .await
            .map(|record| serde_json::to_value(record).unwrap())
            .map_err(|error| error.to_string())
    }

    async fn all(&self, set: &str) -> Vec<Value> {
        self.store
            .get_collection(set, &ODataQuery::new())
            .await
            .unwrap()
            .iter()
            .map(|record| serde_json::to_value(record).unwrap())
            .collect()
    }

    /// Aenderung von aussen, wie durch die Oberflaeche.
    async fn patch(&self, id: &str, data: Value) -> (u16, String) {
        let response = srv::router()
            .with_state(self.state.clone())
            .oneshot(
                axum::http::Request::patch(format!("/LinkSet(ID={id},IsActiveEntity=true)"))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(data.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn run(&self, id: &str) -> String {
        let response = srv::router()
            .with_state(self.state.clone())
            .oneshot(
                axum::http::Request::post(format!(
                    "/LinkSet(ID={id},IsActiveEntity=true)/Service.run"
                ))
                .header("content-type", "application/json")
                .body(axum::body::Body::from("{}"))
                .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }
}

const IMPORT: &str = r#"
PjlEntity subclass: Link [
    beforeCreate: ctx [
        | url site |
        url := PjlUrl parse: self url.
        site := Site find: 'host' is: url host.
        site isNil ifTrue: [
            site := Site new host: url host; name: 'neu'; hits: 0; save
        ].
        site hits: site hits + 1; save.
        self result: site ID, '/', site hits printString
    ]
    afterCreate: ctx [
        (PjlUrl parse: self url) parametersDo: [:name :value |
            LinkParameter new link_ID: self ID; name: name; value: value; save
        ]
    ]
    action_run: ctx [
        | parameters |
        parameters := LinkParameter select: 'link_ID' is: self ID.
        parameters do: [:each |
            each name = 'v' ifTrue: [each value: 'neu'; save] ifFalse: [each delete]
        ].
        self result: parameters size printString
    ]
]
"#;

async fn import_works() {
    let server = server(&[("Link", IMPORT)]).await;
    let first = server
        .link(json!({"url": "https://example.org/watch?v=abc&t=5"}))
        .await
        .unwrap();
    let second = server
        .link(json!({"url": "https://example.org/watch?v=def"}))
        .await
        .unwrap();
    let sites = server.all("SiteSet").await;
    assert_eq!(sites.len(), 1, "{sites:?}");
    assert_eq!(sites[0]["host"], "example.org");
    assert_eq!(sites[0]["hits"], 2);
    assert_eq!(sites[0]["IsActiveEntity"], true);
    let site = sites[0]["ID"].as_str().unwrap();
    assert_eq!(first["result"], format!("{site}/1"));
    assert_eq!(second["result"], format!("{site}/2"));
    assert_eq!(server.all("LinkParameterSet").await.len(), 3);

    // Dieselben Zugriffe aus einer Aktion.
    let id = first["ID"].as_str().unwrap();
    let body = server.run(id).await;
    assert!(body.contains(r#""result":"2""#), "{body}");
    let parameters = server.all("LinkParameterSet").await;
    assert_eq!(parameters.len(), 2, "{parameters:?}");
    let own = parameters.iter().find(|p| p["link_ID"] == id).unwrap();
    assert_eq!((&own["name"], &own["value"]), (&json!("v"), &json!("neu")));
}

#[tokio::test]
async fn scripts_find_create_change_and_delete_records() {
    import_works().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn store_access_works_on_the_server_runtime() {
    import_works().await;
}

#[tokio::test]
async fn scripts_see_only_active_records() {
    let server = server(&[(
        "Link",
        r#"
PjlEntity subclass: Link [
    beforeCreate: ctx [
        | site |
        site := Site find: 'host' is: 'a'.
        self result: (Site all size printString, ' ', (site isNil ifTrue: ['-'] ifFalse: [site name])).
        site isNil ifFalse: [site name: 'Skript'; save]
    ]
    beforeDelete: ctx [ (Site find: 'host' is: 'a') delete ]
]
"#,
    )])
    .await;
    let draft = server
        .store
        .create_entity("SiteSet", &json!({"host": "a", "name": "Entwurf"}))
        .await
        .unwrap()
        .key();
    assert_eq!(server.link(json!({})).await.unwrap()["result"], "0 -");

    server
        .store
        .draft_activate("SiteSet", &draft)
        .await
        .unwrap();
    let active = draft.sibling();
    server.store.draft_edit("SiteSet", &active).await.unwrap();
    server
        .store
        .patch_entity("SiteSet", &draft, &json!({"name": "In Arbeit"}))
        .await
        .unwrap();
    let link = server.link(json!({})).await.unwrap();
    assert_eq!(link["result"], "1 Entwurf");
    let read = async |key: &EntityKey| {
        let query = ODataQuery::new();
        server.store.read_entity("SiteSet", key, &query).await
    };
    assert_eq!(read(&active).await.unwrap()["name"], "Skript");
    assert_eq!(read(&draft).await.unwrap()["name"], "In Arbeit");

    // Wie beim Loeschen ueber die Oberflaeche verschwindet auch der Entwurf.
    let key = EntityKey::new_active(link["ID"].as_str().unwrap());
    server.store.delete_entity("LinkSet", &key).await.unwrap();
    assert!(read(&active).await.is_err());
    assert!(read(&draft).await.is_err());
}

#[tokio::test]
async fn rules_of_the_target_entity_apply_and_their_message_arrives() {
    let server = server(&[
        (
            "Link",
            r#"
PjlEntity subclass: Link [
    beforeCreate: ctx [ self result: (Site new name: self url; save) host ]
]
"#,
        ),
        (
            "Site",
            r#"
PjlEntity subclass: Site [
    initialize [ self host: 'Vorgabe' ]
    beforeCreate: ctx [
        self name = 'x' ifTrue: [self error: 'Name ist gesperrt'].
        self host: self host, '!'
    ]
]
"#,
        ),
    ])
    .await;
    let link = server.link(json!({"url": "y"})).await.unwrap();
    assert_eq!(link["result"], "Vorgabe!");
    let error = server.link(json!({"url": "x"})).await.unwrap_err();
    assert_eq!(error, "Conflict: Name ist gesperrt");
    assert_eq!(server.all("SiteSet").await.len(), 1);
}

#[tokio::test]
async fn records_belong_to_the_user_of_the_request() {
    let server = server(&[(
        "Link",
        "PjlEntity subclass: Link [ beforeCreate: ctx [ Site new host: 'a'; save ] ]",
    )])
    .await;
    CURRENT_USER
        .scope(Some("alice".into()), server.link(json!({})))
        .await
        .unwrap();
    let users = server.all("SystemUserSet").await;
    let alice = users
        .iter()
        .find(|user| user.to_string().contains("alice"))
        .unwrap();
    let sites = server.all("SiteSet").await;
    let creator = spec::system_user::fk_column(spec::system_user::CREATED_BY);
    assert_eq!(sites[0][creator.as_str()], alice["ID"]);
}

#[tokio::test]
async fn scripts_that_trigger_each_other_are_stopped() {
    let server = server(&[(
        "Link",
        "PjlEntity subclass: Link [ beforeCreate: ctx [ Link new url: 'x'; save ] ]",
    )])
    .await;
    let error = server.link(json!({})).await.unwrap_err();
    assert!(error.contains("mehr als 10 Ebenen"), "{error}");
    assert!(server.all("LinkSet").await.is_empty());
}

#[tokio::test]
async fn records_without_drafts_and_different_search_values() {
    let server = server(&[(
        "Link",
        r#"
PjlEntity subclass: Link [
    beforeCreate: ctx [
        | tag site checks |
        tag := Tag new name: 'a'; save.
        tag name: 'b'; save.
        site := Site new host: 'h'; hits: 7; save.
        checks := {
            (Tag find: 'name' is: 'a') isNil.
            (Tag find: 'name' is: 'b') ID = tag ID.
            (Tag id: tag ID) name = 'b'.
            (Site find: 'hits' is: 7) host = 'h'.
            (Site find: 'name' is: nil) host = 'h'.
            (Site select: 'host' is: 'h' and: 'hits' is: 8) size = 0.
            (Site find: 'host' is: 'h' and: 'hits' is: 7) ID = site ID.
            site == (site save)
        }.
        1 to: checks size do: [:i |
            (checks at: i) ifFalse: [self error: 'Pruefung ', i printString]
        ].
        tag delete.
        self result: checks size printString
    ]
]
"#,
    )])
    .await;
    assert_eq!(server.link(json!({})).await.unwrap()["result"], "8");
    assert!(server.all("TagSet").await.is_empty());
}

#[tokio::test]
async fn mistakes_are_explained() {
    for (script, expected) in [
        (
            "self save",
            "save ist beim Datensatz des Ereignisses nicht moeglich",
        ),
        (
            "self delete",
            "delete ist beim Datensatz des Ereignisses nicht moeglich",
        ),
        (
            "Site new delete",
            "Der Datensatz ist noch nicht gespeichert",
        ),
        (
            "Site new save; delete; save",
            "Der Datensatz ist bereits geloescht",
        ),
        (
            "Site new save; delete; host: 'a'",
            "Der Datensatz ist bereits geloescht",
        ),
        ("Site new at: 'falsch' put: 1; save", "SiteSet.falsch"),
        ("Site find: 'falsch' is: 1", "falsch"),
        (
            "Site find: 'host' is: {1}",
            "Suchwert muss Text, Zahl, Boolean oder nil sein",
        ),
        (
            "LinkParameter new name: 'a'; save",
            "LinkParameterSet.link_ID",
        ),
        ("PjlEntity all", "Unbekannte Entitaet 'PjlEntity'"),
    ] {
        let source = format!("PjlEntity subclass: Link [ beforeCreate: ctx [ {script} ] ]");
        let server = server(&[("Link", &source)]).await;
        let error = server.link(json!({})).await.unwrap_err();
        assert!(error.contains(expected), "{script}: {error}");
    }
}

#[tokio::test]
async fn too_many_records_are_an_error() {
    let server = server(&[(
        "Link",
        "PjlEntity subclass: Link [ beforeCreate: ctx [ self result: Tag all size printString ] ]",
    )])
    .await;
    for index in 0..smalltalk_hooks::MAX_RECORDS {
        let tag = json!({"name": index.to_string()});
        server.store.create_entity("TagSet", &tag).await.unwrap();
    }
    assert_eq!(server.link(json!({})).await.unwrap()["result"], "1000");
    let tag = json!({"name": "zu viel"});
    server.store.create_entity("TagSet", &tag).await.unwrap();
    let error = server.link(json!({})).await.unwrap_err();
    assert!(error.contains("mehr als 1000 Treffer"), "{error}");
}

#[tokio::test]
async fn emojis_pass_through_scripts() {
    let server = server(&[(
        "Link",
        "PjlEntity subclass: Link [
            beforeCreate: mode [
                | url site |
                url := PjlUrl parse: self url.
                site := Site new name: self result; host: (url parameter: 'q'); save; yourself.
                self result: (Site find: 'name' is: self result) name , ' ' , site host , ' ' , self result size printString
            ]
        ]",
    )])
    .await;
    let link = server
        .link(json!({"url": "https://example.com/?q=%F0%9F%98%80", "result": "Musik 🎵"}))
        .await
        .unwrap();
    assert_eq!(link["result"], "Musik 🎵 😀 7");
    let sites = server.all("SiteSet").await;
    assert_eq!(sites[0]["name"], "Musik 🎵");
    assert_eq!(sites[0]["host"], "😀");
}

/// Die Beispiele aus den Abschnitten 7 und 9 der Anleitung.
#[tokio::test]
async fn documented_blocks_loops_and_replacements_work() {
    let server = server(&[(
        "Link",
        "PjlEntity subclass: Link [
            beforeCreate: ctx [
                | a b text |
                self url = 'endlos' ifTrue: [[a := 1] repeat].
                a := b := 'x'.
                text := '{a}-{a}'.
                self result: (text copyReplaceAll: '{a}' with: a) , ' ' , text , ' '
                    , (self freeName: 'Angebot' in: #('Angebot' 'Angebot 2')) , ' '
                    , (self freeName: 'Neu' in: #()) , ' '
                    , (self teile: [:p :q :r | p , q , r]) , ' '
                    , ([:p :q :r :s | p , q , r , s] value: a value: b value: 'y' value: 'z')
            ]
            teile: block [ ^block value: '1' value: '2' value: '3' ]
            freeName: wunsch in: vergeben [
                | name nummer |
                name := wunsch.
                nummer := 1.
                [(vergeben includes: name) ifFalse: [^name].
                 nummer := nummer + 1.
                 name := wunsch , ' ' , nummer printString] repeat
            ]
        ]",
    )])
    .await;
    let link = server.link(json!({})).await.unwrap();
    assert_eq!(link["result"], "x-x {a}-{a} Angebot 3 Neu 123 xxyz");
    let error = server.link(json!({"url": "endlos"})).await.unwrap_err();
    assert!(error.contains("Skript abgebrochen, zu viele"), "{error}");
}

/// Schreibgeschuetzte Felder: gesperrt fuer Eingaben von aussen, offen fuer Skripte.
#[tokio::test]
async fn scripts_may_change_read_only_fields() {
    let script = r#"
PjlEntity subclass: Link [
    beforePatch: ctx [ self state: 'patch'; origin: 'patch' ]
    action_run: ctx [
        (Site find: 'host' is: 'a.example') seen: 'ja'; save.
        self state: 'aktion'; origin: 'aktion'
    ]
]
"#;
    // Ohne beforePatch: bleibt der Wert der Aktion stehen.
    let action_only = script.replace(
        "beforePatch: ctx [ self state: 'patch'; origin: 'patch' ]",
        "",
    );
    for (script, after_action) in [(script, "patch"), (action_only.as_str(), "aktion")] {
        let server = server(&[("Link", script)]).await;
        let site = json!({"host": "a.example", "IsActiveEntity": true});
        server.store.create_entity("SiteSet", &site).await.unwrap();
        let link = server.link(json!({"origin": "neu"})).await.unwrap();
        let id = link["ID"].as_str().unwrap();

        for field in ["state", "origin"] {
            let (status, body) = server
                .patch(id, json!({"url": "x", field: "von aussen"}))
                .await;
            assert_eq!(status, 409, "{body}");
            assert!(body.contains("ist schreibgeschützt"), "{body}");
        }
        let link = &server.all("LinkSet").await[0];
        assert_eq!(
            (&link["url"], &link["origin"]),
            (&Value::Null, &json!("neu"))
        );

        let (status, body) = server.patch(id, json!({"url": "x"})).await;
        assert_eq!(status, 204, "{body}");
        let link = &server.all("LinkSet").await[0];
        let expected = if after_action == "patch" {
            "patch"
        } else {
            "neu"
        };
        assert_eq!(link["origin"], expected);

        server.run(id).await;
        let link = &server.all("LinkSet").await[0];
        assert_eq!(link["state"], after_action);
        assert_eq!(link["origin"], after_action);
        assert_eq!(server.all("SiteSet").await[0]["seen"], "ja");
    }
}

/// Programmierfehler nennen Methode und Selektor, in Ereignissen wie in Aktionen.
#[tokio::test]
async fn script_bugs_are_reported_readably() {
    let script = r#"
PjlEntity subclass: Link [
    beforePatch: ctx [ self gibt: 1 esNicht: 2 ]
    action_run: ctx [ self gibt: 1 esNicht: 2 ]
]
"#;
    let server = server(&[("Link", script)]).await;
    let link = server.link(json!({})).await.unwrap();
    let id = link["ID"].as_str().unwrap();
    let (_, patch) = server.patch(id, json!({"url": "x"})).await;
    for (body, method) in [(patch, "beforePatch"), (server.run(id).await, "action_run")] {
        let expected =
            format!("Skriptfehler in Link.{method}: Link does not understand #gibt:esNicht:");
        assert!(body.contains(&expected), "{body}");
        assert!(!body.contains("stack"), "{body}");
    }
}

/// Das Skript schreibt aus einem eigenen Thread. Es muss an der Transaktion des Changesets
/// teilnehmen, sonst wartet es ewig auf sie oder seine Aenderungen bleiben stehen.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn scripts_take_part_in_a_changeset() {
    let server = server(&[("Link", IMPORT)]).await;
    let send = |last: &'static str| {
        let create = r#"{"IsActiveEntity":true,"url":"https://example.org/?v=1"}"#;
        let part = |target: &str, body: &str| {
            format!(
                "--c\r\nContent-Type: application/http\r\n\r\nPOST {target} HTTP/1.1\r\n\
                 Content-Type: application/json\r\n\r\n{body}\r\n"
            )
        };
        let body = format!(
            "--b\r\nContent-Type: multipart/mixed; boundary=c\r\n\r\n{}{}--c--\r\n--b--\r\n",
            part("LinkSet", create),
            part(last, create),
        );
        let router = fiori_server::batch::router(srv::router(), server.state.clone())
            .with_state(server.state.clone());
        async move {
            let request = axum::http::Request::post("/$batch")
                .header("content-type", "multipart/mixed; boundary=b")
                .body(axum::body::Body::from(body))
                .unwrap();
            let work = router.oneshot(request);
            let response = tokio::time::timeout(std::time::Duration::from_secs(20), work)
                .await
                .expect("Skript wartet auf die Transaktion")
                .unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            String::from_utf8(bytes.to_vec()).unwrap()
        }
    };

    let text = send("UnknownSet").await;
    assert!(text.contains("404 Not Found"), "{text}");
    for set in ["LinkSet", "SiteSet", "LinkParameterSet"] {
        assert!(server.all(set).await.is_empty(), "{set}");
    }

    let text = send("LinkSet").await;
    assert_eq!(text.matches("201 Created").count(), 2, "{text}");
    assert_eq!(server.all("SiteSet").await[0]["hits"], 2);
    assert_eq!(server.all("LinkParameterSet").await.len(), 2);
}
