use super::*;

use axum::http::{Method, StatusCode};
use serde_json::json;

use crate::access::tests::{BOSS, Server};
use crate::extension::{ActionError, ActionHandler, BoundAction, Extension};

/// Aktion `close` auf Auftrag und Position; meldet nur, dass sie gelaufen ist.
struct Close;

#[async_trait::async_trait]
impl ActionHandler for Close {
    async fn invoke(&self, _state: &AppState, key: &EntityKey) -> Result<Value, ActionError> {
        Ok(json!({"ID": key.id.to_string(), "name": "closed"}))
    }
}

impl Extension for Close {
    fn actions(&self) -> Vec<BoundAction> {
        ["OrderSet", "ItemSet"]
            .map(|set| BoundAction {
                set: set.into(),
                name: "close".into(),
                handler: Arc::new(Close),
                returns: None,
                header: None,
                available_if: None,
            })
            .into()
    }
}

fn dictionary() -> DataDictionary {
    let text =
        |name: &str| json!({"Atom": {"name": name, "label": name, "edm_type": "Edm.String"}});
    let entity = |name: &str, more: Value| {
        let mut entity = json!({"name": name, "package": "crm", "type_name_plural": name,
            "fields": [text("name"), text("city")]});
        for (key, value) in more.as_object().unwrap() {
            entity[key] = value.clone();
        }
        entity
    };
    let relation = |name: &str, one: &str, one_field: &str, many: &str, property: &str, owned| {
        json!({"name": name, "package": "crm", "one": one, "one_field": one_field,
            "many": many, "many_property": property, "owned": owned})
    };
    let all = |entity: &str, level: &str| json!({"entity": entity, "read": level, "create": level, "update": level, "delete": level});
    let role = |name: &str, grants: Value| json!({"name": name, "label": name, "grants": grants});
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "crm"}],
        "entities": [
            entity("Account", json!({})),
            entity("Contact", json!({})),
            entity("Order", json!({"actions": [{"name": "close", "label": "Close"}]})),
            entity("Item", json!({"actions": [{"name": "close", "label": "Close"}]})),
            entity("Detail", json!({})),
            entity("Country", json!({"drafts": false, "primary_key": "code",
                "fields": [text("code"), text("name")]})),
        ],
        "relationships": [
            relation("contacts", "Account", "_Contacts", "Contact", "account", false),
            relation("orders", "Account", "_Orders", "Order", "account", false),
            relation("items", "Order", "_Items", "Item", "order", true),
            relation("details", "Item", "_Details", "Detail", "item", true),
        ],
        "value_lists": [], "apps": [],
        "roles": [
            role("own", json!([all("Account", "own"), all("Contact", "own"), all("Country", "own"),
                {"entity": "Order", "read": "own", "create": "own", "update": "own",
                 "delete": "own", "actions": {"close": "own"}}])),
            role("org", json!([all("Account", "org"), all("Contact", "org"), all("Order", "org")])),
            role("reader", json!([{"entity": "*", "read": "all"}])),
            role("contacts", json!([all("Contact", "all")])),
            role("editor", json!([
                {"entity": "Order", "read": "all", "create": "own", "update": "own"},
                {"entity": "Contact", "read": "all", "update": "all"}])),
        ],
    }))
    .unwrap();
    ddic.inject_organization().unwrap();
    ddic.inject_system_user();
    ddic.validate_relationships().unwrap();
    ddic.apply_value_list_lookups().unwrap();
    ddic.validate_roles(|_, name| name == "close").unwrap();
    ddic
}

/// Server mit Anna (Nord), Bernd (Nord) und Carl (Sued). Jeder hat eine Firma, einen Kontakt und
/// einen Auftrag mit einer Position samt Detail, benannt nach dem Benutzer.
struct Fixture {
    server: Server,
    users: std::collections::HashMap<&'static str, String>,
    ids: std::collections::HashMap<String, String>,
}

