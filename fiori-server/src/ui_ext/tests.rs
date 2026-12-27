use super::*;
use serde_json::json;

fn ddic_with_video() -> DataDictionary {
    let video: spec::EntitySpec = serde_json::from_value(json!({
        "name": "Video",
        "package": "video",
        "type_name_plural": "Videos",
        "fields": [
            {"Atom": {"name": "title", "label": "Titel", "edm_type": "Edm.String"}},
            {"Atom": {"name": "duration_seconds", "label": "Dauer", "edm_type": "Edm.Int32",
                      "ui": {"format": "duration"}}},
            {"Atom": {"name": "file_size", "label": "Groesse", "edm_type": "Edm.Int64",
                      "ui": {"format": "bytes"}}},
            {"Atom": {"name": "secret", "label": "Geheim", "edm_type": "Edm.String"}}
        ],
        "ui": {"hidden_fields": ["secret"]}
    }))
    .unwrap();
    let mut ddic = DataDictionary::empty();
    ddic.add_entity(video);
    ddic
}

#[test]
fn formatted_fields_become_list_columns_and_hide_raw_columns() {
    let ext = UiExtension::new(&ddic_with_video(), None);
    let cols = ext.list_columns("Video").expect("Spalten");
    assert_eq!(
        cols["Fmtduration_seconds"]["template"],
        "fiori.ext.fragment.duration_seconds__duration"
    );
    assert_eq!(
        cols["Fmtfile_size"]["template"],
        "fiori.ext.fragment.file_size__bytes"
    );
    assert_eq!(cols["DataField::duration_seconds"]["visible"], false);
    assert!(ext.list_columns("Other").is_none());
}

#[test]
fn object_page_section_lists_formatted_fields() {
    let ext = UiExtension::new(&ddic_with_video(), None);
    let page = ext.object_page_content("Video").expect("Abschnitt");
    assert_eq!(
        page["body"]["sections"]["FormattedFields"]["template"],
        "fiori.ext.fragment.Formatted__Video"
    );
    let fields = ext.formatted.get("Video").unwrap();
    let xml = section_fragment(fields);
    assert!(xml.contains("formatter: 'fiori.ext.Format.duration'"));
    assert!(xml.contains("formatter: 'fiori.ext.Format.bytes'"));
    assert!(xml.contains("<Label text=\"Dauer\"/>"));
}

#[test]
fn hidden_fields_come_from_entity_ui_block() {
    let ext = UiExtension::new(&ddic_with_video(), None);
    let hidden = ext.hidden_fields("Video");
    assert!(hidden.contains(&"secret".to_string()));
    assert!(hidden.contains(&"duration_seconds".to_string()));
    assert!(hidden.contains(&"file_size".to_string()));
    assert!(!hidden.contains(&"title".to_string()));
    assert!(ext.hidden_fields("Other").is_empty());
}

#[test]
fn field_fragment_is_built_from_ddic_only() {
    let ext = UiExtension::new(&ddic_with_video(), None);
    let all: Vec<&FormattedField> = ext.formatted.values().flatten().collect();
    let hit = all
        .iter()
        .find(|f| field_fragment_name(&f.field, f.format) == "file_size__bytes");
    assert!(hit.is_some());
    assert!(!is_safe_name("../etc/passwd"));
    assert!(is_safe_name("file_size__bytes"));
}

#[tokio::test]
async fn facet_search_becomes_a_tab_with_generated_fragment() {
    let ddic: DataDictionary = serde_json::from_value(json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Contact", "package": "test", "type_name_plural": "Contacts",
             "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}],
             "ui": {"facet_search": [
                {"key": "Topics", "label": "Themen", "via": "_Links", "to": "topic", "image": "/bild/{ID}"},
                {"key": "Plain", "label": "Ohne Bild", "via": "_Links", "to": "topic"}]}},
            {"name": "Topic", "package": "test", "type_name_plural": "Topics",
             "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}]},
            {"name": "Link", "package": "test", "type_name_plural": "Links", "fields": []}
        ],
        "relationships": [
            {"name": "a", "package": "test", "one": "Contact", "one_field": "_Links",
             "many": "Link", "many_property": "person", "owned": true},
            {"name": "b", "package": "test", "one": "Topic", "one_field": "_Links",
             "many": "Link", "many_property": "topic"}
        ],
        "apps": [{"name": "contacts", "title": "Kontakte", "main_entity": "Contact", "package": {"name": "test"},
                  "ui": {"controller_extensions": [
                    {"target": "sap.fe.templates.ListReport.ListReportController", "controller": "Own"}]}}]
    }))
    .unwrap();
    let ext = UiExtension::new(&ddic, None);

    let views = ext.list_views("Contact");
    assert_eq!(views[0]["key"], "Topics");
    assert_eq!(
        views[0]["template"],
        "fiori.ext.fragment.FacetSearch__Contact__Topics"
    );
    assert!(ext.list_views("Topic").is_empty());
    assert!(ext.ui5_modules().contains(&"fiori/ext/FacetSearch".into()));

    // Eigene Erweiterung der App und Facettensuche an derselben Seite.
    let extensions: Vec<Arc<dyn Extension>> = vec![Arc::new(ext)];
    let manifest = crate::extension::controller_extensions_manifest(&extensions);
    assert_eq!(
        manifest["extensions"]["sap.ui.controllerExtensions"],
        json!({"sap.fe.templates.ListReport.ListReportController":
            {"controllerNames": ["contacts.ext.Own", "fiori.ext.FacetSearchController"]}})
    );

    let plans = ddic.facet_searches().unwrap();
    let xml = facet_fragment(&plans[0]);
    assert!(xml.contains("{facetsearch>/Contact__Topics}"));
    assert!(xml.contains("<Image "));
    assert!(!facet_fragment(&plans[1]).contains("<Image "));
    assert!(!xml.contains("__ID__") && !xml.contains("__IMAGE__"));
    let config = facet_config_js(&plans);
    assert!(config.contains(r#""Contact__Topics":{"#) && config.contains(r#""linkSet":"LinkSet""#));
}
