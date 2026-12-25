//! Das Beispielprojekt `link-import`: Modell, Startdaten und Skripte im Zusammenspiel.

use std::{path::Path, sync::Arc};

use axum::{Router, body::Body, http::Request};
use data_store::StaticSchema;
use fiori_server::{
    AppState,
    config::{ServerConfig, ServerMode},
    extension::Extension,
    hook::Extender,
    smalltalk::SmalltalkExtension,
    srv,
    system_user::ensure_default_user,
};
use serde_json::{Value, json};
use smalltalk_hooks::SmalltalkHooks;
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tower::ServiceExt;

const BLOG: &str = "https://community.sap.com/t5/abap-blog-posts/my-abap-escaped-the-server-or-everything-gets-better-with-go/ba-p/14507670";

struct App(Router);

async fn app() -> App {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../link-import");
    let mut ddic: DataDictionary =
        serde_json::from_str(&std::fs::read_to_string(root.join("ddic.json")).unwrap()).unwrap();
    ddic.inject_system_user();
    let hooks = SmalltalkHooks::load(root.join("scripts")).unwrap();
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
    let store = Extender::chain(inner, extension.hooks());
    for entity in ["Site", "SitePattern"] {
        let entity = ddic
            .entities()
            .into_iter()
            .find(|e| e.name() == entity)
            .unwrap();
        for row in entity.seed() {
            let mut data = serde_json::to_value(row).unwrap();
            data["IsActiveEntity"] = json!(true);
            store.create_entity(&entity.setname(), &data).await.unwrap();
        }
    }
    let state = AppState::new(
        store,
        Arc::new(ServerConfig::defaults(ServerMode::Runtime)),
        ddic,
    )
    .with_extensions(vec![Arc::new(extension)]);
    App(srv::router().with_state(state))
}

impl App {
    async fn send(&self, method: &str, path: &str, body: Value) -> Result<Value, String> {
        let response = self
            .0
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/{path}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let ok = response.status().is_success();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if ok {
            Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
        } else {
            Err(text)
        }
    }

    async fn activate(&self, id: &str) -> Result<Value, String> {
        let path = format!("LinkSet(ID={id},IsActiveEntity=false)/Service.draftActivate");
        self.send("POST", &path, json!({})).await
    }

    /// Legt wie die Oberflaeche einen Entwurf an und aktiviert ihn.
    async fn import(&self, data: Value) -> Result<Value, String> {
        let draft = self.send("POST", "LinkSet", data).await?;
        self.activate(draft["ID"].as_str().unwrap()).await
    }

    async fn change(&self, link: &Value, data: Value) -> Value {
        let id = link["ID"].as_str().unwrap();
        let edit = format!("LinkSet(ID={id},IsActiveEntity=true)/Service.draftEdit");
        self.send("POST", &edit, json!({"PreserveChanges": true}))
            .await
            .unwrap();
        let draft = format!("LinkSet(ID={id},IsActiveEntity=false)");
        self.send("PATCH", &draft, data).await.unwrap();
        self.activate(id).await.unwrap()
    }

    async fn rows(&self, set: &str) -> Vec<Value> {
        let result = self.send("GET", set, json!({})).await.unwrap();
        result["value"].as_array().unwrap().clone()
    }

    async fn site(&self, link: &Value) -> String {
        let sites = self.rows("SiteSet").await;
        let site = sites.iter().find(|s| s["ID"] == link["site_ID"]).unwrap();
        site["host"].as_str().unwrap().to_owned()
    }

    /// `name=wert (Herkunft)` je Parameter, sortiert.
    async fn parameters(&self, link: &Value) -> Vec<String> {
        let mut result: Vec<_> = self
            .rows("LinkParameterSet")
            .await
            .iter()
            .filter(|p| p["link_ID"] == link["ID"])
            .map(|p| {
                let text = |field: &str| p[field].as_str().unwrap().to_owned();
                format!("{}={} ({})", text("name"), text("value"), text("source"))
            })
            .collect();
        result.sort();
        result
    }
}

