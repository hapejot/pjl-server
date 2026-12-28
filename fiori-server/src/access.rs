//! Rechte des angemeldeten Benutzers (`docs/konzept-rollen-de.md`).
//!
//! [`current`] ermittelt sie einmal je Anfrage aus den Rollen des Modells, den Zuordnungen und
//! der Organisation. [`Access::scope`] sagt, fuer welche Saetze ein Recht gilt.

pub mod routes;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, OnceLock};

use data_store::key::KeyValue;
use data_store::{DataRecord, DraftDataStore, EntityKey, ReadHooks, StoreError};
use serde_json::{Value, json};
use spec::data_dictionary::DataDictionary;
use spec::json_import::JSON_IMPORT;
use spec::organization::{ORG_UNIT, ORG_UNIT_SET, PARENT, ROLE, UNIT, USER, USER_ROLE_SET};
use spec::role::{ADMIN, ANY};
use spec::system_user::{self as su, SYSTEM_USER, SYSTEM_USER_SET, fk_column};
use spec::{Grant, Level};
use uuid::Uuid;

use crate::AppState;
use crate::extension::Extension;
use crate::hook::{Extender, Hook, HookError, Operation};
use crate::json_import::active_only;

/// Was der Benutzer mit einem Satz tun will.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right<'a> {
    Read,
    Create,
    Update,
    Delete,
    Action(&'a str),
}

/// Saetze, fuer die ein Recht gilt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    None,
    /// Nur Saetze mit einem dieser Benutzer als `Owner`.
    Owners(HashSet<Uuid>),
    All,
}

/// Rechte eines Benutzers.
#[derive(Debug)]
pub struct Access {
    user: Uuid,
    admin: bool,
    /// Wirksame Rollen, auch die ohne Zuordnung.
    roles: Vec<String>,
    grants: HashMap<String, Vec<Grant>>,
    /// Benutzer der eigenen Organisation und der Benutzer selbst.
    organization: HashSet<Uuid>,
}

impl Access {
    /// Saetze der Entitaet, fuer die das Recht gilt. `ddic` muss aktiviert sein. Bei
    /// untergeordneten Entitaeten einer Komposition zaehlt der `Owner` des obersten Satzes.
    pub fn scope(&self, ddic: &DataDictionary, entity: &str, right: Right) -> Scope {
        match self.level(ddic, entity, right) {
            Level::None => Scope::None,
            Level::Own => Scope::Owners(HashSet::from([self.user])),
            Level::Org => Scope::Owners(self.organization.clone()),
            Level::All => Scope::All,
        }
    }

    fn level(&self, ddic: &DataDictionary, entity: &str, right: Right) -> Level {
        if self.admin {
            return Level::All;
        }
        if ddic.value_lists().iter().any(|list| list.name() == entity) {
            return match right {
                Right::Read => Level::All,
                _ => Level::None,
            };
        }
        let (mut entity, mut right) = (entity, right);
        let mut visited = HashSet::new();
        while let Some(parent) = ddic.owning_relationship(entity) {
            if !visited.insert(entity) {
                return Level::None;
            }
            entity = parent.one();
            // Kinder anlegen, aendern oder loeschen heisst den obersten Satz aendern.
            if right != Right::Read {
                right = Right::Update;
            }
        }
        let Some(spec) = ddic.active_entity(entity) else {
            return Level::None;
        };
        let level = |entity: &str| {
            let grants = self.grants.get(entity).into_iter().flatten();
            grants
                .map(|grant| level_of(grant, right))
                .max()
                .unwrap_or_default()
        };
        let own = level(entity);
        // `*` meint nur die Entitaeten des Modells, und Stufen mit `Owner` brauchen das Feld.
        let system = [SYSTEM_USER, JSON_IMPORT, ORG_UNIT].contains(&entity);
        let any = match level(ANY) {
            _ if system => Level::None,
            Level::Own | Level::Org if !spec.is_audited() => Level::None,
            level => level,
        };
        own.max(any)
    }

    pub fn is_admin(&self) -> bool {
        self.admin
    }

    /// Kurzfassung fuer `/flp/me`.
    pub fn info(&self) -> Value {
        json!({"admin": self.admin, "roles": self.roles})
    }
}

