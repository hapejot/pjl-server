//! Auswahl von Feldnamen im Designer.
//!
//! `EntityMemberSet` nennt je Entitaet und Verwendung (`usage`) die zulaessigen Namen:
//!
//! | `usage` | Inhalt |
//! |---|---|
//! | `text` | eigene Textfelder ohne Festwertliste (Titelfeld, Einheitenfeld) |
//! | `filter` | eigene Felder (Filtervorbelegung) |
//! | `column` | Felder und einwertige Verknuepfungen (Listenspalten) |
//! | `selection` | wie `column`, ohne Measures, mit Audit-Feldern (Filterleiste) |
//! | `field` | wie `column`, mit Audit-Feldern (Abschnitte, ausgeblendete Felder) |
//! | `facet` | Listen-Navigationen, Langtexte, `General` und `Default` |
//! | `property` | OData-Properties, bei Verknuepfungen also der Fremdschluessel |
//!
//! Das Set wird nicht gespeichert, sondern beim Lesen aus dem Bearbeitungsstand berechnet.

use std::collections::{HashMap, HashSet};

use data_store::{DataRecord, StoreError};
use serde_json::{Value, json};
use spec::data_dictionary::CODE_FK_SUFFIX;
use spec::entity_spec::ID_SUFFIX;
use uuid::Uuid;

use super::{Sets, id_for, original, text, value_of};

pub(super) const SET: &str = "EntityMemberSet";

fn values(sets: &Sets, set: &str) -> Vec<Value> {
    sets.get(set).into_iter().flatten().map(value_of).collect()
}

/// Property `key` je Satz-ID.
fn by_id(records: &[Value], key: &str) -> HashMap<String, String> {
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
        let mut usages = vec!["filter", "column", "field"];
        if text(&field, "kind") != Some("Measure") {
            usages.push("selection");
        }
        // Ein Feld mit Festwertliste wird zur Laufzeit eine Verknuepfung.
        let list = text(&field, "value_list_ID");
        if list.is_none() {
            usages.push("property");
            if text(&field, "type") == Some("Edm.String") {
                usages.push("text");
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
        let usages = ["filter", "column", "field", "selection", "property"];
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
            members.add(many, &["column", "field", "selection"], name, label)?;
            members.add(many, &["property"], &foreign_key(name, own_key(one)), label)?;
        }
    }

    for entity in &entities {
        let Some(id) = text(entity, "ID") else {
            continue;
        };
        members.add(id, &["facet"], "General", "Allgemeine Felder")?;
        members.add(id, &["facet"], "Default", "Alle nicht genannten Felder")?;
        if !own_key(id) {
            members.add(id, &["property"], "ID", "Schlüssel")?;
        }
        if entity.get("audited").and_then(Value::as_bool) != Some(false) {
            for field in spec::system_user::audit_fields() {
                members.add(id, &["field", "selection"], field.name(), field.label())?;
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
    for set in ["EntityFacetSet", "EntityUiListColumnSet"] {
        link(sets, set, "owner", "entity_ID", &entity_names, NO_ENTITY)?;
    }
    let nil = Uuid::nil().to_string();
    for (set, parent_set, key) in [
        ("EntityListColumnSet", "EntityListViewSet", "list_view_ID"),
        ("EntityFacetFieldSet", "EntityFacetSet", "facet_ID"),
    ] {
        let owners = by_id(&values(sets, parent_set), "entity_ID");
        link(sets, set, "owner_ID", key, &owners, &nil)?;
    }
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

/// Traegt an Festwerten den Namen ihrer Liste ein (`list_name`) und je Filtervorbelegung die
/// Liste ihres Felds (`value_list`); danach filtert die Wertehilfe.
pub(super) fn link_value_lists(sets: &mut Sets) -> Result<(), StoreError> {
    let list_names = by_id(&values(sets, "ValueListSet"), "name");
    link(
        sets,
        "ValueSet",
        "list_name",
        "list_ID",
        &list_names,
        NO_VALUE_LIST,
    )?;
    let lists: HashMap<(String, String), String> = values(sets, "FieldSet")
        .iter()
        .filter_map(|field| {
            Some((
                (
                    text(field, "entity_ID")?.to_string(),
                    text(field, "name")?.to_string(),
                ),
                list_names.get(text(field, "value_list_ID")?)?.clone(),
            ))
        })
        .collect();
    set_property(
        sets,
        "EntityFilterDefaultSet",
        "value_list",
        |default| {
            let key = (
                text(default, "entity_ID")?.to_string(),
                text(default, "field")?.to_string(),
            );
            Some(lists.get(&key)?.as_str())
        },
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
    let find = |record: &Value| names.get(text(record, key)?).map(String::as_str);
    set_property(sets, set, property, find, fallback)
}

fn set_property<'a>(
    sets: &mut Sets,
    set: &str,
    property: &str,
    find: impl Fn(&Value) -> Option<&'a str>,
    fallback: &'a str,
) -> Result<(), StoreError> {
    for record in sets.get_mut(set).into_iter().flatten() {
        let mut value = value_of(record);
        let new = find(&value).unwrap_or(fallback);
        if text(&value, property) != Some(new) {
            value[property] = json!(new);
            *record = DataRecord::from_json(&value)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
