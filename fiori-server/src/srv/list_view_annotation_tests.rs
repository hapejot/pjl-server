use super::*;
use spec::{AtomValueList, FieldSpec, ListView, Relationship, ValueEntry, ValueList};

fn atom(name: &str) -> FieldSpec {
    FieldSpec::Atom {
        name: name.into(),
        label: name.into(),
        edm_type: "Edm.String".into(),
        package: None,
        max_length: None,
        precision: None,
        scale: None,
        computed: false,
        immutable: false,
        value_list: None,
        unit_scale_field: None,
        code_list: None,
        link: false,
        multiline: false,
        side_effects: Vec::new(),
        ui: None,
    }
}

#[test]
fn link_atoms_become_clickable_fields() {
    let mut e = active_video(vec![ListView::new("default", &["title"])]);
    e.update_fields(|f| {
        if let FieldSpec::Atom { name, link, .. } = f {
            if name == "title" {
                *link = true;
            }
        }
    });
    let fg = serde_json::to_string(&field_group(
        &DataDictionary::new(),
        "Main",
        &e,
        None,
        &[],
        &[],
    ))
    .unwrap();
    assert!(
        fg.contains("UI.DataFieldWithUrl"),
        "link-Atom wird DataFieldWithUrl"
    );
    let anns = line_item_annotations(&DataDictionary::new(), &e, &[]);
    let li = serde_json::to_string(&anns[0]).unwrap();
    assert!(li.contains("UI.DataFieldWithUrl"));
    assert!(
        !serde_json::to_string(&field_group(
            &DataDictionary::new(),
            "Main",
            &active_video(vec![]),
            None,
            &[],
            &[]
        ))
        .unwrap()
        .contains("DataFieldWithUrl")
    );
}

#[test]
fn header_info_uses_display_names_and_title_field() {
    let mut e = active_video(vec![]);
    e.set_type_name(Some("Film".into()));
    e.set_title_field(Some("title".into()));
    let anns = Annotations::from_entity(&DataDictionary::new(), &e, &[], &[]);
    let main = anns.iter().find(|a| a.target == "Service.Video").unwrap();
    let header = main
        .annotations
        .iter()
        .find(|a| a.term == "UI.HeaderInfo")
        .unwrap();
    let header = serde_json::to_string(header).unwrap();
    assert!(header.contains("\"Film\""), "{header}");
    assert!(header.contains("\"Videos\""), "{header}");
    assert!(header.contains("\"title\""), "{header}");
    assert!(!header.contains("\"name\""), "{header}");
}

/// Rechnung mit `customer`; `title` ist das Titelfeld des Kunden.
fn invoice_ddic(customer: serde_json::Value) -> DataDictionary {
    let text = |name: &str| serde_json::json!({"Atom": {"name": name, "label": name, "edm_type": "Edm.String"}});
    let mut ddic: DataDictionary = serde_json::from_value(serde_json::json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Invoice", "package": "test", "type_name_plural": "Invoices",
             "title_field": "number", "fields": [text("name"), text("number")],
             "list_views": [{"name": "default", "columns": [
                {"field": "number", "width": "10rem"}, {"field": "customer", "width": "20rem"}]}]},
            customer
        ],
        "relationships": [{"name": "ic", "package": "test", "one": "Customer",
            "one_field": "_Invoices", "many": "Invoice", "many_property": "customer"}],
        "apps": [{"name": "invoices", "title": "Invoices", "main_entity": "Invoice",
                  "package": {"name": "test"}}]
    }))
    .unwrap();
    ddic.validate_title_fields().unwrap();
    ddic.activate();
    ddic
}

fn invoice_annotations(ddic: &DataDictionary) -> String {
    let invoice = ddic.active_entity("Invoice").unwrap();
    serde_json::to_string(&Annotations::from_entity(
        ddic,
        invoice,
        &[],
        &["Invoice".to_string()],
    ))
    .unwrap()
}

