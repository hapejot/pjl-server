//! Pfade zu Feldern verknuepfter Entitaeten im Bearbeitungsstand, z. B. `account/city`.
//!
//! Neben dem Pfad speichert eine Zeile, aus welchen Modellsaetzen er besteht (`path_ids`).
//! So folgt er Umbenennungen in jeder beteiligten Entitaet: [`Model::renamed`] bildet aus den
//! IDs den aktuellen Pfad.

use std::collections::HashMap;

use serde_json::Value;
use spec::system_user::{self, SYSTEM_USER};

use super::members::{NO_VALUE_LIST, by_id, values};
use super::{Sets, text};

/// Kennzeichen eines Abschnitts in `path_ids`, zu dem es keinen Modellsatz gibt.
const LITERAL: char = '=';

/// Felder des Benutzers, auf die Pfade hinter `Owner`, `CreatedBy` und `ChangedBy` zeigen
/// koennen. Die Laufzeit ergaenzt sie, im Modell stehen sie meist nicht.
const USER_FIELDS: [(&str, &str); 3] = [
    (system_user::USERNAME, "Name"),
    (system_user::NAME, "Full Name"),
    (system_user::EMAIL, "E-Mail"),
];

/// Ein Feld oder eine Navigation einer Entitaet.
pub(super) struct Member {
    pub(super) entity: String,
    /// Herkunft: Art und ID des Modellsatzes. Aendert sich beim Umbenennen nicht.
    pub(super) origin: String,
    /// Leer, solange kein Name vergeben ist.
    pub(super) name: String,
    pub(super) label: String,
    /// Name der Festwertliste oder [`NO_VALUE_LIST`].
    pub(super) value_list: String,
    /// Entitaet, auf die eine Navigation zeigt.
    target: Option<String>,
    /// Sammelnavigation.
    pub(super) many: bool,
}

impl Member {
    fn is_field(&self) -> bool {
        self.target.is_none()
    }
}

/// Pfad als Vorschlag der Wertehilfe.
pub(super) struct Choice {
    pub(super) entity: String,
    pub(super) path: String,
    pub(super) label: String,
}

pub(super) struct Model {
    /// Je Entitaet: Felder, Komponentenfelder, Verknuepfungen, Audit-Felder, Sammlungen.
    members: Vec<Member>,
    by_name: HashMap<(String, String), usize>,
    by_origin: HashMap<String, usize>,
    entity_names: HashMap<String, String>,
}

impl Model {
    pub(super) fn new(sets: &Sets) -> Self {
        let members = members(sets);
        let mut by_name = HashMap::new();
        let mut by_origin = HashMap::new();
        for (i, member) in members.iter().enumerate() {
            if !member.name.is_empty() {
                by_name
                    .entry((member.entity.clone(), member.name.clone()))
                    .or_insert(i);
            }
            by_origin.insert(member.origin.clone(), i);
        }
        let mut entity_names = by_id(&values(sets, "EntitySet"), "name");
        entity_names.insert(SYSTEM_USER.into(), SYSTEM_USER.into());
        Self {
            members,
            by_name,
            by_origin,
            entity_names,
        }
    }

