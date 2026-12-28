//! Rollen: Rechte je Entitaet, jeweils mit einer Stufe (`docs/konzept-rollen-de.md`).
//!
//! Rollen stehen in `ddic.json` unter `roles`, die Zuordnung zu Benutzern ist Laufzeitdaten.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::json_import::JSON_IMPORT;
use crate::organization::ORG_UNIT;
use crate::system_user::SYSTEM_USER;
use crate::{DataDictionary, EntitySpec};

/// Eingebaute Rolle mit allen Rechten, im Modell nicht definierbar.
pub const ADMIN: &str = "admin";
/// Alle Entitaeten des Modells beziehungsweise alle Aktionen einer Entitaet.
pub const ANY: &str = "*";
/// Aktion auf `JsonImport`: einen Import oder Probelauf starten.
pub const IMPORT_ACTION: &str = "import";

/// Fuer welche Saetze ein Recht gilt. Jede Stufe schliesst die vorherige ein.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Kein Satz.
    #[default]
    None,
    /// Der Benutzer ist `Owner`.
    Own,
    /// Der `Owner` gehoert zur Organisation des Benutzers.
    Org,
    /// Jeder Satz, auch ohne `Owner`.
    All,
}

impl Level {
    fn is_none(&self) -> bool {
        *self == Level::None
    }