impl Fixture {
    async fn new(role: &str) -> Self {
        let server = Server::with(dictionary(), vec![Arc::new(Close)]).await;
        let north = server.unit("Nord", None).await;
        let south = server.unit("Sued", None).await;
        let mut users = std::collections::HashMap::new();
        let mut ids = std::collections::HashMap::new();
        for (name, unit) in [("anna", &north), ("bernd", &north), ("carl", &south)] {
            let user = server.user(name, Some(unit), &[role]).await.to_string();
            let mut create = async |set: &str, body: Value| {
                let mut body = body;
                body["name"] = json!(name);
                body["city"] = json!(format!("city-{name}"));
                body["Owner_ID"] = json!(user);
                let id = server.create(&format!("{set}Set"), body).await;
                ids.insert(format!("{set}/{name}"), id.clone());
                id
            };
            let account = create("Account", json!({})).await;
            create("Contact", json!({"account_ID": account})).await;
            let order = create("Order", json!({"account_ID": account})).await;
            let item = create("Item", json!({"order_ID": order})).await;
            create("Detail", json!({"item_ID": item})).await;
            users.insert(name, user);
        }
        Self { server, users, ids }
    }

    fn key(&self, set: &str, owner: &str, active: bool) -> String {
        let id = &self.ids[&format!("{set}/{owner}")];
        format!("{set}Set(ID={id},IsActiveEntity={active})")
    }

    async fn send(&self, user: &str, method: Method, path: &str, body: Value) -> (u16, Value) {
        let path = path.replace(' ', "%20").replace('\'', "%27");
        let uri = format!("/Service/{path}");
        let (status, answer) = self.server.send(user, method, &uri, body).await;
        (status.as_u16(), answer)
    }

    async fn get(&self, user: &str, path: &str) -> (u16, Value) {
        self.send(user, Method::GET, path, json!({})).await
    }

    async fn post(&self, user: &str, path: &str, body: Value) -> (u16, Value) {
        self.send(user, Method::POST, path, body).await
    }

    async fn status(&self, user: &str, method: Method, path: &str, body: Value) -> u16 {
        self.send(user, method, path, body).await.0
    }