#[tokio::test]
async fn known_sites_are_split_by_their_patterns() {
    let app = app().await;
    for (url, host, kind, name, parameters) in [
        (
            "https://ticket.example.com/issues/42609?tab=properties",
            "ticket.example.com",
            "Ticket",
            "Ticket 42609",
            vec!["tab=properties (Abfrage)", "ticket=42609 (Pfad)"],
        ),
        (
            "https://userapps.support.sap.com/sap/support/notes/2854969",
            "userapps.support.sap.com",
            "SAP-Hinweis",
            "SAP-Hinweis 2854969",
            vec!["note=2854969 (Pfad)"],
        ),
        (
            BLOG,
            "community.sap.com",
            "Blogbeitrag",
            "my-abap-escaped-the-server-or-everything-gets-better-with-go",
            vec![
                "board=abap-blog-posts (Pfad)",
                "message=14507670 (Pfad)",
                "slug=my-abap-escaped-the-server-or-everything-gets-better-with-go (Pfad)",
            ],
        ),
    ] {
        let link = app.import(json!({"url": url})).await.unwrap();
        assert_eq!(app.site(&link).await, host);
        assert_eq!(link["kind"], kind);
        assert_eq!(link["name"], name);
        assert_eq!(app.parameters(&link).await, parameters);
    }
    assert_eq!(app.rows("SiteSet").await.len(), 3);
}

#[tokio::test]
async fn changing_the_address_updates_everything_but_an_own_title() {
    let app = app().await;
    let ticket =
        |number: u32| json!({"url": format!("https://ticket.example.com/issues/{number}")});
    let link = app.import(ticket(1)).await.unwrap();
    let link = app.change(&link, ticket(2)).await;
    assert_eq!(link["name"], "Ticket 2");
    assert_eq!(app.parameters(&link).await, ["ticket=2 (Pfad)"]);

    let link = app.change(&link, json!({"name": "Wichtig"})).await;
    let link = app.change(&link, ticket(3)).await;
    assert_eq!(link["name"], "Wichtig");
    assert_eq!(app.parameters(&link).await, ["ticket=3 (Pfad)"]);
}

#[tokio::test]
async fn unknown_sites_are_created_and_can_be_analysed_later() {
    let app = app().await;
    let error = app.import(json!({"url": "kein link"})).await.unwrap_err();
    assert!(error.contains("Bitte im Feld Adresse"), "{error}");
    assert_eq!(app.rows("SiteSet").await.len(), 3);

    let url = "https://docs.example.org/book/m%C3%BCller/page/7?lang=de";
    let link = app.import(json!({"url": url})).await.unwrap();
    assert_eq!(app.site(&link).await, "docs.example.org");
    assert_eq!(link["name"], "docs.example.org");
    assert_eq!(link["kind"], Value::Null);
    assert_eq!(app.parameters(&link).await, ["lang=de (Abfrage)"]);

    // Beide Muster passen; das mit mehr festen Teilen gewinnt.
    let site = link["site_ID"].as_str().unwrap();
    for (name, pattern) in [
        ("Allgemein", "/{a}/{b}/{c}/{d}"),
        ("Seite", "/book/{book}/page/{page}"),
    ] {
        let data = json!({"site_ID": site, "name": name, "pattern": pattern,
            "title": "{book}, Seite {page} ({book})", "IsActiveEntity": true});
        app.send("POST", "SitePatternSet", data).await.unwrap();
    }
    let action = format!("SiteSet(ID={site},IsActiveEntity=true)/Service.analyse");
    app.send("POST", &action, json!({})).await.unwrap();
    let links = app.rows("LinkSet").await;
    let link = links.iter().find(|l| l["ID"] == link["ID"]).unwrap();
    assert_eq!(link["name"], "müller, Seite 7 (müller)");
    assert_eq!(link["kind"], "Seite");
    assert_eq!(
        app.parameters(link).await,
        ["book=müller (Pfad)", "lang=de (Abfrage)", "page=7 (Pfad)"]
    );
}

