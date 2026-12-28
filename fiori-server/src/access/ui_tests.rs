//! Was die Oberflaeche einem Benutzer anbietet: Kacheln, Buttons und Links.

use super::*;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, header};
use jq_sandbox::{Limits, Sandbox};
use tower::ServiceExt;

use super::tests::{BOSS, Server};
use crate::extension::{ActionError, ActionHandler, BoundAction, HeaderButton};
use crate::json_import::service::JsonImportExtension;

struct Close;

#[async_trait::async_trait]
impl ActionHandler for Close {
    async fn invoke(&self, _: &AppState, _: &EntityKey) -> Result<Value, ActionError> {
        Ok(Value::Null)
    }
}

impl Extension for Close {
    fn actions(&self) -> Vec<BoundAction> {
        vec![BoundAction {
            set: "OrderSet".into(),
            name: "close".into(),
            returns: None,
            handler: Arc::new(Close),
            header: Some(HeaderButton {
                text: "Close".into(),
            }),
            available_if: None,
        }]
    }
}

fn dictionary() -> DataDictionary {
    let entity = |name: &str, actions: Value| {
        json!({"name": name, "package": "crm", "type_name_plural": name, "actions": actions,
            "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}],
            "list_views": [{"name": "default", "columns": [{"field": "name"}]}]})
    };
    let app = |name: &str| {
        json!({"name": name.to_lowercase(), "title": name, "main_entity": name,
            "package": {"name": "crm"}})
    };
    let role = |name: &str, grants: Value| json!({"name": name, "label": name, "grants": grants});
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "crm"}],
        "entities": [
            entity("Account", json!([])),
            entity("Order", json!([{"name": "close", "label": "Close", "list": true}])),
            entity("Item", json!([])),
        ],
        "relationships": [{"name": "items", "package": "crm", "one": "Order",
            "one_field": "_Items", "many": "Item", "many_property": "order", "owned": true}],
        "value_lists": [{"id": "79714635-4b3e-51a6-be78-dc009beb5f3c", "name": "Status",
            "values": [{"code": "new", "label": "Neu"}]}],
        "apps": [app("Account"), app("Order")],
        "roles": [
            role("reader", json!([{"entity": "Order", "read": "own"},
                {"entity": "JsonImport", "read": "all"}])),
            role("creator", json!([{"entity": "Order", "read": "own", "create": "own"}])),
            role("editor", json!([
                {"entity": "Order", "read": "all", "update": "own", "actions": {"close": "own"}},
                {"entity": "JsonImport", "read": "all", "actions": {"import": "all"}}])),
            role("deleter", json!([{"entity": "Order", "read": "all", "delete": "own"}])),
        ],
    }))
    .unwrap();
    ddic.inject_json_import().unwrap();
    ddic.inject_organization().unwrap();
    ddic.inject_system_user();
    ddic.apply_value_list_lookups().unwrap();
    ddic
}

struct Site {
    router: Router,
    _files: tempfile::TempDir,
}

impl Site {
    async fn new(roles: bool) -> Self {
        let ddic = dictionary();
        let import = JsonImportExtension::new(&ddic, Sandbox::new("unbenutzt", Limits::default()));
        let server = Server::with(ddic, vec![Arc::new(import), Arc::new(Close)]).await;
        for role in ["reader", "creator", "editor", "deleter"] {
            server.user(role, None, &[role]).await;
        }
        let mut state = server.state;
        let mut config = (*state.config).clone();
        config.roles = roles;
        state.config = Arc::new(config.clone());
        let files = tempfile::tempdir().unwrap();
        let repo = Arc::new(file_repo::DirRepository::new(files.path()));
        Self {
            router: crate::server::router(state, &config, repo),
            _files: files,
        }
    }