    /// Namen der gelesenen Saetze, sortiert.
    async fn names(&self, user: &str, path: &str) -> Vec<String> {
        let (status, answer) = self.get(user, path).await;
        assert_eq!(status, 200, "{user} {path}: {answer}");
        let rows = answer["value"].as_array().unwrap().iter();
        let mut names: Vec<String> = rows
            .map(|row| row["name"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        names
    }
}

#[tokio::test]
async fn lists_show_only_readable_records() {
    for (role, expected) in [
        ("own", vec!["anna"]),
        ("org", vec!["anna", "bernd"]),
        ("reader", vec!["anna", "bernd", "carl"]),
    ] {
        let f = Fixture::new(role).await;
        for set in ["Account", "Contact", "Order", "Item", "Detail"] {
            assert_eq!(
                f.names("anna", &format!("{set}Set")).await,
                expected,
                "{role} {set}"
            );
            let (_, counted) = f.get("anna", &format!("{set}Set?$count=true&$top=1")).await;
            assert_eq!(
                counted["@odata.count"],
                json!(expected.len()),
                "{role} {set}"
            );
        }
        assert_eq!(f.names(BOSS, "OrderSet").await.len(), 3);
        // Ein eigener Filter mit "or" hebt die Einschraenkung nicht auf.
        let filter = "OrderSet?$filter=name eq 'carl' or name ne 'carl'";
        assert_eq!(f.names("anna", filter).await, expected);
        let search = f.names("anna", "OrderSet?$search=carl").await;
        assert_eq!(search.len(), usize::from(role == "reader"));
    }
}

#[tokio::test]
async fn missing_rights_give_403_and_hidden_records_404() {
    let f = Fixture::new("own").await;
    let hidden = f.key("Order", "carl", true);
    for (path, expected) in [
        (f.key("Order", "anna", true), 200),
        (f.key("Item", "anna", true), 200),
        (f.key("Detail", "anna", true), 200),
        (hidden.clone(), 404),
        (f.key("Item", "carl", true), 404),
        (f.key("Detail", "carl", true), 404),
        (format!("{hidden}/name"), 404),
        (format!("{hidden}/_Items"), 404),
        (format!("{hidden}/_Items/$count"), 404),
        ("SystemUserSet".into(), 403),
        ("SystemUserRoleSet".into(), 403),
        ("SystemUserSet/$count".into(), 403),
    ] {
        let (status, answer) = f.get("anna", &path).await;
        assert_eq!(status, expected, "{path}: {answer}");
    }
    // Kein Unterschied zwischen verborgen und nicht vorhanden.
    let missing = "OrderSet(ID=11111111-1111-4111-8111-111111111111,IsActiveEntity=true)";
    let texts = [hidden.as_str(), missing].map(|path| f.get("anna", path));
    let [hidden, missing] = futures_util::future::join_all(texts)
        .await
        .try_into()
        .unwrap();
    assert_eq!(hidden.1["error"]["code"], missing.1["error"]["code"]);
    let (_, answer) = f.get("anna", "SystemUserSet").await;
    assert_eq!(
        answer["error"]["message"],
        "Keine Berechtigung für 'SystemUser': lesen"
    );
    // Ohne Rolle geht nichts.
    for set in ["AccountSet", "OrderSet", "ItemSet", "CountrySet"] {
        assert_eq!(f.get("nobody", set).await.0, 403, "{set}");
        let mut body = json!({"name": "x"});
        if set == "ItemSet" {
            body["order_ID"] = json!(f.ids["Order/anna"]);
            body["IsActiveEntity"] = json!(true);
        }
        assert_eq!(f.post("nobody", set, body).await.0, 403, "{set}");
    }
}

#[tokio::test]
async fn links_to_unreadable_records_are_empty() {
    let f = Fixture::new("contacts").await;
    let contact = f.key("Contact", "carl", true);
    let expand = "$expand=account($expand=_Orders),Owner,CreatedBy";
    for path in [
        format!("{contact}?{expand}"),
        format!("ContactSet?{expand}"),
    ] {
        let (status, answer) = f.get("anna", &path).await;
        assert_eq!(status, 200, "{answer}");
        let row = answer["value"].get(0).unwrap_or(&answer);
        for name in ["account", "Owner", "CreatedBy"] {
            assert_eq!(row[name], Value::Null, "{path} {name}");
        }
        assert!(row["account_ID"].is_string());
    }
    for navigation in ["account", "Owner"] {
        let path = format!("{contact}/{navigation}");
        assert_eq!(f.get("anna", &path).await, (204, Value::Null), "{path}");
    }
    let (status, _) = f.get("anna", &format!("{contact}/account/_Orders")).await;
    assert_ne!(status, 200);

    // Verknuepfte Listen und tiefere Ebenen zeigen nur lesbare Saetze.
    let f = Fixture::new("own").await;
    let foreign = f.ids["Account/anna"].clone();
    for owner in ["carl", "anna"] {
        let body = json!({"account_ID": foreign});
        let path = f.key("Contact", owner, true);
        assert_eq!(f.status(BOSS, Method::PATCH, &path, body).await, 204);
    }
    let account = f.key("Account", "anna", true);
    assert_eq!(
        f.names(BOSS, &format!("{account}/_Contacts")).await.len(),
        2
    );
    assert_eq!(
        f.names("anna", &format!("{account}/_Contacts")).await,
        ["anna"]
    );
    let nested =
        "$expand=_Contacts($count=true;$expand=Owner),_Orders($expand=_Items($expand=_Details))";
    let (status, answer) = f.get("anna", &format!("{account}?{nested}")).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["_Contacts"].as_array().unwrap().len(), 1);
    assert_eq!(answer["_Contacts@odata.count"], 1);
    assert_eq!(answer["_Contacts"][0]["Owner"], Value::Null);
    assert_eq!(
        answer["_Orders"][0]["_Items"][0]["_Details"][0]["name"],
        "anna"
    );
    // Der Kontakt gehoert Carl, seine Firma nicht.
    let path = format!("{}?$expand=account", f.key("Contact", "carl", true));
    let (_, answer) = f.get("carl", &path).await;
    assert_eq!(
        (&answer["name"], &answer["account"]),
        (&json!("carl"), &Value::Null)
    );
}

#[tokio::test]
async fn values_of_linked_records_cannot_be_guessed() {
    let guesses = [
        "ContactSet?$filter=account/city eq 'city-carl'",
        "ContactSet?$filter=not (startswith(account/city,'x'))",
        "ContactSet?$orderby=account/city",
        "ContactSet?$filter=Owner/name eq 'carl'",
        "AccountSet?$filter=_Orders/any(o:o/name eq 'x')",
        "OrderSet?$filter=_Items/any(i:i/order/account/city eq 'x')",
        "OrderSet?$expand=_Items($filter=order/account/city eq 'x')",
        "OrderSet?$expand=_Items($orderby=order/account/city)",
        "ContactSet?$apply=groupby((account/city),aggregate($count as n))",
        "ContactSet?$apply=filter(account/city eq 'x')/aggregate($count as n)",
        "ContactSet?$apply=aggregate(account/city with max as m)",
    ];
    let allowed = [
        "OrderSet?$filter=_Items/any(i:i/name eq 'anna')",
        "ItemSet?$filter=order/name eq 'anna'&$orderby=order/city",
        "OrderSet?$filter=account_ID ne null&$orderby=name",
        "OrderSet?$filter=IsActiveEntity eq false or SiblingEntity/IsActiveEntity eq null",
    ];
    let f = Fixture::new("own").await;
    let navigation = f.key("Account", "anna", true);
    for path in guesses {
        let (status, answer) = f.get("anna", path).await;
        assert_eq!(status, 403, "{path}: {answer}");
        assert_eq!(f.get(BOSS, path).await.0, 200, "{path}");
    }
    let path = format!("{navigation}/_Contacts?$filter=account/city eq 'x'");
    assert_eq!(f.get("anna", &path).await.0, 403);
    for path in allowed {
        assert_eq!(f.names("anna", path).await, ["anna"], "{path}");
    }
    // Wer alles lesen darf, darf auch darueber filtern.
    let f = Fixture::new("reader").await;
    assert_eq!(f.names("anna", guesses[0]).await, ["carl"]);
}

#[tokio::test]
async fn figures_count_only_readable_records() {
    let f = Fixture::new("org").await;
    for (path, expected) in [
        ("OrderSet?$apply=aggregate($count as n)", 2),
        ("ItemSet?$apply=aggregate($count as n)", 2),
        (
            "OrderSet?$apply=filter(name eq 'carl' or true)/aggregate($count as n)",
            2,
        ),
    ] {
        let (status, answer) = f.get("anna", path).await;
        assert_eq!(
            (status, &answer["value"][0]["n"]),
            (200, &json!(expected)),
            "{path}: {answer}"
        );
    }
    let path = "SystemUserSet?$apply=groupby((name))";
    assert_eq!(f.get("anna", path).await.0, 403);
}

#[tokio::test]
async fn creating_respects_the_owner() {
    let f = Fixture::new("own").await;
    let owner = |name: &str| json!({"name": "neu", "Owner_ID": f.users[name]});
    let (status, created) = f.post("anna", "OrderSet", json!({"name": "neu"})).await;
    assert_eq!(
        (status, &created["Owner_ID"]),
        (201, &json!(f.users["anna"])),
        "{created}"
    );
    assert_eq!(f.post("anna", "OrderSet", owner("anna")).await.0, 201);
    assert_eq!(f.post("anna", "OrderSet", owner("bernd")).await.0, 403);
    assert_eq!(
        f.post("anna", "OrderSet", json!({"Owner_ID": "x"})).await.0,
        403
    );

    // Positionen: nur unter Auftraegen, die man aendern darf, auf jedem Weg.
    let item = |order: &str| json!({"name": "neu", "order_ID": f.ids[&format!("Order/{order}")], "IsActiveEntity": true});
    assert_eq!(f.post("anna", "ItemSet", item("anna")).await.0, 201);
    assert_eq!(f.post("anna", "ItemSet", item("carl")).await.0, 404);
    assert_eq!(
        f.post("anna", "ItemSet", json!({"name": "neu"})).await.0,
        400
    );
    for (name, expected) in [("anna", 201), ("carl", 404)] {
        let path = format!("{}/_Items", f.key("Order", name, true));
        assert_eq!(
            f.post("anna", &path, json!({"name": "neu"})).await.0,
            expected
        );
        let path = format!("{}/_Details", f.key("Item", name, true));
        assert_eq!(
            f.post("anna", &path, json!({"name": "neu"})).await.0,
            expected
        );
    }

    // Ein POST mit vorhandenem Schluessel ueberschreibt den Satz.
    for active in [true, false] {
        for (set, expected) in [("Order/carl", 403), ("Item/carl", 404)] {
            let body = json!({"ID": f.ids[set], "name": "neu", "IsActiveEntity": active});
            let target = format!("{}Set", set.split('/').next().unwrap());
            let status = f.post("anna", &target, body).await.0;
            assert!(
                status == 403 || status == expected,
                "{set} {active}: {status}"
            );
        }
    }
    assert_eq!(f.names("carl", "OrderSet").await, ["carl"]);
    assert_eq!(f.names("carl", "ItemSet").await, ["carl"]);
    assert_eq!(
        f.post("anna", "CountrySet", json!({"code": "DE", "name": "a"}))
            .await
            .0,
        201
    );
    assert_eq!(
        f.post("carl", "CountrySet", json!({"code": "DE", "name": "c"}))
            .await
            .0,
        403
    );
    assert_eq!(f.get("carl", "CountrySet('DE')").await.0, 404);

    let f = Fixture::new("org").await;
    for (name, expected) in [("bernd", 201), ("carl", 403)] {
        let body = json!({"name": "neu", "Owner_ID": f.users[name]});
        assert_eq!(f.post("anna", "OrderSet", body).await.0, expected, "{name}");
    }
    let f = Fixture::new("reader").await;
    assert_eq!(
        f.post("anna", "OrderSet", json!({"name": "neu"})).await.0,
        403
    );
}

#[tokio::test]
async fn changing_needs_the_old_and_the_new_owner() {
    let f = Fixture::new("org").await;
    let patch = async |set: &str, name: &str, body: Value| {
        f.status("anna", Method::PATCH, &f.key(set, name, true), body)
            .await
    };
    for set in ["Order", "Item", "Detail"] {
        assert_eq!(
            patch(set, "bernd", json!({"city": "x"})).await,
            204,
            "{set}"
        );
        assert_eq!(patch(set, "carl", json!({"city": "x"})).await, 404, "{set}");
    }
    for (owner, expected) in [
        (json!(f.users["carl"]), 403),
        (Value::Null, 403),
        (json!("x"), 403),
        (json!(f.users["anna"]), 204),
    ] {
        let body = json!({"Owner_ID": owner});
        assert_eq!(patch("Order", "bernd", body).await, expected, "{owner}");
    }
    // Eine Position wechselt nur zwischen Auftraegen, die man beide aendern darf.
    for (name, expected) in [("carl", 404), ("bernd", 204)] {
        let body = json!({"order_ID": f.ids[&format!("Order/{name}")]});
        assert_eq!(patch("Item", "anna", body).await, expected, "{name}");
    }

    // Lesbar, aber nicht aenderbar.
    let f = Fixture::new("editor").await;
    let path = f.key("Order", "carl", true);
    let (status, answer) = f
        .send("anna", Method::PATCH, &path, json!({"city": "x"}))
        .await;
    assert_eq!(status, 403);
    assert_eq!(
        answer["error"]["message"],
        "Keine Berechtigung für 'Order': ändern"
    );
    assert_eq!(
        f.status("anna", Method::DELETE, &path, json!({})).await,
        403
    );
    let own = f.key("Order", "anna", true);
    assert_eq!(f.status("anna", Method::DELETE, &own, json!({})).await, 403);
    // Positionen loeschen heisst den Auftrag aendern.
    for (name, expected) in [("carl", 403), ("anna", 204)] {
        let path = f.key("Item", name, true);
        assert_eq!(
            f.status("anna", Method::DELETE, &path, json!({})).await,
            expected
        );
    }
    // Benutzer und Rollen aendert nur der Administrator.
    let user = format!("SystemUserSet(ID={},IsActiveEntity=true)", f.users["anna"]);
    assert_eq!(
        f.status("anna", Method::PATCH, &user, json!({"fullname": "x"}))
            .await,
        403
    );
    let role = json!({"user_ID": f.users["anna"], "role": "admin", "IsActiveEntity": true});
    assert_eq!(f.post("anna", "SystemUserRoleSet", role).await.0, 403);
}

#[tokio::test]
async fn deleting_and_actions_follow_the_level() {
    let f = Fixture::new("own").await;
    for (name, expected) in [("anna", 200), ("carl", 404)] {
        let order = f.key("Order", name, true);
        let item = f.key("Item", name, true);
        for path in [
            format!("{order}/Service.close"),
            format!("{item}/Service.close"),
            format!(
                "{order}/_Items({})/Service.close",
                item.split(['(', ')']).nth(1).unwrap()
            ),
        ] {
            let (status, answer) = f.post("anna", &path, json!({})).await;
            assert_eq!(status, expected, "{path}: {answer}");
        }
        let expected = if name == "anna" { 204 } else { 404 };
        for set in ["Detail", "Item", "Order"] {
            let path = f.key(set, name, true);
            assert_eq!(
                f.status("anna", Method::DELETE, &path, json!({})).await,
                expected
            );
        }
    }
    let f = Fixture::new("editor").await;
    let path = format!("{}/Service.close", f.key("Order", "anna", true));
    let (status, answer) = f.post("anna", &path, json!({})).await;
    assert_eq!(status, 403);
    let expected = "Keine Berechtigung für 'Order': Aktion 'close' ausführen";
    assert_eq!(answer["error"]["message"], expected);
}

#[tokio::test]
async fn drafts_need_the_right_of_their_active_record() {
    let f = Fixture::new("editor").await;
    let action = |set: &str, name: &str, active: bool, action: &str| {
        format!("{}/Service.{action}", f.key(set, name, active))
    };
    let edit = |name: &str| action("Order", name, true, "draftEdit");
    assert_eq!(f.post("anna", &edit("carl"), json!({})).await.0, 403);
    assert_eq!(f.post("anna", &edit("anna"), json!({})).await.0, 200);
    let draft = f.key("Order", "anna", false);
    let patch = async |user: &str, body: Value| f.status(user, Method::PATCH, &draft, body).await;
    assert_eq!(patch("anna", json!({"city": "neu"})).await, 204);
    assert_eq!(
        patch("anna", json!({"Owner_ID": f.users["carl"]})).await,
        403
    );
    let items = format!("{draft}/_Items");
    assert_eq!(f.post("anna", &items, json!({"name": "neu"})).await.0, 201);
    // Carl darf den Auftrag lesen, aber weder aendern noch verwerfen.
    assert_eq!(patch("carl", json!({"city": "x"})).await, 403);
    assert_eq!(f.post("carl", &items, json!({"name": "neu"})).await.0, 403);
    assert_eq!(
        f.status("carl", Method::DELETE, &draft, json!({})).await,
        403
    );
    for name in ["draftPrepare", "draftActivate"] {
        let path = action("Order", "anna", false, name);
        assert_eq!(f.post("carl", &path, json!({})).await.0, 403, "{name}");
    }

    // Gibt jemand den aktiven Satz inzwischen weiter, laesst sich der Entwurf nicht mehr
    // sichern, aber noch verwerfen.
    let body = json!({"Owner_ID": f.users["carl"]});
    let active = f.key("Order", "anna", true);
    assert_eq!(f.status(BOSS, Method::PATCH, &active, body).await, 204);
    let activate = action("Order", "anna", false, "draftActivate");
    assert_eq!(f.post("anna", &activate, json!({})).await.0, 403);
    assert_eq!(
        f.status("anna", Method::DELETE, &draft, json!({})).await,
        204
    );
    assert_eq!(f.get(BOSS, &draft).await.0, 404);
    assert_eq!(f.get(BOSS, &active).await.0, 200);

    // Neuer Entwurf: anlegen, fuellen, aktivieren. Dafuer genuegt `create`.
    let (status, created) = f.post("bernd", "OrderSet", json!({"name": "neu"})).await;
    assert_eq!(status, 201, "{created}");
    let id = created["ID"].as_str().unwrap();
    let draft = format!("OrderSet(ID={id},IsActiveEntity=false)");
    assert_eq!(
        f.status("carl", Method::PATCH, &draft, json!({"city": "x"}))
            .await,
        403
    );
    assert_eq!(
        f.status("bernd", Method::PATCH, &draft, json!({"city": "x"}))
            .await,
        204
    );
    assert_eq!(
        f.post("bernd", &format!("{draft}/_Items"), json!({"name": "a"}))
            .await
            .0,
        201
    );
    let activate = format!("{draft}/Service.draftActivate");
    assert_eq!(f.post("bernd", &activate, json!({})).await.0, 200);
    let sibling = format!("OrderSet(ID={id},IsActiveEntity=true)/_Items");
    assert_eq!(f.names("bernd", &sibling).await, ["a"]);

    // Contact: aendern ja, anlegen nein.
    assert_eq!(
        f.post("anna", "ContactSet", json!({"name": "neu"})).await.0,
        403
    );
    let path = action("Contact", "carl", true, "draftEdit");
    assert_eq!(f.post("anna", &path, json!({})).await.0, 200);
    let path = action("Contact", "carl", false, "draftActivate");
    assert_eq!(f.post("anna", &path, json!({})).await.0, 200);
}

#[tokio::test]
async fn hidden_drafts_stay_hidden() {
    let f = Fixture::new("own").await;
    let edit = format!("{}/Service.draftEdit", f.key("Order", "carl", true));
    assert_eq!(f.post("carl", &edit, json!({})).await.0, 200);
    for path in [
        f.key("Order", "carl", false),
        f.key("Item", "carl", false),
        format!("{}/SiblingEntity", f.key("Order", "carl", true)),
        format!("{}/DraftAdministrativeData", f.key("Order", "carl", false)),
    ] {
        assert_eq!(f.get("anna", &path).await.0, 404, "{path}");
        assert_eq!(f.get("carl", &path).await.0, 200, "{path}");
    }
    assert_eq!(
        f.names("anna", "OrderSet?$filter=IsActiveEntity eq false")
            .await
            .len(),
        0
    );
}

#[tokio::test]
async fn batch_requests_are_checked() {
    let f = Fixture::new("own").await;
    let patch = |name: &str| {
        let key = f.key("Order", name, true);
        format!(
            "--b\r\nContent-Type: application/http\r\n\r\nPATCH {key} HTTP/1.1\r\n\
             Content-Type: application/json\r\n\r\n{{\"city\":\"batch\"}}\r\n"
        )
    };
    let body = format!(
        "--b\r\nContent-Type: application/http\r\n\r\nGET SystemUserSet HTTP/1.1\r\n\r\n\r\n{}{}--b--\r\n",
        patch("carl"),
        patch("anna")
    );
    let answer = f.server.batch("anna", body).await;
    let status = |code: &str| answer.matches(&format!("HTTP/1.1 {code}")).count();
    assert_eq!(
        (status("403"), status("404"), status("204")),
        (1, 1, 1),
        "{answer}"
    );
}

#[tokio::test]
async fn users_see_themselves_or_their_organization() {
    let mut ddic = serde_json::to_value(dictionary()).unwrap();
    ddic["roles"] = json!([{"name": "own", "label": "x", "default": true, "grants": [
        {"entity": "SystemUser", "read": "own"}, {"entity": "Contact", "read": "all"}]},
        {"name": "org", "label": "y", "grants": [{"entity": "SystemUser", "read": "org"}]}]);
    let ddic: DataDictionary = serde_json::from_value(ddic).unwrap();
    let server = Server::with(ddic, vec![]).await;
    let unit = server.unit("Nord", None).await;
    let anna = server.user("anna", Some(&unit), &["org"]).await;
    let bernd = server.user("bernd", Some(&unit), &[]).await;
    let contact = json!({"name": "c", "Owner_ID": anna});
    server.create("ContactSet", contact).await;
    let get = async |user: &str, uri: &str| {
        let (status, answer) = server.send(user, Method::GET, uri, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer["value"].clone()
    };
    for (user, expected) in [("anna", 2), ("bernd", 1)] {
        let users = get(user, "/Service/SystemUserSet?$expand=_Roles").await;
        assert_eq!(users.as_array().unwrap().len(), expected, "{users}");
        let roles = get(user, "/Service/SystemUserRoleSet").await;
        assert_eq!(roles.as_array().unwrap().len(), expected - 1, "{roles}");
    }
    let uri = "/Service/ContactSet?$expand=Owner";
    assert_eq!(get("anna", uri).await[0]["Owner"]["name"], "anna");
    assert_eq!(get("bernd", uri).await[0]["Owner"], Value::Null);
    assert_ne!(anna, bernd);
}

#[test]
fn many_owners_stay_shallow() {
    fn depth(expr: &Expr) -> usize {
        match expr {
            Expr::BinaryOp { left, right, .. } => 1 + depth(left).max(depth(right)),
            _ => 0,
        }
    }
    assert!(depth(&any_of(vec![Expr::Bool(true); 5000])) < 20);
    assert!(matches!(any_of(vec![]), Expr::Bool(false)));
}