    /// Mitglieder mit eigener Zeile in der Listentabelle.
    pub(super) fn rows(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|member| !member.many)
    }

    fn member(&self, entity: &str, name: &str) -> Option<&Member> {
        let i = self.by_name.get(&(entity.to_string(), name.to_string()))?;
        Some(&self.members[*i])
    }

    /// Abschnitte des Pfads. Ab dem ersten unbekannten Namen ist jeder `None`.
    fn segments<'a>(&'a self, entity: &str, path: &'a str) -> Vec<(&'a str, Option<&'a Member>)> {
        let mut current = Some(entity.to_string());
        path.split('/')
            .map(|name| {
                let member = current.as_deref().and_then(|e| self.member(e, name));
                current = member.and_then(|m| m.target.clone());
                (name, member)
            })
            .collect()
    }

    /// Modellsaetze des Pfads, gespeichert in `path_ids`.
    pub(super) fn ids(&self, entity: &str, path: &str) -> String {
        let ids: Vec<String> = self
            .segments(entity, path)
            .into_iter()
            .map(|(name, member)| {
                member.map_or_else(|| format!("{LITERAL}{name}"), |m| m.origin.clone())
            })
            .collect();
        ids.join("/")
    }

    /// Aktueller Pfad zu `ids`. `None`, wenn ein Feld oder eine Beziehung nicht mehr existiert.
    /// Ist ein Name gerade leer, bleibt an der Stelle der aus `path`.
    pub(super) fn renamed(&self, ids: &str, path: &str) -> Option<String> {
        let mut old = path.split('/');
        let names: Option<Vec<&str>> = ids
            .split('/')
            .map(|id| {
                let old = old.next().unwrap_or_default();
                if let Some(name) = id.strip_prefix(LITERAL) {
                    return Some(name);
                }
                let member = &self.members[*self.by_origin.get(id)?];
                Some(if member.name.is_empty() {
                    old
                } else {
                    member.name.as_str()
                })
            })
            .collect();
        Some(names?.join("/"))
    }

    /// Beschriftung `Kunde / Stadt`. `None` bei unbekannten Abschnitten.
    pub(super) fn label(&self, entity: &str, path: &str) -> Option<String> {
        let segments = self.segments(entity, path);
        // Hinter einem Feld mit Festwertliste folgen Felder der Liste, keine Modellsaetze.
        let list = segments
            .iter()
            .position(|(_, member)| member.is_some_and(|m| m.value_list != NO_VALUE_LIST));
        let labels: Option<Vec<&str>> = segments
            .iter()
            .enumerate()
            .map(|(i, (name, member))| match member {
                Some(member) => Some(member.label.as_str()),
                None if list.is_some_and(|list| i == list + 1) => Some(*name),
                None => None,
            })
            .collect();
        Some(labels?.join(" / "))
    }

    /// Fuehrt der Pfad ueber eine Sammelnavigation?
    pub(super) fn through_collection(&self, entity: &str, path: &str) -> bool {
        self.segments(entity, path)
            .iter()
            .any(|(_, member)| member.is_some_and(|m| m.many))
    }

    /// Prueft einen neu eingegebenen Pfad.
    ///
    /// Ueber eine Sammlung sind nur Felder zulaessig, die direkt an deren Entitaet stehen:
    /// Fiori Elements laesst Spalten mit laengeren Pfaden ohne Meldung weg.
    pub(super) fn check(&self, entity: &str, path: &str) -> Result<(), String> {
        let segments = self.segments(entity, path);
        let mut place = Some(entity);
        let mut list = false;
        for (i, (name, member)) in segments.iter().enumerate() {
            let last = i + 1 == segments.len();
            match member {
                // Felder einer Festwertliste prueft das Speichern.
                None if list && last => return Ok(()),
                None => {
                    let place = place
                        .and_then(|id| self.entity_names.get(id))
                        .map_or("?", String::as_str);
                    return Err(format!(
                        "Pfad '{path}': '{name}' gibt es in '{place}' nicht"
                    ));
                }
                Some(member) => {
                    list = member.value_list != NO_VALUE_LIST;
                    if !last && member.is_field() && !list {
                        return Err(format!("Pfad '{path}': '{name}' ist keine Verknüpfung"));
                    }
                    if last && member.many {
                        return Err(format!(
                            "Pfad '{path}': '{name}' ist eine Sammlung, es fehlt ein Feld dahinter"
                        ));
                    }
                    place = member.target.as_deref();
                }
            }
        }
        if self.through_collection(entity, path) {
            let direct = matches!(
                segments.as_slice(),
                [(_, Some(first)), (_, Some(field))]
                    if first.many && field.is_field() && field.value_list == NO_VALUE_LIST
            );
            if !direct {
                return Err(format!(
                    "Pfad '{path}': Über eine Sammlung lassen sich nur einfache Felder \
                     der direkt verknüpften Entität anzeigen"
                ));
            }
        }
        Ok(())
    }

    /// Felder der direkt verknuepften Entitaeten. Laengere Pfade gibt der Benutzer ein.
    pub(super) fn choices(&self) -> Vec<Choice> {
        let mut by_entity: HashMap<&str, Vec<&Member>> = HashMap::new();
        for member in &self.members {
            by_entity.entry(&member.entity).or_default().push(member);
        }
        let mut choices = Vec::new();
        for navigation in self.members.iter().filter(|m| !m.name.is_empty()) {
            let Some(target) = &navigation.target else {
                continue;
            };
            for field in by_entity.get(target.as_str()).into_iter().flatten() {
                let path = format!("{}/{}", navigation.name, field.name);
                if field.name.is_empty() || self.check(&navigation.entity, &path).is_err() {
                    continue;
                }
                choices.push(Choice {
                    entity: navigation.entity.clone(),
                    path,
                    label: format!("{} / {}", navigation.label, field.label),
                });
            }
        }
        choices
    }
}

