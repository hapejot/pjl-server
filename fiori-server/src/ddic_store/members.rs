//! Auswahl von Feldnamen im Designer.
//!
//! `EntityMemberSet` nennt je Entitaet und Verwendung (`usage`) die zulaessigen Namen:
//!
//! | `usage` | Inhalt |
//! |---|---|
//! | `text` | eigene Textfelder ohne Festwertliste (Titelfeld, Einheitenfeld) |
//! | `column` | Felder und einwertige Verknuepfungen (Anker eigener Listenspalten) |
//! | `path` | Felder direkt verknuepfter Entitaeten als Pfad (`account/city`) |
//! | `list_view` | Listenansichten |
//! | `field` | wie `column`, mit Audit-Feldern (Abschnitte, ausgeblendete Felder) |
//! | `facet` | Listen-Navigationen, Langtexte, `General` und `Default` |
//! | `reference` | Bezug eines Felds: Festwertlisten, Entitaeten oder Einheitenfelder |
//! | `property` | OData-Properties, bei Verknuepfungen also der Fremdschluessel |
//!
//! Das Set wird nicht gespeichert, sondern beim Lesen aus dem Bearbeitungsstand berechnet.

use std::collections::{HashMap, HashSet};

use data_store::{DataRecord, StoreError};
use serde_json::{Value, json};
use spec::ListView;
use spec::data_dictionary::CODE_FK_SUFFIX;
use spec::entity_spec::ID_SUFFIX;
use uuid::Uuid;

use super::{Sets, fields, id_for, list_fields, original, paths, text, value_of};

pub(super) const SET: &str = "EntityMemberSet";

pub(super) fn values(sets: &Sets, set: &str) -> Vec<Value> {
    sets.get(set).into_iter().flatten().map(value_of).collect()
}

/// Property `key` je Satz-ID.
pub(super) fn by_id(records: &[Value], key: &str) -> HashMap<String, String> {
    records
        .iter()
        .filter_map(|r| Some((text(r, "ID")?.to_string(), text(r, key)?.to_string())))
        .collect()
}

