//! Rollen ausserhalb von OData: JSON-Import und Weiterleitungen.

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, Uri, header},
};
use data_store::StaticSchema;
use fiori_server::{
    AppState,
    access::RolesExtension,
    auth,
    config::{ServerConfig, ServerMode},
    extension::Extension,
    hook::Extender,
    json_import::service::JsonImportExtension,
    proxy::{Upstreams, parse_upstream},
    smalltalk::SmalltalkExtension,
    srv,
    system_user::{SystemUserHook, ensure_default_user},
};
use jq_sandbox::{Limits, Sandbox};
use serde_json::{Value, json};
use smalltalk_hooks::SmalltalkHooks;
use spec::data_dictionary::DataDictionary;
use sqlite_relational_store::RelationalStore;
use tower::ServiceExt;

const SCRIPT: &str = "PjlEntity subclass: Account [ proxy_logo: ctx [ ^self name ] ]";

fn dictionary() -> DataDictionary {
    let entity = |name: &str, more: Value| {
        let mut entity = json!({"name": name, "package": "crm", "type_name_plural": name,
            "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}},
                       {"Atom": {"name": "city", "label": "City", "edm_type": "Edm.String"}}]});
        for (key, value) in more.as_object().unwrap() {
            entity[key] = value.clone();
        }
        entity
    };
    let relation = |name: &str, one: &str, many: &str, property: &str, owned: bool| {
        json!({"name": name, "package": "crm", "one": one, "one_field": format!("_{many}"),
            "many": many, "many_property": property, "owned": owned})
    };
    let import = json!({"entity": "JsonImport", "read": "all", "actions": {"import": "all"}});
    let role = |name: &str, grants: Value| json!({"name": name, "label": name, "grants": grants});
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "crm"}],
        "entities": [
            entity("Account", json!({"proxies": [{"name": "logo", "upstream": "media"}]})),
            entity("Contact", json!({})),
            entity("Phone", json!({})),
        ],
        "relationships": [
            relation("contacts", "Account", "Contact", "account", false),
            relation("phones", "Contact", "Phone", "contact", true),
        ],
        "apps": [],
        "roles": [
            role("viewer", json!([{"entity": "JsonImport", "read": "all"},
                {"entity": "Account", "read": "all", "create": "all", "update": "all"}])),
            role("starter", json!([import])),
            role("own", json!([import, {"entity": "Account", "read": "own", "create": "own"}])),
            role("editor", json!([import,
                {"entity": "Account", "read": "all", "create": "own", "update": "own"},
                {"entity": "SystemUser", "read": "all"},
                {"entity": "Contact", "read": "all", "create": "own", "update": "own"}])),
            role("contacts", json!([import,
                {"entity": "Contact", "read": "all", "create": "all", "update": "all"}])),
        ],
    }))
    .unwrap();
    ddic.inject_json_import().unwrap();
    ddic.inject_organization().unwrap();
    ddic.inject_system_user();
    ddic.apply_value_list_lookups().unwrap();
    ddic.validate_roles(|_, _| false).unwrap();
    ddic
}

struct App {
    router: Router,
    users: HashMap<&'static str, String>,
    _dir: tempfile::TempDir,
}

impl App {
    /// Je Rolle ein gleichnamiger Benutzer.
    async fn new() -> Self {
        let upstream = Router::new().fallback(|uri: Uri| async move { uri.to_string() });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let upstreams: Upstreams =
            [parse_upstream(&format!("media=http://{address}")).unwrap()].into();

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Account.st"), SCRIPT).unwrap();
        let ddic = dictionary();
        let proxies = SmalltalkExtension::new(SmalltalkHooks::load(dir.path()).unwrap())
            .with_actions(&ddic)
            .unwrap()
            .proxies(&upstreams)
            .unwrap()
            .unwrap();
        let mut active = ddic.clone();
        active.activate();
        let schema = spec_schema::schema_from_ddic(&active).unwrap();
        let store = RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap();
        ensure_default_user(&store).await.unwrap();
        let entities = ddic.entities();
        let audited = entities.iter().filter(|e| e.is_audited());
        let users = SystemUserHook::new(audited.map(|e| e.setname()).collect());
        let sandbox = Sandbox::new(env!("CARGO_BIN_EXE_pjl-runtime"), Limits::default());
        let import = JsonImportExtension::new(&ddic, sandbox);
        let mut hooks: Vec<Arc<dyn fiori_server::hook::Hook>> = vec![Arc::new(users)];
        hooks.extend(RolesExtension::new(&ddic).hooks());
        hooks.extend(import.hooks());
        let mut config = ServerConfig::defaults(ServerMode::Runtime);
        config.roles = true;
        config.admin_users = vec!["boss".into()];
        let config = Arc::new(config);
        let state = AppState::new(
            Extender::chain(Arc::new(store), hooks),
            config.clone(),
            ddic,
        );
        let router = Router::new()
            .nest("/Service", srv::router().with_state(state.clone()))
            .merge(import.routes(state.clone()))
            .merge(proxies.routes(state))
            .layer(axum::middleware::from_fn_with_state(config, auth::identity));
        let mut app = Self {
            router,
            users: HashMap::new(),
            _dir: dir,
        };
        for role in ["viewer", "starter", "own", "editor", "contacts"] {
            let id = app
                .create("SystemUser", json!({"name": role, "active": true}))
                .await;
            app.create("SystemUserRole", json!({"user_ID": id, "role": role}))
                .await;
            app.users.insert(role, id);
        }
        app
    }

