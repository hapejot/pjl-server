//! Importdefinitionen: Entitaet `JsonImport`, die der Server bei eingeschaltetem
//! JSON-Import nach dem Einlesen der `ddic.json` im Speicher ergaenzt.

use crate::value_list::{CODE_FIELD, LABEL_FIELD};
use crate::{AtomValueList, EntitySpec, FieldSpec, ListView, ValueEntry, ValueList};

/// Name der Entitaet.
pub const JSON_IMPORT: &str = "JsonImport";
/// Name des EntitySets.
pub const JSON_IMPORT_SET: &str = "JsonImportSet";

/// Festwertliste mit den moeglichen Zielentitaeten, Auswahlhilfe fuer [`TARGET_ENTITY`].
pub const JSON_IMPORT_TARGET: &str = "JsonImportTarget";
/// Feste ID der Liste, damit ihre Eintraege Neustarts ueberleben.
const TARGET_LIST_ID: &str = "0b9d4c55-6d0f-4f0e-9a43-5f1c1f7f2a61";

/// Bezeichnung, eindeutig.
pub const NAME: &str = "name";
/// Entitaet, in die importiert wird.
pub const TARGET_ENTITY: &str = "target_entity";
/// Abgleichfelder, z. B. `lower(name), account_ID`.
pub const MATCH_FIELDS: &str = "match_fields";
/// JQ-Skript, das die Datei in eine Liste von Saetzen umformt.
pub const SCRIPT: &str = "script";

pub(crate) fn entity(package: &str) -> EntitySpec {
    let mut script = FieldSpec::atom(SCRIPT, "JQ Script", "Edm.String");
    if let FieldSpec::Atom { multiline, .. } = &mut script {
        *multiline = true;
    }
    EntitySpec::new(JSON_IMPORT, package, "Json Imports")
        .field(FieldSpec::string(NAME, "Name", 255))
        .field(
            FieldSpec::string(TARGET_ENTITY, "Target Entity", 255).with_value_list(
                // Gespeichert wird der Name der Entitaet, nicht die ID des Eintrags.
                AtomValueList::entity_ref(
                    &format!("{JSON_IMPORT_TARGET}Set"),
                    CODE_FIELD,
                    Some(LABEL_FIELD),
                ),
            ),
        )
        .field(FieldSpec::string(MATCH_FIELDS, "Match Fields", 500))
        .field(script)
        .list_view(ListView::new(
            "default",
            &[NAME, TARGET_ENTITY, MATCH_FIELDS],
        ))
}

/// Zielentitaeten nach Namen sortiert, `entities` als `(Name, Bezeichnung)`.
pub(crate) fn targets(mut entities: Vec<(String, String)>) -> ValueList {
    entities.sort();
    let entries = (0..)
        .zip(entities)
        .map(|(sort, (name, label))| ValueEntry::new(name, label, sort))
        .collect();
    ValueList::new(TARGET_LIST_ID, JSON_IMPORT_TARGET, entries)
}
