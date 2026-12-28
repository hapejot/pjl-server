use super::{Annotation, Collection, PropertyValue, Record, target_key_of};
use crate::srv::app_entity_names;
use serde_json::{Value, json};
use spec::data_dictionary::DataDictionary;
use spec::{EntitySpec, FieldPath, FieldSpec, ListColumn};
use tracing::info;

/// Listenannotationen einer Entität.
///
/// * Ohne `list_views`: unqualifiziertes `UI.LineItem` mit `name`, ersatzweise dem ersten
///   darstellbaren Feld.
/// * Mit `list_views`: je Ansicht ein `UI.LineItem` (Qualifier = Ansichtsname, die
///   Ansicht `default` ist unqualifiziert). Zu jeder Ansicht ein
///   `UI.PresentationVariant` mit `Visualizations` auf das LineItem; die Varianten
///   sind die Auswahlpunkte in der ListReport-Ansicht (siehe `flp.rs`).
/// * Eine fehlende `default`-Ansicht wird durch dieselbe Fallback-Spalte ersetzt, weil
///   Fiori Elements ein unqualifiziertes LineItem fuer die Standardtabelle braucht.
pub(crate) fn line_item_annotations(
    ddic: &DataDictionary,
    x: &EntitySpec,
    app_entities: &[String],
) -> Vec<Annotation> {
    let views = x.list_views();
    if views.is_empty() {
        return vec![line_item(
            ddic,
            None,
            &[ListColumn::new(default_line_item_column(x))],
            x,
            app_entities,
        )];
    }

    let mut out = Vec::new();
    let default_cols: Vec<ListColumn> = views
        .iter()
        .find(|v| v.is_default())
        .map(|v| v.columns().to_vec())
        .unwrap_or_else(|| vec![ListColumn::new(default_line_item_column(x))]);
    out.push(line_item(ddic, None, &default_cols, x, app_entities));

    for view in views {
        if !view.is_default() {
            out.push(line_item(
                ddic,
                Some(view.name()),
                view.columns(),
                x,
                app_entities,
            ));
        }
        out.push(presentation_variant(view.name()));
    }
    out
}

fn default_line_item_column(entity: &EntitySpec) -> String {
    let displayable = |field: &&FieldSpec| {
        matches!(
            field,
            FieldSpec::Atom { .. }
                | FieldSpec::Lookup {
                    collection: false,
                    ..
                }
        )
    };
    if let Some(title) = entity.title_field() {
        return title.into();
    }
    entity
        .fields()
        .find(displayable)
        .map(|field| field.name().to_string())
        .unwrap_or_else(|| "name".into())
}

/// Ein `UI.LineItem`. Spalten sind Atome und Measures (`Value = name`) oder
/// einwertige Navigationen (`Value = nav/<Titelfeld>`, Anzeige des Zieltextes). Eine Prioritaet
/// wird als `UI.Importance` am Datenfeld vermerkt.
fn line_item(
    ddic: &DataDictionary,
    qualifier: Option<&str>,
    columns: &[ListColumn],
    x: &EntitySpec,
    app_entities: &[String],
) -> Annotation {
    let mut coll = Collection::new();
    for column in columns {
        let column_name = column.field();

        let target = path_target(ddic, x, column_name);
        let lookup = x.field_by_name(column_name).and_then(|f| f.lookup_entity());

        let record = match lookup {
            // Lookup field pointing to an entity that is part of the application.
            Some(entity) if app_entities.iter().any(|a| a == entity) => {
                // Der Fremdschluessel muss mitgeladen werden, sonst faellt das Mapping auf die
                // ID der Zeile zurueck. Die Spalte ist ausgeblendet (UI.Hidden).
                coll = coll.add_record(
                    Record::new("UI.DataField")
                        .add(PropertyValue::new("Value").path(ddic.fk_column(entity, column_name)))
                        .annotation(Annotation::new("UI.Hidden")),
                );
                intent_link_record(
                    &lookup_value_path(ddic, entity, column_name),
                    &ddic.fk_column(entity, column_name),
                    entity,
                    &target_key_of(ddic, entity).0,
                )
            }
            // Lookup field pointing to an entity that is not part of the application.
            Some(entity) => data_field(&lookup_value_path(ddic, entity, column_name), false),
            // If it is the title column and this entity is part of the application, create an intent link.
            None if is_title_link(x, column_name, app_entities) => intent_link_record(
                column_name,
                x.primary_key_name(),
                x.name(),
                x.primary_key_name(),
            ),
            // Fallback for all other cases: regular data field or eventually a link
            None => match target {
                Some(target) => path_field(ddic, target, column_name),
                None => data_field(column_name, is_link_atom(x, column_name)),
            },
        };
        // Einfache Felder hinter einem Pfad beschriftet Fiori selbst mit deren `Common.Label`. Bei
        // einer Verknuepfung waere das die Beschriftung des Titelfelds.
        let label_of = match target {
            Some(target) if target.field.lookup_entity().is_some() => {
                Some((target.entity.name(), target.field.name()))
            }
            _ if column_name.contains('/') => None,
            _ => Some((x.name(), column_name)),
        };
        let record = match label_of {
            Some((entity, field)) => record
                .add(PropertyValue::new("Label").string(format!("{{@i18n>{entity}.{field}}}"))),
            None => record,
        };
        let record = match column.priority() {
            Some(priority) => record.annotation(
                Annotation::new("UI.Importance").enum_member(priority.importance_member()),
            ),
            None => record,
        };
        coll = coll.add_record(record);
    }
    for action in x.actions().iter().filter(|action| action.list) {
        coll = coll.add_record(
            Record::new("UI.DataFieldForAction")
                .add(PropertyValue::new("Action").string(format!("Service.{}", action.name)))
                .add(PropertyValue::new("Label").string(&action.label)),
        );
    }
    let mut ann = Annotation::new("UI.LineItem").collection(coll);
    ann.qualifier = qualifier.map(str::to_string);
    ann
}