    async fn send(
        &self,
        user: &str,
        method: Method,
        uri: &str,
        body: Value,
    ) -> (u16, header::HeaderMap, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("X-Forwarded-User", user)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let (parts, body) = self
            .router
            .clone()
            .oneshot(request)
            .await
            .unwrap()
            .into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes).into_owned()));
        (parts.status.as_u16(), parts.headers, body)
    }

    async fn create(&self, entity: &str, mut body: Value) -> String {
        body["IsActiveEntity"] = json!(true);
        let uri = format!("/Service/{entity}Set");
        let (status, _, created) = self.send("boss", Method::POST, &uri, body).await;
        assert_eq!(status, 201, "{created}");
        created["ID"].as_str().unwrap().to_string()
    }

    async fn definition(&self, target: &str, match_fields: &str) -> String {
        let body = json!({"name": format!("{target} {match_fields}"), "target_entity": target,
            "match_fields": match_fields, "script": "."});
        self.create("JsonImport", body).await
    }

    async fn import(&self, user: &str, id: &str, mode: &str, rows: &Value) -> (u16, Value) {
        let uri = format!("/import/{id}?mode={mode}");
        let (status, _, report) = self.send(user, Method::POST, &uri, rows.clone()).await;
        (status, report)
    }
}

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap()
}

#[tokio::test]
async fn starting_an_import_needs_the_action_and_the_whole_target() {
    let app = App::new().await;
    let id = app.definition("Account", "name").await;
    let rows = json!([{"name": "Neu"}]);
    for (user, expected, text) in [
        ("nobody", 403, "Keine Berechtigung für 'JsonImport': lesen"),
        (
            "viewer",
            403,
            "Keine Berechtigung für 'JsonImport': Aktion 'import' ausführen",
        ),
        (
            "starter",
            403,
            "Der Import braucht das Leserecht für alle Sätze von 'Account'",
        ),
        (
            "own",
            403,
            "Der Import braucht das Leserecht für alle Sätze von 'Account'",
        ),
    ] {
        for mode in ["check", "run"] {
            let (status, answer) = app.import(user, &id, mode, &rows).await;
            assert_eq!((status, message(&answer)), (expected, text), "{user}");
        }
    }
    let (_, _, stored) = app
        .send("boss", Method::GET, "/Service/AccountSet", json!({}))
        .await;
    assert_eq!(stored["value"], json!([]));
    let (status, report) = app.import("editor", &id, "run", &rows).await;
    assert_eq!((status, &report["created"]), (200, &json!(1)), "{report}");
}

#[tokio::test]
async fn each_row_follows_the_level_already_in_the_check() {
    let app = App::new().await;
    let id = app.definition("Account", "name").await;
    let (editor, viewer) = (&app.users["editor"], &app.users["viewer"]);
    app.create("Account", json!({"name": "eigen", "Owner_ID": editor}))
        .await;
    app.create("Account", json!({"name": "fremd", "Owner_ID": viewer}))
        .await;
    let rows = json!([
        {"name": "eigen", "city": "neu"},
        {"name": "fremd", "city": "neu"},
        {"name": "fremd2", "Owner_ID": "viewer"},
        {"name": "neu", "Owner_ID": "editor"},
        {"name": "neu2"},
    ]);
    for mode in ["check", "run"] {
        let (status, report) = app.import("editor", &id, mode, &rows).await;
        assert_eq!(status, 200, "{report}");
        let expected = json!({"mode": mode, "created": 2, "updated": 1, "unchanged": 0,
            "duplicates": 0, "failed": 2, "errors": [
                {"row": 2, "message": "Keine Berechtigung für 'Account': ändern"},
                {"row": 3, "message": "Keine Berechtigung für 'Account': anlegen"}]});
        assert_eq!(report, expected);
    }
    // Unveraenderte Saetze brauchen kein Recht zum Aendern.
    let (_, report) = app
        .import("editor", &id, "run", &json!([{"name": "fremd"}]))
        .await;
    assert_eq!(
        (&report["unchanged"], &report["failed"]),
        (&json!(1), &json!(0))
    );
    // Den Bestand abzugeben ist ebenso wenig erlaubt.
    let rows = json!([{"name": "eigen", "Owner_ID": "viewer"}]);
    let (_, report) = app.import("editor", &id, "run", &rows).await;
    assert_eq!(report["failed"], 1);
}

