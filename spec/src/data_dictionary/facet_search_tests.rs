use super::DataDictionary;
use serde_json::{Value, json};

/// Kontakte mit Themen; `change` veraendert die Suche.
fn plans(change: impl FnOnce(&mut Value)) -> Result<Value, String> {
    let text =
        |name: &str| json!({"Atom": {"name": name, "label": name, "edm_type": "Edm.String"}});
    let mut search = json!({
        "key": "Topics", "label": "Themen", "via": "_Links", "to": "topic",
        "filter": [{"field": "deleted", "value": null}, {"field": "name", "op": "ne", "value": "O'X"}],
        "facet_filter": [{"field": "visible", "op": "ne", "value": false}],
        "fields": ["seconds"], "image": "/proxy/Contact/photo/{ID}"
    });
    change(&mut search);
    let ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Contact", "package": "test", "type_name_plural": "Contacts",
             "fields": [text("name"), text("deleted"),
                {"Atom": {"name": "seconds", "label": "S", "edm_type": "Edm.Int32", "ui": {"format": "duration"}}}],
             "ui": {"list_templates": [{"key": "Map", "label": "Karte", "fragment": "Map"}],
                    "facet_search": [search]}},
            {"name": "Topic", "package": "test", "type_name_plural": "Topics", "primary_key": "code",
             "draft_enabled": false,
             "fields": [text("code"), text("name"),
                {"Atom": {"name": "visible", "label": "V", "edm_type": "Edm.Boolean"}}]},
            {"name": "Link", "package": "test", "type_name_plural": "Links", "fields": [text("name")]}
        ],
        "relationships": [
            {"name": "a", "package": "test", "one": "Contact", "one_field": "_Links",
             "many": "Link", "many_property": "person", "owned": true},
            {"name": "b", "package": "test", "one": "Topic", "one_field": "_Links",
             "many": "Link", "many_property": "topic"}
        ],
        "apps": []
    }))
    .map_err(|e| e.to_string())?;
    ddic.facet_searches()
        .map(|plans| serde_json::to_value(plans).unwrap())
}

#[test]
fn search_is_resolved_to_sets_columns_and_filters() {
    let plans = plans(|_| {}).unwrap();
    let expected = json!({
        "entity": "Contact", "key": "Topics", "label": "Themen",
        "set": "ContactSet", "idField": "ID", "title": "name", "idText": false, "draft": true,
        "via": "_Links", "linkSet": "LinkSet", "linkDraft": true,
        "back": "person", "backId": "person_ID", "to": "topic", "toId": "topic_ID", "toTitle": "name", "toText": true,
        "filter": ["deleted eq null", "(name ne 'O''X' or name eq null)"],
        "linkFilter": ["person/deleted eq null", "(person/name ne 'O''X' or person/name eq null)",
                       "(topic/visible ne false or topic/visible eq null)"],
        "fields": [{"name": "seconds", "format": "duration"}],
        "image": "/proxy/Contact/photo/{ID}"
    });
    assert_eq!(plans, json!([expected]));
}

#[test]
fn invalid_searches_are_rejected() {
    for (field, value, message) in [
        ("key", json!("a b"), "Buchstaben"),
        ("key", json!("Map"), "doppelt"),
        ("via", json!("person"), "Sammelnavigation"),
        ("to", json!("_Links"), "einwertige"),
        ("fields", json!(["fehlt"]), "'fehlt'"),
        (
            "filter",
            json!([{"field": "fehlt", "value": null}]),
            "'fehlt'",
        ),
        (
            "filter",
            json!([{"field": "name", "value": 1}]),
            "passt nicht",
        ),
        ("image", json!("//example.org/{ID}"), "Server"),
        ("image", json!("https://example.org/{ID}"), "Server"),
        ("image", json!("/bild"), "{ID}"),
        ("unbekannt", json!(1), "unknown field"),
    ] {
        let error = plans(|search| search[field] = value.clone()).unwrap_err();
        assert!(error.contains(message), "{field} {value}: {error}");
    }
}