    /// Braucht die Stufe einen `Owner` am Satz?
    fn needs_owner(self) -> bool {
        matches!(self, Level::Own | Level::Org)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Rolle mit ihren Rechten.
pub struct Role {
    /// Name, unter dem die Rolle zugeordnet wird.
    pub name: String,
    /// Bezeichnung in der Oberflaeche.
    pub label: String,
    /// Gilt fuer jeden aktiven Benutzer ohne Zuordnung.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    /// Rechte, hoechstens ein Eintrag je Entitaet.
    #[serde(default)]
    pub grants: Vec<Grant>,
}

/// Rechte einer Rolle auf einer Entitaet. Fehlende Angaben heissen [`Level::None`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    /// Name der Entitaet oder [`ANY`].
    pub entity: String,
    /// Saetze lesen.
    #[serde(default, skip_serializing_if = "Level::is_none")]
    pub read: Level,
    /// Saetze anlegen; die Stufe begrenzt den `Owner`.
    #[serde(default, skip_serializing_if = "Level::is_none")]
    pub create: Level,
    /// Saetze aendern.
    #[serde(default, skip_serializing_if = "Level::is_none")]
    pub update: Level,
    /// Saetze loeschen.
    #[serde(default, skip_serializing_if = "Level::is_none")]
    pub delete: Level,
    /// Stufe je Aktion, [`ANY`] fuer alle.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, Level>,
}

impl Grant {
    /// Alle Rechte ausser Lesen mit ihrer Bezeichnung fuer Meldungen.
    fn beyond_read(&self) -> impl Iterator<Item = (&str, Level)> {
        let rights = [
            ("create", self.create),
            ("update", self.update),
            ("delete", self.delete),
        ];
        let actions = self
            .actions
            .iter()
            .map(|(name, level)| (name.as_str(), *level));
        rights.into_iter().chain(actions)
    }
}

/// Prueft alle Rollen. Setzt die Audit-Felder voraus
/// ([`DataDictionary::inject_system_user`]). `has_action` kennt auch Aktionen, die nicht im
/// Modell stehen, sondern aus Erweiterungen kommen.
pub(crate) fn validate(
    ddic: &DataDictionary,
    has_action: impl Fn(&EntitySpec, &str) -> bool,
) -> Result<(), String> {
    let known = ddic.entities();
    let mut names = HashSet::new();
    for role in ddic.roles() {
        let name = role.name.as_str();
        if name.is_empty() || name.trim() != name {
            return Err(format!("'{name}' ist kein Name fuer eine Rolle"));
        }
        if name == ADMIN {
            return Err(format!("'{ADMIN}' ist eingebaut"));
        }
        if !names.insert(name) {
            return Err(format!("'{name}' ist doppelt"));
        }
        let mut entities = HashSet::new();
        for grant in &role.grants {
            let entity = grant.entity.as_str();
            if !entities.insert(entity) {
                return Err(format!("{name}: '{entity}' ist doppelt"));
            }
            validate_grant(ddic, &known, grant, &has_action)
                .map_err(|error| format!("{name}: {entity}: {error}"))?;
        }
    }
    Ok(())
}

fn validate_grant(
    ddic: &DataDictionary,
    entities: &[EntitySpec],
    grant: &Grant,
    has_action: impl Fn(&EntitySpec, &str) -> bool,
) -> Result<(), String> {
    if let Some((right, _)) = grant.beyond_read().find(|(_, level)| *level > grant.read) {
        return Err(format!("'{right}' geht weiter als 'read'"));
    }
    let unknown_action = |known: &dyn Fn(&str) -> bool| {
        let unknown = grant
            .actions
            .keys()
            .find(|name| *name != ANY && !known(name));
        match unknown {
            Some(name) => Err(format!("unbekannte Aktion '{name}'")),
            None => Ok(()),
        }
    };
    match grant.entity.as_str() {
        ANY => return unknown_action(&|_| false),
        // Auch erlaubt, wenn der Import ausgeschaltet ist und die Entitaet fehlt.
        JSON_IMPORT => return unknown_action(&|name| name == IMPORT_ACTION),
        SYSTEM_USER if grant.beyond_read().any(|(_, level)| level > Level::None) => {
            return Err("nur 'read' ist moeglich, Benutzer pflegt der Administrator".into());
        }
        // Fehlt ohne eingeschaltete Rollen ebenfalls im Modell.
        ORG_UNIT if grant.beyond_read().any(|(_, level)| level > Level::None) => {
            return Err("nur 'read' ist moeglich, Einheiten pflegt der Administrator".into());
        }
        ORG_UNIT if grant.read.needs_owner() => {
            return Err("fuer 'read' gibt es nur 'none' und 'all'".into());
        }
        ORG_UNIT => return Ok(()),
        _ => {}
    }
    if ddic
        .value_lists()
        .iter()
        .any(|list| list.name() == grant.entity)
    {
        return Err("Festwertlisten darf jeder lesen und nur der Administrator aendern".into());
    }
    let entity = entities
        .iter()
        .find(|entity| entity.name() == grant.entity)
        .ok_or("unbekannte Entitaet")?;
    if let Some(parent) = ddic.owning_relationship(entity.name()) {
        return Err(format!("die Rechte folgen '{}'", parent.one()));
    }
    let levels = grant.beyond_read().map(|(_, level)| level);
    if !entity.is_audited() && levels.chain([grant.read]).any(Level::needs_owner) {
        return Err("ohne 'Owner' gibt es nur 'none' und 'all'".into());
    }
    unknown_action(&|name| has_action(entity, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn check(roles: Value) -> Result<(), String> {
        let entity = |name: &str, more: Value| {
            let mut entity = json!({"name": name, "package": "crm", "type_name_plural": name,
                "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}]});
            for (key, value) in more.as_object().unwrap() {
                entity[key] = value.clone();
            }
            entity
        };
        let mut ddic: DataDictionary = serde_json::from_value(json!({
            "packages": [{"name": "crm"}],
            "entities": [
                entity("Order", json!({"actions": [{"name": "close", "label": "Close"}]})),
                entity("Item", json!({})),
                entity("Plain", json!({"audited": false})),
            ],
            "relationships": [{"name": "items", "package": "crm", "one": "Order",
                "one_field": "_Items", "many": "Item", "many_property": "order", "owned": true}],
            "value_lists": [{"id": "79714635-4b3e-51a6-be78-dc009beb5f3c", "name": "Status"}],
            "apps": [],
            "roles": roles,
        }))
        .map_err(|error| error.to_string())?;
        ddic.inject_system_user();
        ddic.validate_roles(|entity, name| entity.actions().iter().any(|a| a.name == name))
    }

    fn grant(grant: Value) -> Result<(), String> {
        check(json!([{"name": "sales", "label": "Vertrieb", "grants": [grant]}]))
    }

    #[test]
    fn levels_are_ordered_and_default_to_none() {
        assert!(Level::None < Level::Own && Level::Own < Level::Org && Level::Org < Level::All);
        let text = json!({"entity": "Order", "read": "org", "actions": {"close": "own"}});
        let grant: Grant = serde_json::from_value(text.clone()).unwrap();
        assert_eq!((grant.read, grant.create), (Level::Org, Level::None));
        assert_eq!(serde_json::to_value(&grant).unwrap(), text);
    }

    #[test]
    fn valid_roles() {
        check(json!([])).unwrap();
        check(json!([
            {"name": "sales", "label": "Vertrieb", "grants": [
                {"entity": "Order", "read": "all", "create": "own", "update": "org",
                 "delete": "none", "actions": {"close": "org"}},
                {"entity": "Plain", "read": "all", "create": "all"},
                {"entity": "SystemUser", "read": "org"},
                {"entity": "SystemOrgUnit", "read": "all"},
                {"entity": "JsonImport", "read": "all", "actions": {"import": "own"}},
            ]},
            {"name": "reader", "label": "Lesen", "default": true, "grants": [
                {"entity": "*", "read": "org", "actions": {"*": "own"}}]},
            {"name": "empty", "label": "Leer"},
        ]))
        .unwrap();
    }

    #[test]
    fn invalid_grants_are_rejected() {
        for (value, message) in [
            (
                json!({"entity": "Ordr", "read": "all"}),
                "unbekannte Entitaet",
            ),
            (
                json!({"entity": "Order", "read": "some"}),
                "unknown variant",
            ),
            (json!({"entity": "Order", "raed": "all"}), "unknown field"),
            (
                json!({"entity": "Order", "update": "own"}),
                "'update' geht weiter",
            ),
            (
                json!({"entity": "Order", "read": "own", "delete": "org"}),
                "'delete' geht weiter",
            ),
            (
                json!({"entity": "Order", "read": "own", "actions": {"close": "all"}}),
                "'close' geht weiter",
            ),
            (
                json!({"entity": "Order", "read": "all", "actions": {"open": "all"}}),
                "unbekannte Aktion",
            ),
            (
                json!({"entity": "*", "read": "all", "actions": {"close": "all"}}),
                "unbekannte Aktion",
            ),
            (
                json!({"entity": "JsonImport", "read": "all", "actions": {"run": "all"}}),
                "unbekannte Aktion",
            ),
            (json!({"entity": "Item", "read": "all"}), "folgen 'Order'"),
            (json!({"entity": "Plain", "read": "own"}), "ohne 'Owner'"),
            (
                json!({"entity": "Plain", "read": "all", "update": "org"}),
                "ohne 'Owner'",
            ),
            (json!({"entity": "Status", "read": "all"}), "Festwertlisten"),
            (
                json!({"entity": "SystemUser", "read": "all", "update": "own"}),
                "nur 'read'",
            ),
            (
                json!({"entity": "SystemOrgUnit", "read": "all", "create": "all"}),
                "nur 'read'",
            ),
            (
                json!({"entity": "SystemOrgUnit", "read": "own"}),
                "nur 'none' und 'all'",
            ),
        ] {
            let error = grant(value.clone()).unwrap_err();
            assert!(error.contains(message), "{value}: {error}");
        }
    }

    #[test]
    fn role_names_and_entries_are_unique() {
        let role = |name: &str| json!({"name": name, "label": name});
        for roles in [
            json!([role("admin")]),
            json!([role("")]),
            json!([role(" sales")]),
            json!([role("sales"), role("sales")]),
        ] {
            assert!(check(roles.clone()).is_err(), "{roles}");
        }
        let entry = json!({"entity": "Order", "read": "all"});
        let roles = json!([{"name": "sales", "label": "Vertrieb", "grants": [entry, entry]}]);
        assert!(check(roles).unwrap_err().contains("'Order' ist doppelt"));
    }
}