#[tokio::test]
async fn names_of_unreadable_records_are_not_resolved() {
    let app = App::new().await;
    let id = app.definition("Contact", "name").await;
    let account = app.create("Account", json!({"name": "Geheim"})).await;
    let rows = json!([{"name": "a", "account_ID": "Geheim"}, {"name": "b", "account_ID": account},
        {"name": "c", "account_ID": "Gibtsnicht"}, {"name": "d"}]);
    let (_, report) = app.import("contacts", &id, "check", &rows).await;
    assert_eq!(
        (&report["created"], &report["failed"]),
        (&json!(1), &json!(3)),
        "{report}"
    );
    let messages: Vec<_> = report["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["message"])
        .collect();
    let expected = "Der Import braucht das Leserecht für alle Sätze von 'Account'";
    assert_eq!(messages, [expected; 3]);
    let (_, report) = app.import("editor", &id, "check", &rows).await;
    assert_eq!(
        (&report["created"], &report["failed"]),
        (&json!(3), &json!(1)),
        "{report}"
    );
}

#[tokio::test]
async fn imported_children_follow_their_parent() {
    let app = App::new().await;
    let id = app.definition("Phone", "name").await;
    for user in ["editor", "viewer"] {
        app.create(
            "Contact",
            json!({"name": user, "Owner_ID": app.users[user]}),
        )
        .await;
    }
    let rows =
        json!([{"name": "1", "contact_ID": "editor"}, {"name": "2", "contact_ID": "viewer"}]);
    let (status, report) = app.import("editor", &id, "run", &rows).await;
    assert_eq!((status, &report["created"]), (200, &json!(1)), "{report}");
    let expected = json!([{"row": 2, "message": "Keine Berechtigung für 'Contact': ändern"}]);
    assert_eq!(report["errors"], expected);
    let rows = json!([{"name": "1", "contact_ID": "viewer"}]);
    let (_, report) = app.import("editor", &id, "run", &rows).await;
    assert_eq!(report["errors"][0]["message"], expected[0]["message"]);
}

#[tokio::test]
async fn proxies_need_the_right_to_read_the_record() {
    let app = App::new().await;
    let owned = app
        .create(
            "Account",
            json!({"name": "eigen", "Owner_ID": app.users["own"]}),
        )
        .await;
    let other = app.create("Account", json!({"name": "fremd"})).await;
    let missing = "11111111-1111-4111-8111-111111111111".to_string();
    for (user, id, expected) in [
        ("own", &owned, 200),
        ("own", &other, 404),
        ("viewer", &other, 200),
        ("nobody", &owned, 403),
        ("contacts", &owned, 403),
        ("nobody", &missing, 403),
        ("own", &missing, 404),
    ] {
        let uri = format!("/proxy/Account/logo/{id}");
        let (status, headers, body) = app.send(user, Method::GET, &uri, json!({})).await;
        assert_eq!(status, expected, "{user}: {body}");
        if status == 200 {
            assert_eq!(headers[header::CACHE_CONTROL], "private");
        }
    }
    // Ein Entwurf umgeht die Pruefung des aktiven Satzes nicht.
    let edit = format!("/Service/AccountSet(ID={other},IsActiveEntity=true)/Service.draftEdit");
    assert_eq!(
        app.send("boss", Method::POST, &edit, json!({})).await.0,
        200
    );
    let draft = format!("/Service/AccountSet(ID={other},IsActiveEntity=false)");
    let owner = json!({"Owner_ID": app.users["own"]});
    assert_eq!(app.send("boss", Method::PATCH, &draft, owner).await.0, 204);
    let uri = format!("/proxy/Account/logo/{other}");
    assert_eq!(app.send("own", Method::GET, &uri, json!({})).await.0, 404);
}

/// Die mitgelieferten Rollen des CRM passen zu seinem Modell.
#[test]
fn roles_of_the_crm_are_valid() {
    let model = include_str!("../../poc-crm/ddic.json");
    let mut ddic: DataDictionary = serde_json::from_str(model).unwrap();
    ddic.inject_json_import().unwrap();
    ddic.inject_organization().unwrap();
    ddic.inject_system_user();
    ddic.apply_value_list_lookups().unwrap();
    ddic.validate_roles(|_, _| false).unwrap();
    let names: Vec<_> = ddic.roles().iter().map(|role| role.name.as_str()).collect();
    assert_eq!(names, ["reader", "sales", "sales_manager", "importer"]);
    // Neue Benutzer legt der Server selbst an, sie sollen nichts sehen.
    assert!(ddic.roles().iter().all(|role| !role.default));
}
