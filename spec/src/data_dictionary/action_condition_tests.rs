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
