//! Importdefinitionen: Entitaet `JsonImport`, die der Server bei eingeschaltetem
//! JSON-Import nach dem Einlesen der `ddic.json` im Speicher ergaenzt.

use crate::{EntitySpec, FieldSpec, ListView};

/// Name der Entitaet.
pub const JSON_IMPORT: &str = "JsonImport";
/// Name des EntitySets.
pub const JSON_IMPORT_SET: &str = "JsonImportSet";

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
        .field(FieldSpec::string(TARGET_ENTITY, "Target Entity", 255))
        .field(FieldSpec::string(MATCH_FIELDS, "Match Fields", 500))
        .field(script)
        .list_view(ListView::new(
            "default",
            &[NAME, TARGET_ENTITY, MATCH_FIELDS],
        ))
}
