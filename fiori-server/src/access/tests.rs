use super::*;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use data_store::StaticSchema;
use sqlite_relational_store::RelationalStore;
use tower::ServiceExt;

use crate::config::{ServerConfig, ServerMode};
use crate::system_user::{SystemUserHook, ensure_default_user};

pub(crate) const BOSS: &str = "boss@example.org";

fn dictionary() -> DataDictionary {
    let entity = |name: &str, more: Value| {
        let mut entity = json!({"name": name, "package": "crm", "type_name_plural": name,
            "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}]});
        for (key, value) in more.as_object().unwrap() {
            entity[key] = value.clone();
        }
        entity
    };
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "crm"}],
        "entities": [
            entity("Account", json!({})),
            entity("Order", json!({"actions": [{"name": "close", "label": "Close"}]})),
            entity("Item", json!({})),
            entity("Plain", json!({"audited": false})),
        ],
        "relationships": [{"name": "items", "package": "crm", "one": "Order", "one_field": "_Items",
            "many": "Item", "many_property": "order", "owned": true}],
        "value_lists": [{"id": "79714635-4b3e-51a6-be78-dc009beb5f3c", "name": "Status",
            "values": [{"code": "new", "label": "Neu"}]}],
        "apps": [],
        "roles": [
            {"name": "sales", "label": "Vertrieb", "grants": [
                {"entity": "Order", "read": "all", "create": "own", "update": "org",
                 "actions": {"close": "own"}},
                {"entity": "Account", "read": "own"}]},
            {"name": "clerk", "label": "Innendienst", "grants": [
                {"entity": "Account", "read": "org", "delete": "own", "actions": {"*": "org"}}]},
            {"name": "reader", "label": "Lesen", "grants": [{"entity": "*", "read": "org"}]},
            {"name": "everyone", "label": "Alle", "default": true, "grants": [
                {"entity": "SystemUser", "read": "own"}]},
        ],
    }))
    .unwrap();
    ddic.inject_json_import().unwrap();
    ddic.inject_organization().unwrap();
    ddic.inject_system_user();
    ddic.validate_relationships().unwrap();
    ddic.apply_value_list_lookups().unwrap();
    ddic.validate_roles(|entity, name| entity.actions().iter().any(|a| a.name == name))
        .unwrap();
    ddic
}

pub(crate) struct Server {
    pub(crate) state: AppState,
    router: Router,
}

impl Server {
    async fn new() -> Self {
        Self::with(dictionary(), vec![]).await
    }

    pub(crate) async fn with(
        base: DataDictionary,
        extensions: crate::extension::Extensions,
    ) -> Self {
        let mut active = base.clone();
        active.activate();
        let schema = spec_schema::schema_from_ddic(&active).unwrap();
        let inner = RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
            .await
            .unwrap();
        ensure_default_user(&inner).await.unwrap();
        let entities = base.entities();
        let audited = entities
            .iter()
            .filter(|e| e.is_audited())
            .map(|e| e.setname());
        let users = SystemUserHook::new(audited.collect());
        let store = Extender::new(Arc::new(inner), Arc::new(users)).unwrap();
        let store = Extender::chain(store, RolesExtension::new(&base).hooks());
        crate::server::seed_value_lists(store.as_ref(), &base)
            .await
            .unwrap();
        let mut config = ServerConfig::defaults(ServerMode::Runtime);
        config.roles = true;
        config.admin_users = vec![BOSS.into()];
        let state =
            AppState::new(store, Arc::new(config.clone()), base).with_extensions(extensions);
        let router = Router::new()
            .nest(
                "/Service",
                crate::batch::router(crate::srv::router(), state.clone()),
            )
            .nest("/flp", crate::flp::router())
            .with_state(state.clone())
            .layer(axum::middleware::from_fn_with_state(
                Arc::new(config),
                crate::auth::identity,
            ));
        Self { state, router }
    }