#[test]
fn title_field_replaces_name_in_texts_value_help_and_links() {
    let ddic = invoice_ddic(serde_json::json!({
        "name": "Customer", "package": "test", "type_name_plural": "Customers",
        "title_field": "company",
        "fields": [{"Atom": {"name": "company", "label": "Firma", "edm_type": "Edm.String"}}]
    }));
    let json = invoice_annotations(&ddic);
    assert!(json.contains("\"customer/company\""), "{json}");
    assert!(json.contains("\"company\""), "Wertehilfe: {json}");
    assert!(!json.contains("customer/name"), "{json}");
    let widths = list_column_widths(&ddic, "Invoice").unwrap().to_string();
    assert!(
        widths.contains("DataFieldWithIntentBasedNavigation::number::Invoice::Detail"),
        "{widths}"
    );
    assert!(widths.contains("DataField::customer::company"), "{widths}");
}

#[test]
fn lookup_target_without_title_shows_the_key() {
    let ddic = invoice_ddic(serde_json::json!({
        "name": "Customer", "package": "test", "type_name_plural": "Customers",
        "fields": [{"Atom": {"name": "company", "label": "Firma", "edm_type": "Edm.String"}}]
    }));
    let json = invoice_annotations(&ddic);
    assert!(!json.contains("customer/"), "{json}");
    let widths = list_column_widths(&ddic, "Invoice").unwrap().to_string();
    assert!(widths.contains("DataField::customer_ID"), "{widths}");
}

#[test]
fn configured_data_points_become_read_only_header_facets() {
    let mut e = active_video(vec![]);
    e.set_data_points(vec!["title".into()]);
    let anns = Annotations::from_entity(&DataDictionary::new(), &e, &[], &[]);
    let main = anns.iter().find(|a| a.target == "Service.Video").unwrap();

    let data_point = main
        .annotations
        .iter()
        .find(|a| a.term == "UI.DataPoint")
        .unwrap();
    assert_eq!(data_point.qualifier.as_deref(), Some("title"));
    assert_eq!(
        data_point.record.as_ref().unwrap().property_values[0]
            .path
            .as_deref(),
        Some("title")
    );
    assert_eq!(
        data_point.record.as_ref().unwrap().property_values[1]
            .string
            .as_deref(),
        Some("{@i18n>Video.title}")
    );
    let header_facets = main
        .annotations
        .iter()
        .find(|a| a.term == "UI.HeaderFacets")
        .unwrap();
    assert_eq!(
        header_facets.collection.as_ref().unwrap().records[0].property_values[1]
            .annotation_path
            .as_deref(),
        Some("@UI.DataPoint#title")
    );
}

#[test]
fn value_list_data_point_uses_the_text_annotated_foreign_key() {
    let list_id = "79714635-4b3e-51a6-be78-dc009beb5f3c";
    let mut ddic = DataDictionary::empty();
    ddic.add_package(spec::package::Package::new("core"));
    ddic.add_value_list(ValueList::new(
        list_id,
        "VideoStatus",
        vec![ValueEntry::new("open", "Open", 1)],
    ));
    let mut video = spec::EntitySpec::new("Video", "core", "Videos")
        .field(atom("name"))
        .field(
            FieldSpec::atom("status", "Status", "Edm.String").with_value_list(
                AtomValueList::FieldValueList {
                    list_id: list_id.into(),
                    prefer_dialog: false,
                },
            ),
        );
    video.set_data_points(vec!["status".into()]);
    ddic.add_entity(video);
    ddic.apply_value_list_lookups().unwrap();
    ddic.activate();
    let entity = ddic.active_entity("Video").unwrap();
    let anns = Annotations::from_entity(&ddic, entity, &[], &[]);
    let data_point = anns[0]
        .annotations
        .iter()
        .find(|a| a.term == "UI.DataPoint")
        .unwrap();
    assert_eq!(
        data_point.record.as_ref().unwrap().property_values[0]
            .path
            .as_deref(),
        Some("status_ID")
    );
    let status_text = anns
        .iter()
        .find(|a| a.target == "Service.Video/status_ID")
        .unwrap();
    assert_eq!(
        status_text
            .annotations
            .iter()
            .find(|a| a.term == "Common.Text")
            .unwrap()
            .path
            .as_deref(),
        Some("status/name")
    );
}

