use crate::data_dictionary::DataDictionary;
use crate::{EntitySpec, FieldSpec};

fn contact() -> EntitySpec {
    EntitySpec::new("Contact", "test", "Contacts")
        .field(FieldSpec::string("name", "Name", 80))
        .field(FieldSpec::string("city", "City", 80))
        .field(FieldSpec::atom("age", "Age", "Edm.Int32"))
}

fn validate(fields: &[&str]) -> Result<(), String> {
    let mut entity = contact();
    entity.set_search_fields(Some(fields.iter().map(|f| f.to_string()).collect()));
    let mut ddic = DataDictionary::empty();
    ddic.add_entity(entity);
    ddic.validate_search_fields()
}

#[test]
fn defaults_to_all_text_fields() {
    assert_eq!(contact().searchable_fields(), ["name", "city"]);
}

#[test]
fn explicit_list_restricts_and_empty_list_disables() {
    let mut entity = contact();
    entity.set_search_fields(Some(vec!["city".into()]));
    assert_eq!(entity.searchable_fields(), ["city"]);
    entity.set_search_fields(Some(vec![]));
    assert!(entity.searchable_fields().is_empty());
}

#[test]
fn missing_and_empty_list_survive_serialization() {
    for fields in [None, Some(vec![]), Some(vec!["city".to_string()])] {
        let mut entity = contact();
        entity.set_search_fields(fields.clone());
        let json = serde_json::to_value(&entity).unwrap();
        assert_eq!(json.get("search_fields").is_some(), fields.is_some());
        let read: EntitySpec = serde_json::from_value(json).unwrap();
        assert_eq!(read.search_fields, fields);
    }
}

#[test]
fn only_own_text_fields_are_accepted() {
    assert!(validate(&["name"]).is_ok());
    assert!(validate(&[]).is_ok());
    assert!(validate(&["age"]).unwrap_err().contains("Contact"));
    assert!(validate(&["gibts_nicht"]).is_err());
}
