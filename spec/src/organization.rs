//! Systementitaeten zu den Rollen: Organisationseinheiten und die Zuordnung von Rollen und
//! Einheiten zu Benutzern. Der Server ergaenzt sie im Speicher, wenn Rollen eingeschaltet sind.

use crate::role::{ADMIN, Role};
use crate::system_user::SYSTEM_USER;
use crate::value_list::{CODE_FIELD, LABEL_FIELD};
use crate::{AtomValueList, EntitySpec, FieldSpec, ListView, Relationship, ValueEntry, ValueList};

/// Organisationseinheit, ueber [`PARENT`] ein Baum.
pub const ORG_UNIT: &str = "SystemOrgUnit";
/// EntitySet der Organisationseinheiten.
pub const ORG_UNIT_SET: &str = "SystemOrgUnitSet";
/// Zuordnung einer Rolle zu einem Benutzer, Teil des Benutzers.
pub const USER_ROLE: &str = "SystemUserRole";
/// EntitySet der Zuordnungen.
pub const USER_ROLE_SET: &str = "SystemUserRoleSet";
/// Festwertliste mit den Rollen des Modells, Auswahlhilfe fuer [`ROLE`].
pub const ROLE_LIST: &str = "SystemRole";
/// Feste ID der Liste, damit ihre Eintraege Neustarts ueberleben.
const ROLE_LIST_ID: &str = "5b0c0b0e-8d0b-4f53-9d0a-2f8a7f5c1e34";

/// Bezeichnung der Einheit.
pub const NAME: &str = "name";
/// Uebergeordnete Einheit.
pub const PARENT: &str = "parent";
/// Einheit eines Benutzers.
pub const UNIT: &str = "org_unit";
/// Benutzer einer Zuordnung.
pub const USER: &str = "user";
/// Name der zugeordneten Rolle.
pub const ROLE: &str = "role";

pub(crate) fn entities(package: &str) -> [EntitySpec; 2] {
    let role = FieldSpec::string(ROLE, "Role", 255).with_value_list(
        // Gespeichert wird der Name der Rolle, nicht die ID des Eintrags.
        AtomValueList::entity_ref(&format!("{ROLE_LIST}Set"), CODE_FIELD, Some(LABEL_FIELD)),
    );
    let mut unit = EntitySpec::new(ORG_UNIT, package, "Organizational Units")
        .field(FieldSpec::string(NAME, "Name", 255))
        .list_view(ListView::new("default", &[NAME, PARENT]));
    unit.set_type_name(Some("Organizational Unit".into()));
    let mut assignment = EntitySpec::new(USER_ROLE, package, "Roles")
        .field(role)
        .list_view(ListView::new("default", &[ROLE]));
    assignment.set_type_name(Some("Role".into()));
    [unit, assignment]
}

pub(crate) fn relationships(package: &str) -> [Relationship; 3] {
    let labels = |mut relationship: Relationship, one: &str, many: &str| {
        relationship.one_label = Some(one.into());
        relationship.many_label = Some(many.into());
        relationship
    };
    [
        labels(
            Relationship::new("system_org_unit_parent", package)
                .with_one(ORG_UNIT, "_Units")
                .with_many(ORG_UNIT, PARENT),
            "Subordinate Units",
            "Parent Unit",
        ),
        labels(
            Relationship::new("system_org_unit_users", package)
                .with_one(ORG_UNIT, "_Users")
                .with_many(SYSTEM_USER, UNIT),
            "Users",
            "Organizational Unit",
        ),
        labels(
            Relationship::new("system_user_roles", package)
                .with_one(SYSTEM_USER, "_Roles")
                .with_many(USER_ROLE, USER)
                .owned(),
            "Roles",
            "User",
        ),
    ]
}

/// Eingebaute Rolle und Rollen des Modells.
pub(crate) fn role_list(roles: &[Role]) -> ValueList {
    let admin = (ADMIN, "Administrator");
    let roles = roles
        .iter()
        .map(|role| (role.name.as_str(), role.label.as_str()));
    let entries = (0..)
        .zip([admin].into_iter().chain(roles))
        .map(|(sort, (name, label))| ValueEntry::new(name, label, sort))
        .collect();
    ValueList::new(ROLE_LIST_ID, ROLE_LIST, entries)
}