fn active_video(views: Vec<ListView>) -> spec::EntitySpec {
    let mut ddic = spec::data_dictionary::DataDictionary::empty();
    ddic.add_package(spec::package::Package::new("core"));
    ddic.add_entity(spec::EntitySpec::new("Agent", "core", "Agents").field(atom("name")));
    let mut video = spec::EntitySpec::new("Video", "core", "Videos")
        .field(atom("name"))
        .field(atom("title"));
    for v in views {
        video = video.list_view(v);
    }
    ddic.add_entity(video);
    ddic.add_relationship(
        Relationship::new("videos_agent_id", "core")
            .with_one("Agent", "_Videos")
            .with_many("Video", "agent"),
    );
    ddic.validate_list_views().expect("valid list views");
    ddic.activate();
    ddic.active_entity("Video").unwrap().clone()
}

fn find<'a>(anns: &'a [Annotation], term: &str, qualifier: Option<&str>) -> &'a Annotation {
    anns.iter()
        .find(|a| a.term == term && a.qualifier.as_deref() == qualifier)
        .unwrap_or_else(|| panic!("{term} qualifier={qualifier:?} fehlt"))
}

fn datafield_paths(a: &Annotation) -> Vec<String> {
    a.collection
        .as_ref()
        .unwrap()
        .records
        .iter()
        .map(|r| {
            r.property_values
                .iter()
                .find(|p| p.property == "Value")
                .and_then(|p| p.path.clone())
                .unwrap()
        })
        .collect()
}

#[test]
fn selection_fields_become_ui_selection_fields() {
    let mut e = active_video(vec![]);
    e.set_selection_fields(vec!["title".into(), "name".into()]);
    let anns = Annotations::from_entity(&DataDictionary::new(), &e, &[], &[]);
    let main = anns.iter().find(|a| a.target == "Service.Video").unwrap();
    let sel = main
        .annotations
        .iter()
        .find(|a| a.term == "UI.SelectionFields")
        .expect("UI.SelectionFields fehlt");
    assert_eq!(
        datafield_paths_of_property_paths(sel),
        vec!["title", "name"]
    );
}

fn datafield_paths_of_property_paths(a: &Annotation) -> Vec<String> {
    a.collection.as_ref().unwrap().property_paths.clone()
}

#[test]
fn filter_defaults_become_property_annotations() {
    let mut e = active_video(vec![]);
    e.set_filter_default("name", spec::FilterDefault::Text("Demo".into()));
    e.set_filter_default("title", spec::FilterDefault::Flag(true));
    let anns = Annotations::from_entity(&DataDictionary::new(), &e, &[], &[]);
    let on = |target: &str| {
        anns.iter()
            .filter(|a| a.target == target)
            .flat_map(|a| a.annotations.iter())
            .find(|a| a.term == "Common.FilterDefaultValue")
            .expect("FilterDefaultValue fehlt")
    };
    assert_eq!(on("Service.Video/name").string.as_deref(), Some("Demo"));
    assert_eq!(on("Service.Video/title").bool_, Some(true));
}

#[test]
fn general_facet_with_fields_restricts_the_main_group() {
    let mut e = active_video(vec![]);
    e.add_facet(spec::FacetSpec::new(
        "General",
        None,
        None,
        vec!["name".into()],
    ));
    let (_, groups) = object_page_sections(&DataDictionary::new(), &e, &[], &[]);
    let main = serde_json::to_string(&groups[0]).unwrap();
    assert!(main.contains("\"name\""));
    assert!(!main.contains("\"title\""));
}

#[test]
fn default_facet_collects_unmentioned_fields() {
    let mut e = active_video(vec![]);
    e.add_facet(spec::FacetSpec::new(
        "General",
        None,
        None,
        vec!["name".into()],
    ));
    e.add_facet(spec::FacetSpec::new(
        "Default",
        None,
        Some("Weitere".into()),
        vec![],
    ));
    let (records, groups) = object_page_sections(&DataDictionary::new(), &e, &[], &[]);
    let rest = groups
        .iter()
        .find(|g| g.qualifier.as_deref() == Some("Default"))
        .unwrap();
    let rest = serde_json::to_string(rest).unwrap();
    assert!(rest.contains("\"title\""));
    assert!(
        !rest.contains("\"name\""),
        "genannte Felder stehen nicht in Default"
    );
    let default_ref = serde_json::to_string(&records).unwrap();
    assert!(default_ref.contains("Weitere"));
}