    async fn get(&self, user: &str, uri: &str) -> (Option<String>, String) {
        let request = Request::builder()
            .uri(uri)
            .header("X-Forwarded-User", user)
            .body(Body::empty())
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200, "{user} {uri}");
        let cache = response.headers().get(header::CACHE_CONTROL);
        let cache = cache.map(|value| value.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (cache, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn json(&self, user: &str, uri: &str) -> Value {
        serde_json::from_str(&self.get(user, uri).await.1).unwrap()
    }

    async fn tiles(&self, user: &str) -> Vec<String> {
        let site = self.json(user, "/flp/site.json").await;
        let mut tiles: Vec<String> = site["visualizations"]
            .as_object()
            .unwrap()
            .values()
            .map(|tile| tile["businessApp"].as_str().unwrap().to_string())
            .collect();
        tiles.sort();
        // Jede Kachel hat ihre beiden Ziele, und es gibt keine Ziele ohne Kachel.
        assert_eq!(
            site["applications"].as_object().unwrap().len(),
            2 * tiles.len()
        );
        let order = &site["pages"]["home-page"]["payload"]["sections"]["apps-section"]["layout"]["vizOrder"];
        assert_eq!(order.as_array().unwrap().len(), tiles.len());
        tiles
    }

    /// Annotationen eines Ziels, zusammengefasst.
    async fn annotations(&self, user: &str, target: &str) -> String {
        let metadata = self.get(user, "/Service/$metadata").await.1;
        let start = format!("<Annotations Target=\"{target}\">");
        metadata
            .split(&start)
            .skip(1)
            .map(|rest| rest.split("</Annotations>").next().unwrap())
            .collect()
    }

    /// Angebotene Aenderungen: anlegen, Felder eingeben, bearbeiten, loeschen.
    async fn changes(&self, user: &str, set: &str) -> [bool; 4] {
        let target = format!("Service.EntityContainer/{set}");
        let text = self.annotations(user, &target).await;
        // Nur die Angaben am Set selbst, nicht die zu seinen Navigationen.
        let text = text.split("NavigationRestrictions").next().unwrap();
        let flag = |name: &str| {
            let on = text.contains(&format!("Property=\"{name}\" Bool=\"true\""));
            let off = text.contains(&format!("Property=\"{name}\" Bool=\"false\""));
            assert!(on != off, "{user} {set} {name}: {text}");
            on
        };
        let edit = !text.contains("Term=\"UI.UpdateHidden\" Bool=\"true\"");
        [
            flag("Insertable"),
            flag("Updatable"),
            edit,
            flag("Deletable"),
        ]
    }
}

#[tokio::test]
async fn tiles_need_the_right_to_read() {
    let site = Site::new(true).await;
    let none: [&str; 0] = [];
    assert_eq!(site.tiles("nobody").await, none);
    assert_eq!(site.tiles("creator").await, ["order"]);
    assert_eq!(site.tiles("reader").await, ["jsonimports", "order"]);
    let all = [
        "account",
        "jsonimports",
        "order",
        "systemorgunits",
        "systemusers",
    ];
    assert_eq!(site.tiles(BOSS).await, all);
    assert_eq!(Site::new(false).await.tiles("nobody").await, all);
}

#[tokio::test]
async fn standard_buttons_follow_the_rights() {
    let site = Site::new(true).await;
    for (user, order, item) in [
        ("nobody", [false; 4], [false; 4]),
        ("reader", [false; 4], [false; 4]),
        // Einen neuen Auftrag muss man samt Positionen ausfuellen koennen.
        ("creator", [true, true, false, false], [true; 4]),
        ("editor", [false, true, true, false], [true; 4]),
        ("deleter", [false, false, false, true], [false; 4]),
        (BOSS, [true; 4], [true; 4]),
    ] {
        assert_eq!(site.changes(user, "OrderSet").await, order, "{user}");
        assert_eq!(site.changes(user, "ItemSet").await, item, "{user}");
        let set = site
            .annotations(user, "Service.EntityContainer/OrderSet")
            .await;
        let items = set.split("NavigationRestrictions").nth(1).unwrap();
        let expected = if item[0] { "true" } else { "false" };
        for right in ["Insertable", "Deletable"] {
            let entry = format!("Property=\"{right}\" Bool=\"{expected}\"");
            assert!(items.contains(&entry), "{user}: {items}");
        }
        let list = site.changes(user, "StatusSet").await;
        assert_eq!(list, [user == BOSS; 4], "{user}");
    }
    let open = Site::new(false).await;
    assert_eq!(open.changes("nobody", "OrderSet").await, [true; 4]);
}

#[tokio::test]
async fn action_buttons_follow_the_rights() {
    let site = Site::new(true).await;
    for (user, close, import) in [
        ("reader", false, false),
        ("editor", true, true),
        (BOSS, true, true),
    ] {
        let order = site.annotations(user, "Service.Order").await;
        let buttons = order.matches("String=\"Service.close\"").count();
        // Je einer in der Liste und auf der Object Page.
        assert_eq!(buttons, if close { 2 } else { 0 }, "{user}: {order}");

        let manifest = site.json(user, "/apps/JsonImport/manifest.json").await;
        assert!(!manifest.to_string().contains("requiredAction"));
        let settings = |target: &str| {
            manifest["sap.ui5"]["routing"]["targets"][target]["options"]["settings"].clone()
        };
        let list = &settings("JsonImportList")["controlConfiguration"]["@com.sap.vocabularies.UI.v1.LineItem"]
            ["actions"]["ImportJsonData"];
        let page =
            &settings("JsonImportObjectPage")["content"]["header"]["actions"]["ImportJsonData"];
        assert_eq!(
            (list.is_object(), page.is_object()),
            (import, import),
            "{user}"
        );
    }
}

#[tokio::test]
async fn links_lead_only_to_visible_apps() {
    let site = Site::new(true).await;
    let link = "Property=\"SemanticObject\" String=\"Order\"";
    for (user, expected) in [("nobody", false), ("reader", true)] {
        let order = site.annotations(user, "Service.Order").await;
        assert_eq!(order.contains(link), expected, "{user}: {order}");
    }
}

#[tokio::test]
async fn answers_stay_out_of_shared_caches() {
    let site = Site::new(true).await;
    for uri in [
        "/Service/$metadata",
        "/Service/OrderSet",
        "/flp/site.json",
        "/flp/me",
        "/apps/Order/manifest.json",
    ] {
        let cache = site.get("reader", uri).await.0;
        assert_eq!(cache.as_deref(), Some("private, no-cache"), "{uri}");
    }
    let open = Site::new(false).await;
    assert_eq!(open.get("reader", "/flp/site.json").await.0, None);
}
