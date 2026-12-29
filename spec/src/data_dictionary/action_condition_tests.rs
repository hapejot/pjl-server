use super::DataDictionary;
use serde_json::{Value, json};

fn validate(field: &str, equals: Value) -> Result<(), String> {
    let ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [{"name": "Video", "package": "test", "type_name_plural": "Videos",
            "fields": [
                {"Atom": {"name": "status", "label": "Status", "edm_type": "Edm.String"}},
                {"Atom": {"name": "streamable", "label": "Streamable", "edm_type": "Edm.Boolean"}},
                {"Atom": {"name": "width", "label": "Width", "edm_type": "Edm.Int32"}}
            ],
            "actions": [{"name": "convert", "label": "Convert",
                "available_if": {"field": field, "equals": equals}}]}],
        "relationships": [], "apps": []
    }))
    .unwrap();
    ddic.validate_action_conditions()
}

#[test]
fn condition_needs_an_own_field_and_a_value_of_its_type() {
    assert!(validate("streamable", json!(false)).is_ok());
    assert!(validate("status", json!("new")).is_ok());

    assert!(validate("streamable", json!("false")).is_err());
    assert!(validate("status", json!(null)).is_err());
    assert!(validate("width", json!(1)).is_err());
    let error = validate("missing", json!(true)).unwrap_err();
    assert!(
        error.contains("Video.convert") && error.contains("missing"),
        "{error}"
    );
}

const LIST: &str = "1f057ed4-cc46-48f4-87ef-f005e060063b";

fn resolve(condition: Value, code_key: bool) -> Result<super::ResolvedCondition, String> {
    let mut ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [{"name": "Task", "package": "test", "type_name_plural": "Tasks",
            "fields": [
                {"Atom": {"name": "active", "label": "Aktiv", "edm_type": "Edm.Boolean"}},
                {"Atom": {"name": "width", "label": "Breite", "edm_type": "Edm.Int32"}},
                {"Atom": {"name": "status", "label": "Status", "edm_type": "Edm.String",
                    "value_list": {"FieldValueList": {"list_id": LIST, "prefer_dialog": false}}}}],
            "actions": [{"name": "start", "label": "Starten", "available_if": condition}]}],
        "relationships": [], "apps": [],
        "value_lists": [{"id": LIST, "name": "TaskStatus", "code_key": code_key, "values": [
            {"code": "open", "label": "Offen"}, {"code": "done", "label": "Erledigt"}]}]
    }))
    .unwrap();
    ddic.apply_value_list_lookups().unwrap();
    ddic.validate_action_conditions()?;
    ddic.activate();
    let task = ddic.active_entity("Task").unwrap();
    let condition = task.actions()[0].available_if.as_ref().unwrap();
    ddic.resolve_action_condition(task, condition)
}

#[test]
fn list_codes_become_the_keys_of_the_entries() {
    let condition = json!({"field": "status", "in": ["open", null]});
    let resolved = resolve(condition.clone(), false).unwrap();
    let id = crate::value_list::entry_id(LIST, "open").to_string();
    assert_eq!(resolved.column, "status_ID");
    assert_eq!(resolved.label, "Status");
    assert_eq!(
        resolved.values,
        [
            (json!(id), "Offen".to_string()),
            (Value::Null, "leer".to_string())
        ]
    );

    let resolved = resolve(condition, true).unwrap();
    assert_eq!(resolved.column, "status_code");
    assert_eq!(resolved.values[0].0, "open");
}

#[test]
fn condition_needs_exactly_one_usable_list_of_values() {
    let check = |condition| resolve(condition, false);
    assert!(check(json!({"field": "status", "equals": "done"})).is_ok());
    assert!(check(json!({"field": "active", "in": [false, null]})).is_ok());

    let error = check(json!({"field": "status", "in": ["open", "Erledigt"]})).unwrap_err();
    assert!(error.contains("open, done"), "{error}");
    assert!(check(json!({"field": "status"})).is_err());
    assert!(check(json!({"field": "status", "in": []})).is_err());
    assert!(check(json!({"field": "status", "equals": "open", "in": ["done"]})).is_err());
    assert!(check(json!({"field": "active", "in": [true, "x"]})).is_err());
    assert!(check(json!({"field": "width", "in": [null]})).is_err());
    assert!(check(json!({"field": "missing", "in": [null]})).is_err());
}