#[test]
fn custom_facet_gets_its_own_field_group() {
    let mut e = active_video(vec![]);
    e.add_facet(spec::FacetSpec::new(
        "Meta",
        None,
        Some("Meta".into()),
        vec!["title".into()],
    ));
    let (_, groups) = object_page_sections(&DataDictionary::new(), &e, &[], &[]);
    let meta = groups
        .iter()
        .find(|g| g.qualifier.as_deref() == Some("Meta"))
        .unwrap();
    assert!(serde_json::to_string(meta).unwrap().contains("\"title\""));
    // Ohne General-Konfiguration bleibt der Hauptabschnitt mit allen Feldern erhalten.
    let main = groups
        .iter()
        .find(|g| g.qualifier.as_deref() == Some("Main"))
        .unwrap();
    assert!(serde_json::to_string(main).unwrap().contains("\"name\""));
}

#[test]
fn without_views_line_item_shows_name_only() {
    let e = active_video(vec![]);
    let anns = line_item_annotations(&DataDictionary::new(), &e, &[]);
    assert_eq!(anns.len(), 1);
    assert_eq!(anns[0].qualifier, None);
    assert_eq!(datafield_paths(&anns[0]), vec!["name"]);
}

#[test]
fn without_name_field_uses_first_displayable_field() {
    let entity = EntitySpec::new("ListColumn", "core", "List Columns")
        .field(FieldSpec::atom("field", "Field", "Edm.String"))
        .field(FieldSpec::atom("order", "Position", "Edm.Int64"));
    let annotations = line_item_annotations(&DataDictionary::new(), &entity, &[]);
    assert_eq!(datafield_paths(&annotations[0]), vec!["field"]);
}

#[test]
fn column_priority_becomes_importance_and_width_goes_to_config() {
    use spec::{ListColumn, Priority};
    let e = active_video(vec![ListView::with_columns(
        "default",
        vec![
            ListColumn::new("name")
                .with_width("20%")
                .with_priority(Priority::High),
            ListColumn::new("title"),
        ],
    )]);
    let anns = line_item_annotations(&DataDictionary::new(), &e, &[]);
    let default = find(&anns, "UI.LineItem", None);
    let records = &default.collection.as_ref().unwrap().records;
    assert_eq!(
        records[0].annotations[0].term, "UI.Importance",
        "Prioritaet am Datenfeld"
    );
    assert_eq!(
        records[0].annotations[0].enum_member.as_deref(),
        Some("UI.ImportanceType/High")
    );
    assert!(records[1].annotations.is_empty());

    let mut ddic = spec::data_dictionary::DataDictionary::empty();
    ddic.add_package(spec::package::Package::new("core"));
    ddic.add_entity(e);
    ddic.activate();
    let widths = list_column_widths(&ddic, "Video").expect("Breiten");
    assert_eq!(
        widths["@com.sap.vocabularies.UI.v1.LineItem"]["columns"]["DataField::name"]["width"],
        "20%"
    );
    assert!(
        widths["@com.sap.vocabularies.UI.v1.LineItem"]["columns"]
            .get("DataField::title")
            .is_none()
    );
}

/// Zeigt ein Pfad auf eine Verknuepfung, steht dort deren Titel; gefiltert wird ueber den
/// Fremdschluessel.
#[test]
fn path_to_a_lookup_shows_its_title_and_filters_by_key() {
    let mut ddic = spec::data_dictionary::DataDictionary::empty();
    ddic.add_package(spec::package::Package::new("core"));
    ddic.add_entity(EntitySpec::new("Country", "core", "Countries").field(atom("name")));
    ddic.add_entity(EntitySpec::new("Agent", "core", "Agents").field(atom("city")));
    let mut video = EntitySpec::new("Video", "core", "Videos")
        .field(atom("name"))
        .list_view(ListView::with_columns(
            "default",
            vec![
                spec::ListColumn::new("agent/country").with_width("9em"),
                spec::ListColumn::new("agent/city"),
            ],
        ));
    video.set_selection_fields(vec!["agent/country".into(), "agent/city".into()]);
    ddic.add_entity(video);
    for (name, one, one_field, many, many_field) in [
        ("a", "Agent", "_Videos", "Video", "agent"),
        ("c", "Country", "_Agents", "Agent", "country"),
    ] {
        ddic.add_relationship(
            Relationship::new(name, "core")
                .with_one(one, one_field)
                .with_many(many, many_field),
        );
    }
    ddic.validate_list_views().expect("Ansichten");
    ddic.validate_filter_paths().expect("Filter");
    ddic.activate();
    let video = ddic.active_entity("Video").unwrap();
    let anns = line_item_annotations(&ddic, video, &[]);
    let line_item = find(&anns, "UI.LineItem", None);
    assert_eq!(
        datafield_paths(line_item),
        vec!["agent/country/name", "agent/city"]
    );
    let json = serde_json::to_string(line_item).unwrap();
    assert!(json.contains("{@i18n>Agent.country}"), "{json}");
    let widths = list_column_widths(&ddic, "Video").unwrap().to_string();
    assert!(
        widths.contains("DataField::agent::country::name"),
        "{widths}"
    );
    let anns = Annotations::from_entity(&ddic, video, &[], &[]);
    let json = serde_json::to_string(&anns).unwrap();
    assert!(json.contains("\"agent/country_ID\""), "{json}");
}

