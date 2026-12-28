use super::*;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::routing::get;
use jq_sandbox::{Limits, Sandbox};
use serde_json::Value;
use spec::data_dictionary::DataDictionary;
use tower::ServiceExt;

use crate::access::tests::{BOSS, Server};
use crate::extension::Extension;
use crate::json_import::service::JsonImportExtension;
use crate::ui_ext::UiExtension;

/// Erweiterung mit einer Route ohne Angabe und dem Versuch, `/status` zu oeffnen.
struct Careless;

impl Extension for Careless {
    fn routes(&self, _state: AppState) -> Router {
        Router::new()
            .route("/careless/{id}", get(|| async { "geheim" }))
            .nest_service("/nested", get(|| async { "geheim" }))
    }

    fn route_access(&self) -> Vec<(&'static str, RouteAccess)> {
        vec![("/status", Open)]
    }
}

fn dictionary() -> DataDictionary {
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "crm"}],
        "entities": [{"name": "Account", "package": "crm", "type_name_plural": "Accounts",
            "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}]}],
        "relationships": [], "roles": [],
        "apps": [{"name": "accounts", "title": "Accounts", "main_entity": "Account", "package": {"name": "crm"}}],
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
        let sandbox = Sandbox::new("unbenutzt", Limits::default());
        let extensions: crate::extension::Extensions = vec![
            Arc::new(UiExtension::new(&ddic, None)),
            Arc::new(JsonImportExtension::new(&ddic, sandbox)),
            Arc::new(Careless),
        ];
        let mut state = Server::with(ddic, extensions).await.state;
        let mut config = (*state.config).clone();
        config.roles = roles;
        state.config = Arc::new(config.clone());
        let files = tempfile::tempdir().unwrap();
        std::fs::write(files.path().join("logo.txt"), "logo").unwrap();
        let repo = Arc::new(file_repo::DirRepository::new(files.path()));
        Self {
            router: crate::server::router(state, &config, repo),
            _files: files,
        }
    }

    async fn call(
        &self,
        user: &str,
        method: Method,
        uri: &str,
        kind: &str,
        body: String,
    ) -> (u16, String) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("X-Forwarded-User", user)
            .header("content-type", kind)
            .body(Body::from(body))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }
}

const ID: &str = "11111111-1111-4111-8111-111111111111";

/// Alle Zugaenge mit dem Ergebnis fuer einen Benutzer ohne Rolle und fuer den Administrator.
fn entrances() -> Vec<(Method, String, u16, u16)> {
    let get = |path: &str, nobody, admin| (Method::GET, path.to_string(), nobody, admin);
    let import = format!("/import/{ID}?mode=check");
    let account = format!("/Service/AccountSet(ID={ID},IsActiveEntity=true)");
    vec![
        // Daten
        get("/Service/AccountSet", 403, 200),
        get("/Service/AccountSet/$count", 403, 200),
        get(
            "/Service/AccountSet?$apply=aggregate($count%20as%20n)",
            403,
            200,
        ),
        get("/Service/JsonImportSet", 403, 200),
        get("/Service/SystemUserSet", 403, 200),
        get("/Service/SystemOrgUnitSet", 403, 200),
        get(&account, 403, 404),
        (Method::POST, "/Service/AccountSet".into(), 403, 201),
        (Method::PATCH, account.clone(), 403, 404),
        (Method::DELETE, account, 403, 404),
        (Method::POST, import, 403, 404),
        // Technische Seiten und Routen ohne Angabe
        get("/Service/info", 403, 200),
        (Method::POST, "/Service/reload".into(), 403, 200),
        get("/status", 403, 200),
        get("/status/logs", 403, 200),
        get("/ddic/diagram", 403, 200),
        get("/ddic/diagram.js", 403, 200),
        get("/ddic/diagram.json", 403, 200),
        get("/careless/1", 403, 200),
        get("/nested/1", 403, 200),
        // Oberflaeche und Modell
        get("/", 200, 200),
        get("/logo.txt", 200, 200),
        get("/Service/", 200, 200),
        get("/Service/$metadata", 200, 200),
        get("/flp/init.js", 200, 200),
        get("/flp/site.json", 200, 200),
        get("/flp/me", 200, 200),
        get("/flp/version", 200, 200),
        get("/apps/Account/Component.js", 200, 200),
        get("/apps/Account/manifest.json", 200, 200),
        get("/apps/Account/Component-preload.js", 200, 200),
        get("/apps/Account/i18n/i18n.properties", 200, 200),
        get("/sap/bc/lrep/flex/settings", 200, 200),
        get("/sap/bc/lrep/flex/data/x", 200, 200),
        get("/ext/fiori/Format.js", 200, 200),
        get("/ext/fiori/ComponentsController.controller.js", 200, 200),
        get("/ext/fiori/FacetSearch.js", 200, 200),
        get("/ext/fiori/FacetSearchConfig.js", 200, 200),
        get("/ext/fiori/FacetSearchController.controller.js", 200, 200),
        get("/ext/fiori/fragment/x.fragment.xml", 404, 404),
        get("/ext/jsonimport/ImportDialog.js", 200, 200),
    ]
}

#[tokio::test]
async fn every_entrance_is_guarded() {
    let site = Site::new(true).await;
    for (method, path, nobody, admin) in entrances() {
        for (user, expected) in [("nobody", nobody), (BOSS, admin)] {
            let (status, body) = site
                .call(user, method.clone(), &path, "application/json", "{}".into())
                .await;
            assert_eq!(status, expected, "{user} {method} {path}: {body}");
        }
    }
}

#[tokio::test]
async fn without_roles_everything_stays_open() {
    let site = Site::new(false).await;
    for (method, path, _, admin) in entrances() {
        let (status, body) = site
            .call(
                "nobody",
                method.clone(),
                &path,
                "application/json",
                "{}".into(),
            )
            .await;
        assert_eq!(status, admin, "{method} {path}: {body}");
    }
}

#[tokio::test]
async fn batch_does_not_bypass_the_gate() {
    let site = Site::new(true).await;
    let part = |request: &str| {
        format!("--b\r\nContent-Type: application/http\r\n\r\n{request} HTTP/1.1\r\n\r\n\r\n")
    };
    let body = [
        part("GET info"),
        part("POST reload"),
        part("GET AccountSet"),
        part("GET /Service/info"),
        "--b--\r\n".into(),
    ]
    .concat();
    for (user, code) in [("nobody", "403"), (BOSS, "200")] {
        let (_, answer) = site
            .call(
                user,
                Method::POST,
                "/Service/$batch",
                "multipart/mixed; boundary=b",
                body.clone(),
            )
            .await;
        assert_eq!(
            answer.matches(&format!("HTTP/1.1 {code}")).count(),
            4,
            "{user}: {answer}"
        );
    }
}

#[tokio::test]
async fn inactive_users_reach_no_technical_page() {
    let site = Site::new(true).await;
    let user = json!({"name": "gesperrt", "active": false, "IsActiveEntity": true}).to_string();
    let json = "application/json";
    let (status, _) = site
        .call(BOSS, Method::POST, "/Service/SystemUserSet", json, user)
        .await;
    assert_eq!(status, 201);
    let (status, body) = site
        .call("gesperrt", Method::GET, "/status", json, String::new())
        .await;
    assert_eq!(status, 403);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("inaktiv")
    );
}
