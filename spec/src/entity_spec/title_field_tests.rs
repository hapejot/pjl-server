use crate::data_dictionary::DataDictionary;
use crate::{EntitySpec, FieldSpec};

fn invoice() -> EntitySpec {
    EntitySpec::new("Invoice", "test", "Invoices")
        .field(FieldSpec::string("number", "Number", 20))
        .field(FieldSpec::atom("amount", "Amount", "Edm.Int32"))
}

fn validate(title: &str) -> Result<(), String> {
    let mut entity = invoice();
    entity.set_title_field(Some(title.into()));
    let mut ddic = DataDictionary::empty();
    ddic.add_entity(entity);
    ddic.validate_title_fields()
}

#[test]
fn defaults_to_name_only_if_the_field_exists() {
    assert_eq!(invoice().title_field(), None);
    let mut entity = invoice().field(FieldSpec::string("name", "Name", 80));
    assert_eq!(entity.title_field(), Some("name"));
    entity.set_title_field(Some("number".into()));
    assert_eq!(entity.title_field(), Some("number"));
}

#[test]
fn only_own_text_fields_are_accepted() {
    assert!(validate("number").is_ok());
    assert!(validate("amount").unwrap_err().contains("Invoice"));
    assert!(validate("gibts_nicht").is_err());
}

#[test]
fn missing_title_field_is_not_serialized() {
    let mut entity = invoice();
    let json = serde_json::to_value(&entity).unwrap();
    assert!(json.get("title_field").is_none());
    entity.set_title_field(Some("number".into()));
    let read: EntitySpec = serde_json::from_value(serde_json::to_value(&entity).unwrap()).unwrap();
    assert_eq!(read.title_field(), Some("number"));
}