fn level_of(grant: &Grant, right: Right) -> Level {
    match right {
        Right::Read => grant.read,
        Right::Create => grant.create,
        Right::Update => grant.update,
        Right::Delete => grant.delete,
        Right::Action(name) => [name, ANY]
            .iter()
            .filter_map(|name| grant.actions.get(*name).copied())
            .max()
            .unwrap_or_default(),
    }
}

/// Einmal je Anfrage ermittelte Angaben. Ohne Sperre waehrend der Ermittlung: Die Hooks des
/// Stores fragen beim Lesen selbst nach dem Akteur und wuerden sonst auf sich warten.
#[derive(Default)]
struct Cache {
    actor: OnceLock<Uuid>,
    access: OnceLock<Arc<Access>>,
}

tokio::task_local! {
    static CACHE: Arc<Cache>;
}

fn cache() -> Option<Arc<Cache>> {
    CACHE.try_with(Clone::clone).ok()
}

/// Bearbeitet eine Anfrage; Benutzer und Rechte werden darin hoechstens einmal ermittelt.
pub async fn request_scope<F: Future>(request: F) -> F::Output {
    CACHE.scope(Arc::default(), request).await
}

/// Ergebnis von `find` fuer die laufende Anfrage merken.
pub(crate) async fn actor_once(
    find: impl Future<Output = Result<Uuid, HookError>>,
) -> Result<Uuid, HookError> {
    let cache = cache();
    if let Some(actor) = cache.as_ref().and_then(|cache| cache.actor.get()) {
        return Ok(*actor);
    }
    let actor = find.await?;
    if let Some(cache) = cache {
        let _ = cache.actor.set(actor);
    }
    Ok(actor)
}

/// Rechte des Benutzers der laufenden Anfrage.
pub async fn current(state: &AppState) -> Result<Arc<Access>, HookError> {
    let cache = cache();
    if let Some(access) = cache.as_ref().and_then(|cache| cache.access.get()) {
        return Ok(access.clone());
    }
    let admins = &state.config.admin_users;
    let access = Arc::new(load(state.store.as_ref(), &state.ddic(), admins).await?);
    if let Some(cache) = cache {
        let _ = cache.access.set(access.clone());
    }
    Ok(access)
}

async fn load(
    store: &dyn DraftDataStore,
    ddic: &DataDictionary,
    admin_users: &[String],
) -> Result<Access, HookError> {
    let user = crate::system_user::resolve_actor(store).await?;
    let username = crate::system_user::current_user();
    let username = username.as_deref().unwrap_or(su::DEFAULT_USERNAME);

    let mut assigned: HashSet<String> = store
        .get_collection(USER_ROLE_SET, &active_only())
        .await?
        .iter()
        .filter(|record| reference(record, USER) == Some(user))
        .filter_map(|record| text(record, ROLE))
        .collect();
    if admin_users.iter().any(|name| name == username) {
        assigned.insert(ADMIN.into());
    }
    let admin = assigned.contains(ADMIN);
    let mut roles: Vec<String> = admin.then(|| ADMIN.into()).into_iter().collect();
    let mut grants: HashMap<String, Vec<Grant>> = HashMap::new();
    for role in ddic.roles() {
        if role.default || assigned.contains(&role.name) {
            roles.push(role.name.clone());
            for grant in &role.grants {
                grants
                    .entry(grant.entity.clone())
                    .or_default()
                    .push(grant.clone());
            }
        }
    }
    Ok(Access {
        user,
        admin,
        roles,
        grants,
        organization: organization(store, user).await?,
    })
}

