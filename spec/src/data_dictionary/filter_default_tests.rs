use super::DataDictionary;
use crate::entity_spec::FilterDefault;
use serde_json::{Value, json};

const LIST: &str = "1f057ed4-cc46-48f4-87ef-f005e060063b";

fn ddic(defaults: Value, code_key: bool) -> DataDictionary {
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [{"name": "Order", "package": "test", "type_name_plural": "Orders",
            "filter_defaults": defaults,
            "fields": [
                {"Atom": {"name": "name", "label": "N", "edm_type": "Edm.String"}},
                {"Atom": {"name": "active", "label": "A", "edm_type": "Edm.Boolean"}},
                {"Atom": {"name": "status", "label": "S", "edm_type": "Edm.String",
                    "value_list": {"FieldValueList": {"list_id": LIST, "prefer_dialog": false}}}}]}],
        "relationships": [], "apps": [],
        "value_lists": [{"id": LIST, "name": "Status", "code_key": code_key, "values": [
            {"code": "open", "label": "Offen"}, {"code": "won", "label": "Gewonnen"}]}]
    }))
    .unwrap();
    ddic.apply_value_list_lookups().unwrap();
    ddic
}

fn resolved(code_key: bool) -> (String, FilterDefault) {
    let mut ddic = ddic(json!({"status": "won"}), code_key);
    ddic.validate_filter_defaults().unwrap();
    ddic.activate();
    let order = ddic.active_entity("Order").unwrap();
    ddic.resolve_filter_default(order, "status", &order.filter_defaults()["status"])
        .unwrap()
}

#[test]
fn list_code_becomes_the_key_of_the_entry() {
    let id = crate::value_list::entry_id(LIST, "won").to_string();
    assert_eq!(
        resolved(false),
        ("status_ID".into(), FilterDefault::Text(id))
    );
    assert_eq!(
        resolved(true),
        ("status_code".into(), FilterDefault::Text("won".into()))
    );
}

#[test]
fn values_must_match_the_field() {
    let check = |defaults| ddic(defaults, false).validate_filter_defaults();
    assert!(check(json!({"name": "x", "active": true, "status": "open"})).is_ok());
    let error = check(json!({"status": "Offen"})).unwrap_err();
    assert!(error.contains("open, won"), "{error}");
    assert!(check(json!({"active": "true"})).is_err());
    assert!(check(json!({"name": true})).is_err());
    assert!(check(json!({"fehlt": "x"})).is_err());
}