/// Wie die Oberflaeche: leerer Entwurf, dann eine Aenderung je Feld.
#[tokio::test]
async fn the_draft_shows_the_result_while_typing() {
    let app = app().await;
    let draft = app.send("POST", "LinkSet", json!({})).await.unwrap();
    let id = draft["ID"].as_str().unwrap().to_owned();
    let path = format!("LinkSet(ID={id},IsActiveEntity=false)");
    let seen = |link: &Value| {
        ["url", "name", "kind", "preview"].map(|f| link[f].as_str().unwrap_or("-").to_owned())
    };
    let state = async || seen(&app.send("GET", &path, json!({})).await.unwrap());
    let patch = async |data: Value| app.send("PATCH", &path, data).await;

    let error = patch(json!({"url": "kein link"})).await.unwrap_err();
    assert!(error.contains("Bitte im Feld Adresse"), "{error}");
    assert_eq!(state().await, ["-", "-", "-", "-"]);

    // Adresse im Titel
    let note = "https://userapps.support.sap.com/sap/support/notes/2854969";
    patch(json!({"name": note})).await.unwrap();
    let expected = [note, "SAP-Hinweis 2854969", "SAP-Hinweis", "note = 2854969"];
    assert_eq!(state().await, expected);

    let ticket = "https://ticket.example.com/issues/7?tab=x";
    patch(json!({"url": ticket})).await.unwrap();
    let expected = [ticket, "Ticket 7", "Ticket", "ticket = 7, tab = x"];
    assert_eq!(state().await, expected);
    let link = app.send("GET", &path, json!({})).await.unwrap();
    assert_eq!(app.site(&link).await, "ticket.example.com");

    // Art und Vorschau setzt nur das Skript.
    for field in ["kind", "preview"] {
        let error = patch(json!({field: "von Hand"})).await.unwrap_err();
        assert!(error.contains("ist schreibgeschützt"), "{error}");
    }
    assert_eq!(state().await, expected);

    // Eigener Titel bleibt, ein geleerter wird neu ermittelt.
    patch(json!({"name": "Meiner"})).await.unwrap();
    let other = "https://docs.example.org/a?lang=de";
    patch(json!({"url": other})).await.unwrap();
    let expected = [
        other,
        "Meiner",
        "-",
        "neue Site docs.example.org, lang = de",
    ];
    assert_eq!(state().await, expected);
    patch(json!({"name": ""})).await.unwrap();
    assert_eq!(state().await[1], "docs.example.org");
    assert_eq!(app.rows("SiteSet").await.len(), 3);
    assert_eq!(app.parameters(&link).await, Vec::<String>::new());

    patch(json!({"url": ""})).await.unwrap();
    assert_eq!(state().await, ["", "-", "-", "-"]);
    let error = app.activate(&id).await.unwrap_err();
    assert!(error.contains("Bitte im Feld Adresse"), "{error}");

    patch(json!({"url": other})).await.unwrap();
    let link = app.activate(&id).await.unwrap();
    assert_eq!(link["preview"], "lang = de");
    assert_eq!(app.site(&link).await, "docs.example.org");
    assert_eq!(app.parameters(&link).await, ["lang=de (Abfrage)"]);
}

/// Berechnete Felder: im Entwurf gesperrt, beim Import aktiver Saetze erlaubt.
#[tokio::test]
async fn computed_fields_are_rejected_when_creating_a_draft() {
    let app = app().await;
    let error = app
        .send("POST", "LinkSet", json!({"kind": "von Hand"}))
        .await
        .unwrap_err();
    assert!(error.contains("Link.kind ist schreibgeschützt"), "{error}");

    let draft = app.send("POST", "LinkSet", json!({})).await.unwrap();
    let id = draft["ID"].as_str().unwrap();
    let children = format!("LinkSet(ID={id},IsActiveEntity=false)/_Parameters");
    let error = app
        .send("POST", &children, json!({"value": "x"}))
        .await
        .unwrap_err();
    assert!(error.contains("LinkParameter.value"), "{error}");

    let data = json!({"kind": "Ticket", "IsActiveEntity": true});
    let link = app.send("POST", "LinkSet", data).await.unwrap();
    assert_eq!(link["kind"], "Ticket");
}

#[tokio::test]
async fn an_address_entered_as_title_is_accepted() {
    let app = app().await;
    let url = "https://userapps.support.sap.com/sap/support/notes/2854969";
    let link = app
        .import(json!({"name": format!("{url} ")}))
        .await
        .unwrap();
    assert_eq!(link["url"], url);
    assert_eq!(link["name"], "SAP-Hinweis 2854969");
    assert_eq!(app.parameters(&link).await, ["note=2854969 (Pfad)"]);
}