    pub(crate) async fn send(
        &self,
        user: &str,
        method: Method,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("X-Forwarded-User", user)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Antwort auf ein `$batch` mit der Trennzeile `b` als Text.
    pub(crate) async fn batch(&self, user: &str, body: String) -> String {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/Service/$batch")
            .header("X-Forwarded-User", user)
            .header("content-type", "multipart/mixed; boundary=b")
            .body(Body::from(body))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    pub(crate) async fn create(&self, set: &str, mut body: Value) -> String {
        body["IsActiveEntity"] = json!(true);
        let uri = format!("/Service/{set}");
        let (status, created) = self.send(BOSS, Method::POST, &uri, body).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        created["ID"].as_str().unwrap().to_string()
    }

    pub(crate) async fn unit(&self, name: &str, parent: Option<&str>) -> String {
        self.create(ORG_UNIT_SET, json!({"name": name, "parent_ID": parent}))
            .await
    }

    pub(crate) async fn user(&self, name: &str, unit: Option<&str>, roles: &[&str]) -> Uuid {
        let body = json!({"name": name, "active": true, "org_unit_ID": unit});
        let id = self.create(SYSTEM_USER_SET, body).await;
        for role in roles {
            self.create(USER_ROLE_SET, json!({"user_ID": id, "role": role}))
                .await;
        }
        Uuid::parse_str(&id).unwrap()
    }

    async fn access(&self, user: &str) -> Arc<Access> {
        crate::system_user::CURRENT_USER
            .scope(Some(user.into()), current(&self.state))
            .await
            .unwrap()
    }

    async fn scope(&self, user: &str, entity: &str, right: Right<'_>) -> Scope {
        self.access(user)
            .await
            .scope(&self.state.ddic(), entity, right)
    }
}

fn owners<const N: usize>(users: [Uuid; N]) -> Scope {
    Scope::Owners(users.into())
}

#[tokio::test]
async fn levels_of_several_roles_add_up() {
    let server = Server::new().await;
    let north = server.unit("Nord", None).await;
    let anna = server.user("anna", Some(&north), &["sales"]).await;
    let bernd = server
        .user("bernd", Some(&north), &["sales", "clerk"])
        .await;
    server.user("clara", None, &[]).await;

    for (user, entity, right, expected) in [
        ("anna", "Order", Right::Read, Scope::All),
        ("anna", "Order", Right::Create, owners([anna])),
        ("anna", "Order", Right::Update, owners([anna, bernd])),
        ("anna", "Order", Right::Delete, Scope::None),
        ("anna", "Order", Right::Action("close"), owners([anna])),
        ("anna", "Order", Right::Action("open"), Scope::None),
        ("anna", "Account", Right::Read, owners([anna])),
        ("anna", "Account", Right::Update, Scope::None),
        // Je Recht zaehlt die hoechste Stufe.
        ("bernd", "Account", Right::Read, owners([anna, bernd])),
        ("bernd", "Account", Right::Delete, owners([bernd])),
        (
            "bernd",
            "Account",
            Right::Action("merge"),
            owners([anna, bernd]),
        ),
        // Positionen folgen dem Auftrag: Auch Anlegen und Loeschen heisst ihn aendern.
        ("anna", "Item", Right::Read, Scope::All),
        ("anna", "Item", Right::Create, owners([anna, bernd])),
        ("anna", "Item", Right::Delete, owners([anna, bernd])),
        ("anna", "Status", Right::Read, Scope::All),
        ("anna", "Status", Right::Update, Scope::None),
        ("anna", "SystemRole", Right::Update, Scope::None),
        ("anna", "SystemUserRole", Right::Create, Scope::None),
        ("anna", "Gibtsnicht", Right::Read, Scope::None),
        ("clara", "Order", Right::Read, Scope::None),
    ] {
        let scope = server.scope(user, entity, right).await;
        assert_eq!(scope, expected, "{user} {entity} {right:?}");
    }
}

#[tokio::test]
async fn any_covers_the_model_but_not_the_system() {
    let server = Server::new().await;
    let anna = server.user("anna", None, &["reader"]).await;
    for (entity, expected) in [
        ("Account", owners([anna])),
        ("Item", owners([anna])),
        // Ohne Owner gibt es keine eigenen Saetze.
        ("Plain", Scope::None),
        ("SystemOrgUnit", Scope::None),
        ("JsonImport", Scope::None),
        // Aus der Rolle fuer alle.
        ("SystemUser", owners([anna])),
    ] {
        assert_eq!(
            server.scope("anna", entity, Right::Read).await,
            expected,
            "{entity}"
        );
    }
}

#[tokio::test]
async fn organization_includes_units_below_but_not_above_or_beside() {
    let server = Server::new().await;
    let sales = server.unit("Vertrieb", None).await;
    let north = server.unit("Nord", Some(&sales)).await;
    let south = server.unit("Sued", Some(&sales)).await;
    let coast = server.unit("Kueste", Some(&north)).await;
    let head = server.user("head", Some(&sales), &["reader"]).await;
    let n = server.user("n", Some(&north), &["reader"]).await;
    let s = server.user("s", Some(&south), &["reader"]).await;
    let c = server.user("c", Some(&coast), &["reader"]).await;
    let free = server.user("free", None, &["reader"]).await;
    server.user("free2", None, &["reader"]).await;
    for (user, expected) in [
        ("head", owners([head, n, s, c])),
        ("n", owners([n, c])),
        ("s", owners([s])),
        ("c", owners([c])),
        ("free", owners([free])),
    ] {
        assert_eq!(
            server.scope(user, "Account", Right::Read).await,
            expected,
            "{user}"
        );
    }

    // Eine Einheit kann nicht unter sich selbst haengen, auch nicht im Entwurf.
    let active = format!("/Service/{ORG_UNIT_SET}(ID={sales},IsActiveEntity=true)");
    let body = json!({"parent_ID": coast});
    let (status, answer) = server
        .send(BOSS, Method::PATCH, &active, body.clone())
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let edit = format!("{active}/Service.draftEdit");
    let (status, answer) = server.send(BOSS, Method::POST, &edit, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let draft = active.replace("=true", "=false");
    let (status, _) = server.send(BOSS, Method::PATCH, &draft, body).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn administrators_come_from_the_configuration_or_the_role() {
    let server = Server::new().await;
    let anna = server.user("anna", None, &["sales"]).await;
    server.user("chief", None, &["admin"]).await;
    for user in [BOSS, "chief"] {
        for entity in ["Account", "SystemUser", "SystemUserRole", "Status"] {
            assert_eq!(server.scope(user, entity, Right::Delete).await, Scope::All);
        }
    }
    let me = async |user: &str| {
        let (status, me) = server.send(user, Method::GET, "/flp/me", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        me["access"].clone()
    };
    assert_eq!(
        me(BOSS).await,
        json!({"admin": true, "roles": ["admin", "everyone"]})
    );
    assert_eq!(
        me("anna").await,
        json!({"admin": false, "roles": ["sales", "everyone"]})
    );
    // Unbekannte Benutzer werden angelegt und haben nur die Rollen fuer alle.
    assert_eq!(
        me("neu").await,
        json!({"admin": false, "roles": ["everyone"]})
    );

    // Ein Entwurf aendert noch keine Rechte, auch nicht die Sperre eines Benutzers.
    let active = format!("/Service/{SYSTEM_USER_SET}(ID={anna},IsActiveEntity=true)");
    let draft = active.replace("=true", "=false");
    let edit = format!("{active}/Service.draftEdit");
    let (status, answer) = server.send(BOSS, Method::POST, &edit, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let roles = format!("{draft}/_Roles");
    let (status, answer) = server
        .send(BOSS, Method::POST, &roles, json!({"role": "admin"}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let (status, _) = server
        .send(BOSS, Method::PATCH, &draft, json!({"active": false}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        me("anna").await,
        json!({"admin": false, "roles": ["sales", "everyone"]})
    );
    let (status, _) = server
        .send(BOSS, Method::PATCH, &draft, json!({"active": true}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let activate = format!("{draft}/Service.draftActivate");
    let (status, answer) = server.send(BOSS, Method::POST, &activate, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(me("anna").await["admin"], json!(true));

    let (status, answer) = server
        .send(
            BOSS,
            Method::POST,
            "/Service/SystemUserRoleSet",
            json!({"user_ID": anna, "role": "sale", "IsActiveEntity": true}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
}

#[tokio::test]
async fn inactive_users_have_no_rights() {
    let server = Server::new().await;
    server
        .create(SYSTEM_USER_SET, json!({"name": "anna", "active": false}))
        .await;
    let (status, _) = server.send("anna", Method::GET, "/flp/me", json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[test]
fn system_entities_are_no_import_targets() {
    let ddic = dictionary();
    let list = |name: &str| {
        let list = ddic
            .value_lists()
            .iter()
            .find(|list| list.name() == name)
            .unwrap();
        list.values()
            .iter()
            .map(|v| v.code().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        list("JsonImportTarget"),
        ["Account", "Item", "Order", "Plain"]
    );
    assert_eq!(
        list("SystemRole"),
        ["admin", "sales", "clerk", "reader", "everyone"]
    );
}

/// Ein Changeset mit einem DELETE je Pfad, wie es Fiori beim Loeschen mehrerer Zeilen schickt.
fn delete_changeset(set: &str, ids: &[String]) -> String {
    let mut body = "--b\r\nContent-Type: multipart/mixed; boundary=c\r\n\r\n".to_string();
    for (at, id) in ids.iter().enumerate() {
        body += &format!(
            "--c\r\nContent-Type: application/http\r\nContent-Transfer-Encoding: binary\r\n\
             Content-ID: {at}.0\r\n\r\nDELETE {set}(ID={id},IsActiveEntity=true) HTTP/1.1\r\n\r\n\r\n"
        );
    }
    body + "--c--\r\n--b--\r\n"
}

#[tokio::test]
async fn many_records_are_deleted_in_one_changeset() {
    let server = Server::new().await;
    let mut ids = vec![];
    for at in 0..76 {
        let body = json!({"name": format!("Kontakt {at}")});
        ids.push(server.create("AccountSet", body).await);
    }
    let count = || async {
        let (_, list) = server
            .send(BOSS, Method::GET, "/Service/AccountSet", json!({}))
            .await;
        list["value"].as_array().unwrap().len()
    };

    // Ein Fehler am Ende nimmt alle Loeschungen davor zurueck.
    let mut failing = ids.clone();
    failing.push(Uuid::nil().to_string());
    let text = server
        .batch(BOSS, delete_changeset("AccountSet", &failing))
        .await;
    assert!(text.contains("404 Not Found"), "{text}");
    assert!(!text.contains("204 No Content"), "{text}");
    assert_eq!(count().await, 76);

    let text = server
        .batch(BOSS, delete_changeset("AccountSet", &ids))
        .await;
    assert_eq!(text.matches("204 No Content").count(), 76, "{text}");
    assert_eq!(count().await, 0);
}