/// Benutzer in der Einheit von `user` und allen Einheiten darunter, dazu `user` selbst.
async fn organization(store: &dyn DraftDataStore, user: Uuid) -> Result<HashSet<Uuid>, StoreError> {
    let mut members = HashSet::from([user]);
    let users = store
        .get_collection(SYSTEM_USER_SET, &active_only())
        .await?;
    let own = users
        .iter()
        .find(|record| record.id().as_uuid() == Some(user));
    let Some(unit) = own.and_then(|record| reference(record, UNIT)) else {
        return Ok(members);
    };
    let mut children: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for record in store.get_collection(ORG_UNIT_SET, &active_only()).await? {
        if let (Some(id), Some(parent)) = (record.id().as_uuid(), reference(&record, PARENT)) {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut units = HashSet::new();
    let mut open = vec![unit];
    while let Some(unit) = open.pop() {
        if units.insert(unit) {
            open.extend(children.get(&unit).into_iter().flatten());
        }
    }
    members.extend(users.iter().filter_map(|record| {
        let inside = reference(record, UNIT).is_some_and(|unit| units.contains(&unit));
        inside.then(|| record.id().as_uuid()).flatten()
    }));
    Ok(members)
}

fn text(record: &DataRecord, field: &str) -> Option<String> {
    record.get(field)?.as_str().map(str::to_string)
}

fn reference(record: &DataRecord, navigation: &str) -> Option<Uuid> {
    Uuid::parse_str(&text(record, &fk_column(navigation))?).ok()
}

/// Meldet Zuordnungen zu Rollen, die es im Modell nicht mehr gibt. Sie haben keine Wirkung.
pub async fn warn_unknown_roles(
    store: &dyn DraftDataStore,
    ddic: &DataDictionary,
) -> Result<(), StoreError> {
    let known = role_names(ddic);
    let assigned = store.get_collection(USER_ROLE_SET, &active_only()).await?;
    let unknown: HashSet<String> = assigned
        .iter()
        .filter_map(|record| text(record, ROLE))
        .filter(|role| !known.contains(role))
        .collect();
    for role in unknown {
        tracing::warn!("Zugeordnete Rolle '{role}' fehlt im Modell und hat keine Wirkung");
    }
    Ok(())
}

fn role_names(ddic: &DataDictionary) -> HashSet<String> {
    let roles = ddic.roles().iter().map(|role| role.name.clone());
    roles.chain([ADMIN.to_string()]).collect()
}

/// Regeln fuer Organisation und Zuordnung.
pub struct RolesExtension {
    roles: HashSet<String>,
}

impl RolesExtension {
    pub fn new(ddic: &DataDictionary) -> Self {
        Self {
            roles: role_names(ddic),
        }
    }
}

impl Extension for RolesExtension {
    fn hooks(&self) -> Vec<Arc<dyn Hook>> {
        vec![Arc::new(RolesHook {
            roles: self.roles.clone(),
        })]
    }
}

/// Laesst nur bekannte Rollen und einen Baum ohne Kreise zu, auch in Entwuerfen.
struct RolesHook {
    roles: HashSet<String>,
}

impl RolesHook {
    async fn check(
        &self,
        store: &Extender,
        set: &str,
        key: Option<&EntityKey>,
        value: &Value,
    ) -> Result<(), HookError> {
        let reject = |message: String| Err(HookError::Store(StoreError::Conflict(message)));
        if set == USER_ROLE_SET {
            return match value[ROLE].as_str() {
                Some(role) if !self.roles.contains(role) => {
                    reject(format!("Unbekannte Rolle '{role}'"))
                }
                _ => Ok(()),
            };
        }
        let (Some(key), Some(parent)) = (key, value[fk_column(PARENT)].as_str()) else {
            return Ok(());
        };
        let mut parents: HashMap<KeyValue, KeyValue> = HashMap::new();
        for unit in store
            .raw()
            .get_collection(ORG_UNIT_SET, &active_only())
            .await?
        {
            if let Some(parent) = text(&unit, &fk_column(PARENT)) {
                parents.insert(unit.id(), KeyValue::parse(&parent));
            }
        }
        parents.insert(key.id.clone(), KeyValue::parse(parent));
        let mut unit = &key.id;
        let mut visited = HashSet::new();
        while let Some(parent) = parents.get(unit) {
            if !visited.insert(unit) {
                return reject("Eine Einheit kann sich nicht selbst untergeordnet sein".into());
            }
            unit = parent;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl Hook for RolesHook {
    fn read_hooks(&self, _set_name: &str) -> ReadHooks {
        ReadHooks::default()
    }

    async fn before_with_current(
        &self,
        store: &Extender,
        set_name: &str,
        op: Operation,
        key: Option<&EntityKey>,
        value: &mut Value,
        current: &crate::hook::CurrentRecords,
    ) -> Result<(), HookError> {
        if ![USER_ROLE_SET, ORG_UNIT_SET].contains(&set_name) {
            return Ok(());
        }
        match op {
            Operation::Create | Operation::Patch => self.check(store, set_name, key, value).await,
            // Seit dem Entwurf kann sich der Baum geaendert haben.
            Operation::DraftActivate => match &current.draft {
                Some(draft) => {
                    let draft = serde_json::to_value(draft)
                        .map_err(|error| StoreError::Serialize(error.to_string()))?;
                    self.check(store, set_name, key, &draft).await
                }
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod ui_tests;