/// Spaltenbreiten der Listenansichten fuer die `controlConfiguration` des ListReport.
///
/// Breiten sind keine Annotation. Fiori Elements erwartet sie unter
/// `@UI.LineItem[#<ansicht>]` -> `columns` -> Schluessel der Spalte (`<RecordTyp>::<Pfad>`).
/// Liefert `None`, wenn keine Spalte eine Breite hat.
pub(crate) fn list_column_widths(ddic: &DataDictionary, entity: &str) -> Option<Value> {
    let x = ddic.active_entity(entity)?;
    let app_entities = app_entity_names(ddic);
    let mut out = serde_json::Map::new();
    for view in x.list_views() {
        let mut columns = serde_json::Map::new();
        for column in view.columns() {
            if let Some(width) = column.width() {
                columns.insert(
                    column_record_key(ddic, x, column.field(), &app_entities),
                    json!({ "width": width }),
                );
            }
        }
        if columns.is_empty() {
            continue;
        }
        let key = if view.is_default() {
            "@com.sap.vocabularies.UI.v1.LineItem".to_string()
        } else {
            format!("@com.sap.vocabularies.UI.v1.LineItem#{}", view.name())
        };
        out.insert(key, json!({ "columns": columns }));
    }
    (!out.is_empty()).then(|| Value::Object(out))
}

/// Schluessel einer Spalte in der Fiori-Elements-Konfiguration. Entspricht dem Record-Typ,
/// den `line_item` fuer diese Spalte erzeugt.
fn column_record_key(
    ddic: &DataDictionary,
    x: &EntitySpec,
    col: &str,
    app_entities: &[String],
) -> String {
    let lookup = x.fields().find_map(|f| match f {
        spec::FieldSpec::Lookup {
            name,
            entity,
            collection: false,
            ..
        } if name == col => Some(entity.as_str()),
        _ => None,
    });
    if let Some(target) = path_target(ddic, x, col) {
        let record = if is_link_atom(target.entity, target.field.name()) {
            "DataFieldWithUrl"
        } else {
            "DataField"
        };
        return stable_column_key(record, &path_value(ddic, target, col), None);
    }
    match lookup {
        Some(entity) if app_entities.iter().any(|a| a == entity) => stable_column_key(
            "DataFieldWithIntentBasedNavigation",
            &lookup_value_path(ddic, entity, col),
            Some((entity, "Detail")),
        ),
        Some(entity) => stable_column_key("DataField", &lookup_value_path(ddic, entity, col), None),
        None if is_title_link(x, col, app_entities) => stable_column_key(
            "DataFieldWithIntentBasedNavigation",
            col,
            Some((x.name(), "Detail")),
        ),
        None if is_link_atom(x, col) => stable_column_key("DataFieldWithUrl", col, None),
        None => stable_column_key("DataField", col, None),
    }
}

/// Ziel einer Spalte, die ein Feld einer verknuepften Entitaet zeigt (`account/city`).
fn path_target<'a>(ddic: &'a DataDictionary, x: &EntitySpec, col: &str) -> Option<FieldPath<'a>> {
    if !col.contains('/') {
        return None;
    }
    ddic.resolve_path(x.name(), col).ok()
}