/// Fiori laesst in Spaltenschluesseln keinen `/` zu und bricht sonst die ganze Liste ab.
#[test]
fn width_of_a_path_column_uses_a_valid_key() {
    let e = active_video(vec![]).list_view(ListView::with_columns(
        "default",
        vec![spec::ListColumn::new("agent/city").with_width("10em")],
    ));
    let mut ddic = spec::data_dictionary::DataDictionary::empty();
    ddic.add_package(spec::package::Package::new("core"));
    ddic.add_entity(e);
    ddic.activate();
    let widths = list_column_widths(&ddic, "Video").expect("Breiten");
    assert_eq!(
        widths["@com.sap.vocabularies.UI.v1.LineItem"]["columns"]["DataField::agent::city"]["width"],
        "10em"
    );
}

#[test]
fn default_and_named_views_get_qualifiers_and_navigation_paths() {
    let e = active_video(vec![
        ListView::new("default", &["name", "agent", "title"]),
        ListView::new("review", &["title"]),
    ]);
    let anns = line_item_annotations(&DataDictionary::new(), &e, &[]);

    let default = find(&anns, "UI.LineItem", None);
    assert_eq!(
        datafield_paths(default),
        vec!["name", "agent/name", "title"]
    );

    let review = find(&anns, "UI.LineItem", Some("review"));
    assert_eq!(datafield_paths(review), vec!["title"]);

    let pv_default = find(&anns, "UI.PresentationVariant", None);
    let vis = pv_default
        .record
        .as_ref()
        .unwrap()
        .property_values
        .iter()
        .find(|p| p.property == "Visualizations")
        .unwrap()
        .collection
        .as_ref()
        .unwrap();
    assert_eq!(vis.annotation_paths, vec!["@UI.LineItem"]);

    let pv_review = find(&anns, "UI.PresentationVariant", Some("review"));
    let vis = pv_review
        .record
        .as_ref()
        .unwrap()
        .property_values
        .iter()
        .find(|p| p.property == "Visualizations")
        .unwrap()
        .collection
        .as_ref()
        .unwrap();
    assert_eq!(vis.annotation_paths, vec!["@UI.LineItem#review"]);
}

#[test]
fn views_settings_only_with_more_than_one_view() {
    let single = active_video(vec![ListView::new("default", &["name"])]);
    assert!(crate::flp::list_views_settings(&single, &[]).is_empty());

    let multi = active_video(vec![
        ListView::new("review", &["title"]),
        ListView::new("default", &["name"]),
    ]);
    let settings = crate::flp::list_views_settings(&multi, &[]);
    let paths = settings["views"]["paths"].as_array().unwrap();
    assert_eq!(paths[0]["key"], "default");
    assert_eq!(
        paths[1]["annotationPath"],
        "com.sap.vocabularies.UI.v1.PresentationVariant#review"
    );
}

#[test]
fn designer_relation_page_starts_with_both_entities_and_shows_every_field() {
    let mut ddic = DataDictionary::new();
    ddic.activate();
    let relation = ddic.active_entity("Relation").unwrap();
    let fields = relation.facet("General").unwrap().fields();
    assert_eq!(fields[..2], ["one", "many"]);
    // Eine feste Liste blendet nicht genannte Felder aus.
    for field in relation.fields() {
        assert!(
            fields.iter().any(|name| name == field.name()),
            "{} fehlt",
            field.name()
        );
    }
}

