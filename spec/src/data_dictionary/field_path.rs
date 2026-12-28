//! Pfade von einer Entitaet zu Feldern verknuepfter Entitaeten, z. B. `account/city`.

use std::collections::HashSet;

use super::DataDictionary;
use crate::{EntitySpec, FieldSpec};

/// Ziel eines Pfads.
#[derive(Debug, Clone, Copy)]
pub struct FieldPath<'a> {
    /// Entitaet, zu der `field` gehoert.
    pub entity: &'a EntitySpec,
    /// Letzter Abschnitt des Pfads.
    pub field: &'a FieldSpec,
    /// Der Weg fuehrt ueber mindestens eine Sammelnavigation.
    pub through_collection: bool,
}

impl DataDictionary {
    /// Loest `path` ab der aktiven Entitaet `entity` Schritt fuer Schritt auf. Ein einfacher
    /// Feldname ist ein Pfad mit einem Abschnitt.
    pub fn resolve_path(&self, entity: &str, path: &str) -> Result<FieldPath<'_>, String> {
        let context = |message: String| {
            if path.contains('/') {
                format!("Pfad '{path}': {message}")
            } else {
                message
            }
        };
        let mut current = self
            .active_entity(entity)
            .ok_or_else(|| format!("Entitaet '{entity}' nicht aktiv"))?;
        let mut through_collection = false;
        let mut segments = path.split('/').peekable();
        while let Some(name) = segments.next() {
            let field = current.field_by_name(name).ok_or_else(|| {
                let place = if path.contains('/') {
                    format!(" in '{}'", current.name())
                } else {
                    String::new()
                };
                context(format!("Feld '{name}' existiert nicht{place}"))
            })?;
            if segments.peek().is_none() {
                return Ok(FieldPath {
                    entity: current,
                    field,
                    through_collection,
                });
            }
            let FieldSpec::Lookup {
                entity: target,
                collection,
                ..
            } = field
            else {
                return Err(context(format!(
                    "'{name}' in '{}' ist keine Verknuepfung",
                    current.name()
                )));
            };
            through_collection |= *collection;
            current = self
                .active_entity(target)
                .ok_or_else(|| context(format!("Entitaet '{target}' nicht aktiv")))?;
        }
        Err(format!("Pfad '{path}' ist leer"))
    }

    /// Filterfelder pruefen, die ueber einen Pfad laufen: Jeder Schritt muss einwertig sein,
    /// das Ziel darf kein Feld mit Einheit und keine Sammlung sein.
    /// Setzt [`Self::apply_value_list_lookups`] voraus.
    pub fn validate_filter_paths(&self) -> Result<(), String> {
        let mut active = self.clone();
        active.activate();
        for entity in &self.entities {
            let mut seen = HashSet::new();
            for path in entity.selection_fields().iter().filter(|f| f.contains('/')) {
                let ctx = format!("{}.selection_fields", entity.name());
                if !seen.insert(path) {
                    return Err(format!("{ctx}: Pfad '{path}' doppelt"));
                }
                let target = active
                    .resolve_path(entity.name(), path)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                let to_many = matches!(
                    target.field,
                    FieldSpec::Lookup {
                        collection: true,
                        ..
                    }
                );
                if target.through_collection || to_many {
                    return Err(format!(
                        "{ctx}: Pfad '{path}' fuehrt ueber eine Sammlung und kann kein Filter sein"
                    ));
                }
                if matches!(target.field, FieldSpec::Measure { .. }) {
                    return Err(format!(
                        "{ctx}: Pfad '{path}' ist ein Feld mit Einheit und kann kein Filter sein"
                    ));
                }
            }
        }
        Ok(())
    }
}