/// Angezeigter Wert eines Pfads: das Feld selbst, bei einer Verknuepfung deren Titel.
fn path_value(ddic: &DataDictionary, target: FieldPath, col: &str) -> String {
    match target.field.lookup_entity() {
        Some(entity) => lookup_value_path(ddic, entity, col),
        None => col.to_string(),
    }
}

fn path_field(ddic: &DataDictionary, target: FieldPath, col: &str) -> Record {
    data_field(
        &path_value(ddic, target, col),
        is_link_atom(target.entity, target.field.name()),
    )
}

/// Angezeigter Wert einer Lookup-Spalte: Titel des Ziels, ohne Titelfeld der Fremdschluessel.
fn lookup_value_path(ddic: &DataDictionary, target: &str, col: &str) -> String {
    ddic.title_path(target, col)
        .unwrap_or_else(|| ddic.fk_column(target, col))
}

/// Die Titelspalte einer App-Hauptentitaet verlinkt auf deren Detailseite.
fn is_title_link(x: &EntitySpec, col: &str, app_entities: &[String]) -> bool {
    x.title_field() == Some(col) && app_entities.iter().any(|a| a == x.name())
}

/// Stabiler Spaltenschluessel wie ihn Fiori Elements (UI5 1.153) bildet: Pfad-Separatoren `/`
/// werden zu `::`, da nur `A-Za-z0-9_-:.` als Schluessel zulaessig ist. Mit `intent` wird
/// der Semantic-Object-/Action-Anteil angehaengt.
fn stable_column_key(record: &str, path: &str, intent: Option<(&str, &str)>) -> String {
    let mut key = format!("{record}::{}", path.replace('/', "::"));
    if let Some((entity, action)) = intent {
        key.push_str(&format!("::{entity}::{action}"));
    }
    key
}

/// Semantischer Sprung (`DataFieldWithIntentBasedNavigation`) fuer den Wert `value`,
/// Schluessel `local_key` der Zeile wird auf `ID` der Zielentitaet gemappt.
fn intent_link_record(value: &str, local_key: &str, entity: &str, target_key: &str) -> Record {
    Record::new("UI.DataFieldWithIntentBasedNavigation")
        .add(PropertyValue::new("Value").path(value))
        .add(PropertyValue::new("SemanticObject").string(entity))
        .add(PropertyValue::new("Action").string("Detail"))
        .add(
            PropertyValue::new("Mapping").collection(
                Collection::new().add_record(
                    Record::new("Common.SemanticObjectMappingType")
                        .add(PropertyValue::new("LocalProperty").property_path(local_key))
                        .add(PropertyValue::new("SemanticObjectProperty").string(target_key)),
                ),
            ),
        )
}

/// Ist `name` ein Atom mit `link: true` (Wert ist eine URL)?
pub(crate) fn is_link_atom(x: &EntitySpec, name: &str) -> bool {
    x.fields()
        .any(|f| matches!(f, FieldSpec::Atom { name: n, link: true, .. } if n == name))
}

/// `UI.DataField` bzw. bei `link` ein `UI.DataFieldWithUrl`, dessen Ziel der Wert selbst ist.
pub(crate) fn data_field(path: &str, link: bool) -> Record {
    if link {
        Record::new("UI.DataFieldWithUrl")
            .add(PropertyValue::new("Value").path(path))
            .add(PropertyValue::new("Url").path(path))
    } else {
        Record::new("UI.DataField").add(PropertyValue::new("Value").path(path))
    }
}

/// `UI.PresentationVariant` fuer eine Listenansicht. Die Ansicht `default`
/// ist unqualifiziert, alle anderen tragen `#<name>`.
fn presentation_variant(view_name: &str) -> Annotation {
    info!("presentation_variant: view_name={}", view_name);
    let (qualifier, line_item_path) = if view_name == spec::ListView::DEFAULT {
        (None, "@UI.LineItem".to_string())
    } else {
        (
            Some(view_name.to_string()),
            format!("@UI.LineItem#{view_name}"),
        )
    };
    let visualizations = Collection::new().add_annotation_path(line_item_path);
    let mut ann = Annotation::new("UI.PresentationVariant").record(
        Record::new("UI.PresentationVariantType")
            .add(PropertyValue::new("Text").string(view_name))
            .add(PropertyValue::new("Visualizations").collection(visualizations)),
    );
    ann.qualifier = qualifier;
    ann
}