#[test]
fn designer_filter_default_offers_values_of_the_fields_list() {
    let mut ddic = DataDictionary::new();
    ddic.activate();
    let entity = ddic.active_entity("EntityListField").unwrap();
    let value_help = |field: &str| {
        let annotations =
            Annotations::from_field(&ddic, entity.name(), entity.field_by_name(field).unwrap());
        serde_json::to_string(&annotations).unwrap()
    };
    let value = value_help("filter_default");
    assert!(value.contains("ValueSet"), "{value}");
    assert!(value.contains("\"value_list\""), "{value}");
    assert!(value.contains("list_name"), "{value}");
}

/// Jede Feldauswahl im Designer verweist auf Properties, die es wirklich gibt.
#[test]
fn designer_member_value_helps_use_existing_properties() {
    let mut ddic = DataDictionary::new();
    ddic.activate();
    let members = ddic.active_entity("EntityMember").unwrap();
    let mut count = 0;
    for entity in ddic.active_entities() {
        for field in entity.fields() {
            let FieldSpec::Atom {
                name,
                value_list:
                    Some(AtomValueList::EntityRef {
                        entity_set,
                        filters,
                        constant_filters,
                        prefer_dialog,
                        ..
                    }),
                ..
            } = field
            else {
                continue;
            };
            if entity_set != "EntityMemberSet" {
                continue;
            }
            count += 1;
            assert_eq!(constant_filters.len(), 1);
            // Der Dialog zeigt seine Filter an: keine GUIDs.
            if *prefer_dialog {
                assert!(
                    filters
                        .iter()
                        .all(|f| !f.target_property().ends_with("_ID"))
                );
            }
            for filter in filters {
                assert!(members.field_by_name(filter.target_property()).is_some());
                let local = filter.local_property();
                let exists = local == "ID"
                    || entity.field_by_name(local).is_some()
                    || entity.fields().any(|f| {
                        f.lookup_entity()
                            .is_some_and(|target| ddic.fk_column(target, f.name()) == local)
                    });
                assert!(exists, "{}.{name}: {local} fehlt", entity.name());
            }
        }
    }
    assert_eq!(count, 15);
}

/// Kunde mit Rechnungen; `columns` ist die Standardansicht der Rechnung, `facet` die
/// Einstellung des Abschnitts am Kunden.
fn related_ddic(columns: serde_json::Value, facet: serde_json::Value) -> DataDictionary {
    let text = |name: &str| serde_json::json!({"Atom": {"name": name, "label": name, "edm_type": "Edm.String"}});
    let relation = |name: &str, one: &str, back: &str| {
        serde_json::json!({"name": name, "package": "test", "one": one,
            "one_field": "_Invoices", "many": "Invoice", "many_property": back})
    };
    let mut ddic: DataDictionary = serde_json::from_value(serde_json::json!({
        "packages": [{"name": "test"}],
        "entities": [
            {"name": "Invoice", "package": "test", "type_name_plural": "Invoices",
             "title_field": "number", "fields": [text("number")],
             "list_views": [{"name": "default", "columns": columns},
                {"name": "full", "columns": [{"field": "customer"}]}]},
            {"name": "Customer", "package": "test", "type_name_plural": "Customers",
             "title_field": "company", "fields": [text("company"), text("city")],
             "facets": facet},
            {"name": "Agent", "package": "test", "type_name_plural": "Agents",
             "title_field": "nick", "fields": [text("nick")]}
        ],
        "relationships": [relation("ic", "Customer", "customer"), relation("ia", "Agent", "agent")], "apps": []
    }))
    .unwrap();
    ddic.activate();
    ddic
}

/// Ziel des Rechnungsabschnitts und der LineItem dazu.
fn related_list(ddic: &DataDictionary, owner: &str) -> (String, String) {
    let owner = ddic.active_entity(owner).unwrap();
    let target = facet_target_path(ddic, owner, "_Invoices");
    let qualifier = target.split_once('#').map(|(_, qualifier)| qualifier);
    let invoice = ddic.active_entity("Invoice").unwrap();
    let annotations = line_item_annotations(ddic, invoice, &[]);
    let line_item = find(&annotations, "UI.LineItem", qualifier);
    (target.clone(), serde_json::to_string(line_item).unwrap())
}

