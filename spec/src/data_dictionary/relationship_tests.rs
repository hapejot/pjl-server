use super::DataDictionary;
use crate::Relationship;

fn validate(relationship: Relationship) -> Result<(), String> {
    let mut ddic = DataDictionary::empty();
    ddic.relationships.push(relationship);
    ddic.validate_relationships()
}

#[test]
fn complete_relationship_is_accepted() {
    let relationship = Relationship::new("addresses", "test")
        .with_one("Account", "_Addresses")
        .with_many("Address", "account");
    assert!(validate(relationship).is_ok());
}

#[test]
fn missing_or_blank_names_are_reported_together() {
    let mut relationship = Relationship::new("addresses", "test")
        .with_one("Account", " ")
        .with_many("Address", "account");
    relationship.many_property = None;
    let error = validate(relationship).unwrap_err();
    for part in ["'addresses'", "one_field", "many_property"] {
        assert!(error.contains(part), "{error}");
    }
}