#[derive(Default)]
struct Members {
    /// Doppelte Namen (z. B. Komponentenfeld, das auch als Feld existiert) nur einmal.
    seen: HashSet<(String, &'static str, String)>,
    records: Vec<DataRecord>,
    /// Name je Entitaets-ID.
    entity_names: HashMap<String, String>,
}

impl Members {
    fn add(
        &mut self,
        entity: &str,
        usages: &[&'static str],
        name: &str,
        label: &str,
    ) -> Result<(), StoreError> {
        for usage in usages {
            if !self
                .seen
                .insert((entity.to_string(), usage, name.to_string()))
            {
                continue;
            }
            self.records.push(DataRecord::from_json(&json!({
                "ID": id_for(SET, &format!("{entity}/{usage}/{name}")),
                "IsActiveEntity": true,
                "entity_ID": entity,
                "entity": self.entity_names.get(entity),
                "usage": usage,
                "name": name,
                "label": label,
            }))?);
        }
        Ok(())
    }

    /// Auswahl fuer `reference`, die zu keiner einzelnen Entitaet gehoert. `scope` steht dort,
    /// wo sonst der Name der Entitaet steht, und ist der Filter der Wertehilfe.
    fn add_global(&mut self, scope: &str, name: &str, label: &str) -> Result<(), StoreError> {
        self.records.push(DataRecord::from_json(&json!({
            "ID": id_for(SET, &format!("{scope}/reference/{name}")),
            "IsActiveEntity": true,
            "entity": scope,
            "usage": "reference",
            "name": name,
            "label": label,
        }))?);
        Ok(())
    }
}

pub(super) fn records(base: &Value, sets: &Sets) -> Result<Vec<DataRecord>, StoreError> {
    let entities = values(sets, "EntitySet");
    let entity_names = by_id(&entities, "name");
    // Eigene Primaerschluessel pflegt der Designer nicht, sie stehen nur im Basis-JSON.
    let own_key = |entity: &str| {
        entity_names
            .get(entity)
            .and_then(|name| original(base, "entities", name))
            .is_some_and(|entity| text(entity, "primary_key").is_some())
    };
    let code_lists: HashSet<String> = values(sets, "ValueListSet")
        .iter()
        .filter(|list| list.get("code_key").and_then(Value::as_bool) == Some(true))
        .filter_map(|list| text(list, "ID").map(str::to_string))
        .collect();
    let foreign_key =
        |name: &str, code: bool| format!("{name}{}", if code { CODE_FK_SUFFIX } else { ID_SUFFIX });

    let mut members = Members {
        entity_names: entity_names.clone(),
        ..Members::default()
    };
    for field in values(sets, "FieldSet") {
        let (Some(entity), Some(name)) = (text(&field, "entity_ID"), text(&field, "name")) else {
            continue;
        };
        let label = text(&field, "label").unwrap_or(name);
        let mut usages = vec!["column", "field"];
        // Ein Feld mit Festwertliste wird zur Laufzeit eine Verknuepfung.
        let list = text(&field, "value_list_ID");
        if list.is_none() {
            usages.push("property");
            if text(&field, "type") == Some("Edm.String") {
                usages.extend(["text", "reference"]);
            }
        }
        if field.get("multiline").and_then(Value::as_bool) == Some(true) {
            usages.push("facet");
        }
        members.add(entity, &usages, name, label)?;
        if let Some(list) = list {
            let column = foreign_key(name, code_lists.contains(list));
            members.add(entity, &["property"], &column, label)?;
        }
    }

    // Felder, die Komponenten beim Laden erzeugen.
    let component_entities = by_id(&values(sets, "ComponentUseSet"), "entity_ID");
    for role in values(sets, "ComponentUseRoleSet") {
        let (Some(entity), Some(name)) = (
            text(&role, "component_use_ID").and_then(|id| component_entities.get(id)),
            text(&role, "field"),
        ) else {
            continue;
        };
        let label = text(&role, "label")
            .or_else(|| text(&role, "role"))
            .unwrap_or(name);
        let usages = ["column", "field", "property"];
        members.add(entity, &usages, name, label)?;
    }

    for relation in values(sets, "RelationSet") {
        let (Some(one), Some(many)) = (text(&relation, "one_ID"), text(&relation, "many_ID"))
        else {
            continue;
        };
        if let Some(name) = text(&relation, "source_field") {
            let label = text(&relation, "one_label").unwrap_or(name);
            members.add(one, &["facet"], name, label)?;
        }
        if let Some(name) = text(&relation, "target_field") {
            let label = text(&relation, "many_label").unwrap_or(name);
            members.add(many, &["column", "field"], name, label)?;
            members.add(many, &["property"], &foreign_key(name, own_key(one)), label)?;
        }
    }

    for choice in paths::Model::new(sets).choices() {
        members.add(&choice.entity, &["path"], &choice.path, &choice.label)?;
    }

    for view in values(sets, list_fields::VIEWS) {
        if let (Some(entity), Some(name)) = (text(&view, "entity_ID"), text(&view, "name")) {
            members.add(
                entity,
                &["list_view"],
                name,
                text(&view, "title").unwrap_or(name),
            )?;
        }
    }

    for list in values(sets, "ValueListSet") {
        if let Some(name) = text(&list, "name") {
            members.add_global(fields::VALUE_LISTS, name, "")?;
        }
    }
    for entity in &entities {
        if let Some(name) = text(entity, "name") {
            let label = text(entity, "type_name").unwrap_or(name);
            members.add_global(fields::ENTITIES, name, label)?;
        }
    }

    for entity in &entities {
        let Some(id) = text(entity, "ID") else {
            continue;
        };
        members.add(
            id,
            &["list_view"],
            ListView::DEFAULT,
            "Alle Spalten der Liste",
        )?;
        members.add(id, &["facet"], "General", "Allgemeine Felder")?;
        members.add(id, &["facet"], "Default", "Alle nicht genannten Felder")?;
        if !own_key(id) {
            members.add(id, &["property"], "ID", "Schlüssel")?;
        }
        if entity.get("audited").and_then(Value::as_bool) != Some(false) {
            for field in spec::system_user::audit_fields() {
                members.add(id, &["field"], field.name(), field.label())?;
            }
        }
    }
    Ok(members.records)
}

/// Filterwert, wenn es nichts auszuwaehlen gibt. Der Dialog zeigt ihn an; ein leerer Wert
/// wuerde den Filter aufheben und fremde Eintraege anbieten.
pub(super) const NO_ENTITY: &str = "(keine Entität)";
pub(super) const NO_VALUE_LIST: &str = "(keine Werteliste)";

/// Traegt in Kindsaetze die Entitaet ein, aus deren Feldern sie waehlen: `owner_ID` fuer
/// Dropdowns, `owner` (Name) fuer Dialoge, `target_entity` (Name) fuer das Ziel von Wertehilfen.
pub(super) fn link_owners(sets: &mut Sets) -> Result<(), StoreError> {
    let entity_names = by_id(&values(sets, "EntitySet"), "name");
    let targets: HashMap<String, &String> = entity_names
        .values()
        .map(|name| (format!("{name}Set"), name))
        .collect();
    let field_targets: HashMap<String, String> = by_id(&values(sets, "FieldSet"), "entity_set")
        .into_iter()
        .filter_map(|(id, set)| Some((id, targets.get(&set)?.to_string())))
        .collect();
    for (set, key) in [("FieldSet", "ID"), ("ValueHelpFilterSet", "field_ID")] {
        link(sets, set, "target_entity", key, &field_targets, NO_ENTITY)?;
    }
    for set in [
        "EntityFacetSet",
        "EntityUiListColumnSet",
        list_fields::FIELDS,
        list_fields::VIEW_FIELDS,
    ] {
        link(sets, set, "owner", "entity_ID", &entity_names, NO_ENTITY)?;
    }
    let nil = Uuid::nil().to_string();
    let owners = by_id(&values(sets, "EntityFacetSet"), "entity_ID");
    link(
        sets,
        "EntityFacetFieldSet",
        "owner_ID",
        "facet_ID",
        &owners,
        &nil,
    )?;
    for (set, parent_set, key) in [
        ("EntitySeedValueSet", "EntitySeedSet", "seed_ID"),
        ("FieldSideEffectSet", "FieldSet", "field_ID"),
        ("ValueHelpFilterSet", "FieldSet", "field_ID"),
    ] {
        let owners = by_id(&values(sets, parent_set), "entity_ID")
            .into_iter()
            .filter_map(|(id, entity)| Some((id, entity_names.get(&entity)?.clone())))
            .collect();
        link(sets, set, "owner", key, &owners, NO_ENTITY)?;
    }
    Ok(())
}

/// Traegt an Festwerten den Namen ihrer Liste ein (`list_name`); danach filtert die Wertehilfe.
pub(super) fn link_value_lists(sets: &mut Sets) -> Result<(), StoreError> {
    let list_names = by_id(&values(sets, "ValueListSet"), "name");
    link(
        sets,
        "ValueSet",
        "list_name",
        "list_ID",
        &list_names,
        NO_VALUE_LIST,
    )
}

/// `record[property] = names[record[key]]` fuer alle Saetze des Sets.
fn link(
    sets: &mut Sets,
    set: &str,
    property: &str,
    key: &str,
    names: &HashMap<String, String>,
    fallback: &str,
) -> Result<(), StoreError> {
    for record in sets.get_mut(set).into_iter().flatten() {
        let mut value = value_of(record);
        let new = text(&value, key)
            .and_then(|key| names.get(key))
            .map_or(fallback, String::as_str);
        if text(&value, property) != Some(new) {
            value[property] = json!(new);
            *record = DataRecord::from_json(&value)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