#[test]
fn related_lists_leave_out_the_way_back() {
    let columns = serde_json::json!([{"field": "number", "width": "9em"},
        {"field": "customer", "width": "8em"}, "customer/city", {"field": "agent", "width": "7em"}]);
    let ddic = related_ddic(columns, serde_json::json!([]));

    let (target, columns) = related_list(&ddic, "Customer");
    assert_eq!(target, "_Invoices/@UI.LineItem#_without_customer");
    assert!(!columns.contains("customer/"), "{columns}");
    assert!(columns.contains("agent/nick"), "{columns}");
    let (target, columns) = related_list(&ddic, "Agent");
    assert_eq!(target, "_Invoices/@UI.LineItem#_without_agent");
    assert!(columns.contains("customer/city"), "{columns}");
    assert!(!columns.contains("agent/nick"), "{columns}");

    let invoice = ddic.active_entity("Invoice").unwrap();
    let all = line_item_annotations(&ddic, invoice, &[]);
    let list = serde_json::to_string(find(&all, "UI.LineItem", None)).unwrap();
    assert!(list.contains("customer/company") && list.contains("agent/nick"));
    let variants = all.iter().filter(|a| a.term == "UI.PresentationVariant");
    assert_eq!(variants.count(), 2, "keine weitere Ansicht in der Liste");

    let widths = related_column_widths(&ddic, "Customer", "_Invoices", "Invoice");
    assert_eq!(
        serde_json::Value::Object(widths),
        serde_json::json!({"@com.sap.vocabularies.UI.v1.LineItem#_without_customer": {"columns": {
            "DataField::number": {"width": "9em"}, "DataField::agent::nick": {"width": "7em"}}}})
    );
}

#[test]
fn related_lists_keep_assigned_views_and_the_only_column() {
    let both = serde_json::json!(["number", "customer"]);
    let view = |view: &str| serde_json::json!([{"facet": "_Invoices", "view": view}]);
    for (columns, facet, target) in [
        (both.clone(), view("default"), "_Invoices/@UI.LineItem"),
        (both, view("full"), "_Invoices/@UI.LineItem#full"),
        (
            serde_json::json!(["customer"]),
            serde_json::json!([]),
            "_Invoices/@UI.LineItem",
        ),
    ] {
        let ddic = related_ddic(columns, facet);
        let (actual, columns) = related_list(&ddic, "Customer");
        assert_eq!(actual, target);
        assert!(columns.contains("customer/company"), "{columns}");
    }
}

#[test]
fn views_without_a_tab_stay_out_of_the_list() {
    let view = |extra: serde_json::Value| {
        let mut view = serde_json::json!({"name": "full", "columns": ["customer"]});
        view.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut value = serde_json::to_value(related_ddic(
            serde_json::json!(["number"]),
            serde_json::json!([]),
        ))
        .unwrap();
        value["entities"][0]["list_views"][1] = view;
        let mut ddic: DataDictionary = serde_json::from_value(value).unwrap();
        ddic.activate();
        let invoice = ddic.active_entity("Invoice").unwrap();
        let tabs = crate::flp::list_views_settings(invoice, &[]);
        let annotations = line_item_annotations(&ddic, invoice, &[]);
        // Fuer Facetten gibt es die Spalten in jedem Fall.
        find(&annotations, "UI.LineItem", Some("full"));
        let variants: Vec<String> = annotations
            .iter()
            .filter(|a| a.term == "UI.PresentationVariant")
            .map(|a| serde_json::to_string(a).unwrap())
            .collect();
        (tabs, variants)
    };
    let (tabs, variants) = view(serde_json::json!({"title": "Alle Angaben"}));
    assert_eq!(tabs["views"]["paths"].as_array().unwrap().len(), 2);
    assert!(variants[1].contains("Alle Angaben"), "{variants:?}");
    let (tabs, variants) = view(serde_json::json!({"tab": false}));
    assert!(tabs.is_empty());
    assert_eq!(variants.len(), 1);
}

#[test]
fn unknown_facet_views_fall_back_to_the_default() {
    let facet = serde_json::json!([{"facet": "_Invoices", "view": "missing"}]);
    let ddic = related_ddic(serde_json::json!(["number", "customer"]), facet);
    let (target, _) = related_list(&ddic, "Customer");
    assert_eq!(target, "_Invoices/@UI.LineItem#_without_customer");
    let problems = ddic.unknown_facet_views();
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].contains("Customer") && problems[0].contains("'missing'"),
        "{problems:?}"
    );
}