fn members(sets: &Sets) -> Vec<Member> {
    let lists = by_id(&values(sets, "ValueListSet"), "name");
    let component_entities = by_id(&values(sets, "ComponentUseSet"), "entity_ID");
    let relations = values(sets, "RelationSet");
    let mut out: Vec<Member> = Vec::new();
    let mut add = |entity: &str, origin: String, name: &str, label: &str| {
        out.push(Member {
            entity: entity.to_string(),
            origin,
            name: name.to_string(),
            label: label.to_string(),
            value_list: NO_VALUE_LIST.to_string(),
            target: None,
            many: false,
        });
        out.len() - 1
    };
    let mut field_lists = Vec::new();
    for field in values(sets, "FieldSet") {
        let (Some(entity), Some(id)) = (text(&field, "entity_ID"), text(&field, "ID")) else {
            continue;
        };
        let name = text(&field, "name").unwrap_or_default();
        let label = text(&field, "label").unwrap_or(name);
        let i = add(entity, format!("field:{id}"), name, label);
        if let Some(list) = text(&field, "value_list_ID").and_then(|id| lists.get(id)) {
            field_lists.push((i, list.clone()));
        }
    }
    for role in values(sets, "ComponentUseRoleSet") {
        let (Some(entity), Some(id)) = (
            text(&role, "component_use_ID").and_then(|id| component_entities.get(id)),
            text(&role, "ID"),
        ) else {
            continue;
        };
        let name = text(&role, "field").unwrap_or_default();
        let label = text(&role, "label")
            .or_else(|| text(&role, "role"))
            .unwrap_or(name);
        add(entity, format!("role:{id}"), name, label);
    }
    let mut targets = Vec::new();
    let entities = values(sets, "EntitySet");
    // Ein Modell kann den Benutzer um eigene Felder erweitern.
    let user = entities
        .iter()
        .find(|entity| text(entity, "name") == Some(SYSTEM_USER))
        .and_then(|entity| text(entity, "ID"))
        .unwrap_or(SYSTEM_USER);
    let user_fields: Vec<String> = values(sets, "FieldSet")
        .iter()
        .filter(|field| text(field, "entity_ID") == Some(user))
        .filter_map(|field| text(field, "name").map(String::from))
        .collect();
    for relation in &relations {
        let (Some(many), Some(id)) = (text(relation, "many_ID"), text(relation, "ID")) else {
            continue;
        };
        let name = text(relation, "target_field").unwrap_or_default();
        let label = text(relation, "many_label").unwrap_or(name);
        let i = add(many, format!("relation:{id}"), name, label);
        targets.push((i, text(relation, "one_ID"), false));
    }
    for entity in &entities {
        if entity.get("audited").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(id) = text(entity, "ID") else {
            continue;
        };
        for field in spec::system_user::audit_fields() {
            let origin = format!("audit:{}", field.name());
            let i = add(id, origin, field.name(), field.label());
            if field.lookup_entity().is_some() {
                targets.push((i, Some(user), false));
            }
        }
    }
    for (name, label) in USER_FIELDS {
        if !user_fields.iter().any(|field| field == name) {
            add(user, format!("user:{name}"), name, label);
        }
    }
    for relation in &relations {
        let (Some(one), Some(id)) = (text(relation, "one_ID"), text(relation, "ID")) else {
            continue;
        };
        let name = text(relation, "source_field").unwrap_or_default();
        let label = text(relation, "one_label").unwrap_or(name);
        let i = add(one, format!("collection:{id}"), name, label);
        targets.push((i, text(relation, "many_ID"), true));
    }
    for (i, list) in field_lists {
        out[i].value_list = list;
    }
    for (i, target, many) in targets {
        // Ohne Gegenseite bleibt es eine Navigation, die nirgendwohin fuehrt.
        out[i].target = Some(target.unwrap_or_default().to_string());
        out[i].many = many;
    }
    out
}
