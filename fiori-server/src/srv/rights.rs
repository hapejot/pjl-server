//! Rechte des Benutzers bei OData-Anfragen (`docs/konzept-rollen-de.md`).
//!
//! Geprueft wird vor dem Aufruf des Stores und nicht in einem Hook: Verknuepfte Saetze laedt der
//! Store selbst, und Skripte sollen weiter alle Daten erreichen.

use std::collections::HashSet;
use std::sync::Arc;

use data_store::datastore::current_principal;
use data_store::key::KeyValue;
use data_store::{DataRecord, DraftDataStore, EntityKey, StoreError};
use odata::query::{BinOp, Expr, ODataQuery};
use serde_json::Value;
use spec::data_dictionary::DataDictionary;
use spec::system_user::{OWNER, SYSTEM_USER, fk_column};
use spec::{EntitySpec, FieldSpec};
use uuid::Uuid;

use super::{DRAFT_PROPERTIES, ODataError, and_filter};
use crate::AppState;
use crate::access::{Access, Right, Scope};

/// Saetze einer Entitaet, die der Benutzer lesen darf.
pub(crate) enum Rows {
    None,
    All,
    Where(Expr),
}

/// Aenderungen, die die Oberflaeche fuer eine Entitaet anbietet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Changes {
    pub(crate) create: bool,
    /// Felder sind eingabebereit, auch die eines neuen Satzes.
    pub(crate) update: bool,
    /// Vorhandene Saetze lassen sich bearbeiten.
    pub(crate) edit: bool,
    pub(crate) delete: bool,
}

/// Rechte fuer die laufende Anfrage. Ohne Rollen und fuer Administratoren schraenkt nichts ein.
pub(crate) struct Rights {
    access: Option<Arc<Access>>,
    ddic: Arc<DataDictionary>,
    store: Arc<dyn DraftDataStore>,
}

impl Rights {
    pub(crate) async fn of(state: &AppState) -> Result<Self, ODataError> {
        let access = if state.config.roles {
            let access = crate::access::current(state)
                .await
                .map_err(|error| ODataError::from_store(error.into()))?;
            (!access.is_admin()).then_some(access)
        } else {
            None
        };
        Ok(Self {
            access,
            ddic: state.ddic(),
            store: state.store.clone(),
        })
    }

    fn scope(&self, spec: &EntitySpec, right: Right) -> Scope {
        match &self.access {
            Some(access) => access.scope(&self.ddic, spec.name(), right),
            None => Scope::All,
        }
    }

    // -- Lesen ----------------------------------------------------------------

    pub(crate) fn rows(&self, spec: &EntitySpec) -> Rows {
        match self.scope(spec, Right::Read) {
            Scope::None => Rows::None,
            Scope::All => Rows::All,
            Scope::Owners(users) => {
                let path = self.owner_path(spec);
                let owners = users
                    .iter()
                    .map(|user| Expr::BinaryOp {
                        op: BinOp::Eq,
                        left: Box::new(Expr::Path(path.clone())),
                        right: Box::new(Expr::Guid(user.to_string())),
                    })
                    .collect();
                Rows::Where(any_of(owners))
            }
        }
    }

    /// Liest der Benutzer jeden Satz der Entitaet?
    pub(crate) fn reads_all(&self, spec: &EntitySpec) -> bool {
        self.scope(spec, Right::Read) == Scope::All
    }

    /// Vor dem Lesen eines einzelnen Satzes: Ohne jedes Leserecht 403, auch wenn es den Satz nicht
    /// gibt. Sonst verriete die Antwort, welche Schluessel vergeben sind.
    pub(crate) fn enter(&self, spec: &EntitySpec) -> Result<(), ODataError> {
        match self.scope(spec, Right::Read) {
            Scope::None => Err(denied(spec, Right::Read)),
            _ => Ok(()),
        }
    }

    /// Ergaenzt den Filter einer direkt gelesenen Liste. Ohne Leserecht 403.
    pub(crate) fn filter_list(
        &self,
        spec: &EntitySpec,
        filter: Option<Expr>,
    ) -> Result<Option<Expr>, ODataError> {
        match self.rows(spec) {
            Rows::None => Err(denied(spec, Right::Read)),
            Rows::All => Ok(filter),
            Rows::Where(condition) => Ok(Some(and_filter(filter, condition))),
        }
    }

    /// Pfad vom Satz zu dem Benutzer, dem der oberste Satz der Komposition gehoert.
    fn owner_path(&self, spec: &EntitySpec) -> Vec<String> {
        let mut path = Vec::new();
        let mut entity = spec.name();
        while let Some(parent) = self.ddic.owning_relationship(entity) {
            path.push(parent.many_property().to_string());
            entity = parent.one();
        }
        path.push(owner_column(entity));
        path
    }

    /// Prueft Filter und Sortierung und begrenzt jedes `$expand` auf lesbare Saetze.
    pub(crate) fn restrict(
        &self,
        spec: &EntitySpec,
        query: &ODataQuery,
    ) -> Result<ODataQuery, ODataError> {
        let mut query = query.clone();
        if self.access.is_none() {
            return Ok(query);
        }
        if let Some(filter) = &query.filter {
            self.check_expression(spec, filter)?;
        }
        for item in &query.orderby {
            let path: Vec<String> = item.property.split('/').map(str::to_string).collect();
            self.check_path(spec, &path)?;
        }
        for item in &mut query.expand {
            let name = item.navigation_property.as_str();
            if DRAFT_PROPERTIES.contains(&name) {
                continue;
            }
            let target = match spec.field_by_name(name) {
                Some(FieldSpec::Lookup { entity, .. }) => self.ddic.active_entity(entity),
                _ => None,
            };
            let Some(target) = target else {
                return Err(ODataError::bad_request(format!(
                    "'{name}' is not a navigation property of '{}'",
                    spec.name()
                )));
            };
            let rows = if self.same_tree(spec, name, target) {
                Rows::All
            } else {
                self.rows(target)
            };
            let nested = &mut item.nested_query;
            **nested = match rows {
                Rows::None => ODataQuery {
                    filter: Some(Expr::Bool(false)),
                    select: std::mem::take(&mut nested.select),
                    count: nested.count,
                    ..Default::default()
                },
                Rows::All => self.restrict(target, nested)?,
                Rows::Where(condition) => {
                    let mut nested = self.restrict(target, nested)?;
                    nested.filter = Some(and_filter(nested.filter, condition));
                    nested
                }
            };
        }
        Ok(query)
    }

    /// Gehoeren beide Enden der Navigation zur selben Komposition? Dann ist das Ziel lesbar, wenn
    /// der Satz es ist.
    pub(crate) fn same_tree(&self, spec: &EntitySpec, name: &str, target: &EntitySpec) -> bool {
        let is_parent = self
            .ddic
            .owning_relationship(spec.name())
            .is_some_and(|r| r.many_property() == name && r.one() == target.name());
        is_parent
            || self
                .ddic
                .owned_children(spec.name())
                .any(|r| r.one_field_opt() == Some(name) && r.many() == target.name())
    }

    fn check_expression(&self, spec: &EntitySpec, expression: &Expr) -> Result<(), ODataError> {
        let mut result = Ok(());
        visit_expression(&self.ddic, spec, expression, None, &mut |from, name, to| {
            if result.is_ok() {
                result = self.check_hop(from, name, to);
            }
        });
        result
    }

    pub(crate) fn check_path(&self, spec: &EntitySpec, path: &[String]) -> Result<(), ODataError> {
        let mut result = Ok(());
        visit_path(&self.ddic, spec, path, &mut |from, name, to| {
            if result.is_ok() {
                result = self.check_hop(from, name, to);
            }
        });
        result
    }

    /// Ueber eine Verknuepfung filtern oder sortieren darf nur, wer dort alles lesen darf. Sonst
    /// liessen sich Werte durch Ausprobieren erraten.
    fn check_hop(&self, from: &EntitySpec, name: &str, to: &EntitySpec) -> Result<(), ODataError> {
        if self.same_tree(from, name, to) || self.scope(to, Right::Read) == Scope::All {
            return Ok(());
        }
        Err(forbidden(format!(
            "Filtern, Sortieren und Auswerten über '{}.{name}' braucht das Leserecht für alle \
             Sätze von '{}'",
            from.name(),
            to.name()
        )))
    }

    /// Darf der Benutzer diesen Satz lesen? Sonst 404, als gaebe es ihn nicht.
    pub(crate) async fn readable(
        &self,
        spec: &EntitySpec,
        record: &DataRecord,
    ) -> Result<(), ODataError> {
        match self.scope(spec, Right::Read) {
            Scope::All => Ok(()),
            Scope::None => Err(denied(spec, Right::Read)),
            Scope::Owners(users) => {
                let (root, root_record) = self.root(spec, record).await?;
                if owned_by(&users, owner(&root, &root_record)) {
                    return Ok(());
                }
                let version = if record.is_active_entity() {
                    "active"
                } else {
                    "draft"
                };
                let path = format!("{}/{version}/{}", spec.setname(), record.id());
                Err(ODataError::from_store(StoreError::not_found(path)))
            }
        }
    }

    /// Oberster Satz der Komposition im selben Entwurfszustand.
    async fn root(
        &self,
        spec: &EntitySpec,
        record: &DataRecord,
    ) -> Result<(EntitySpec, DataRecord), ODataError> {
        let (mut spec, mut record) = (spec.clone(), record.clone());
        while self.ddic.owning_relationship(spec.name()).is_some() {
            let active = record.is_active_entity();
            let reference = self.parent_column(&spec).and_then(|name| record.get(&name));
            (spec, record) = self.parent(&spec, reference, active).await?;
        }
        Ok((spec, record))
    }

    /// Spalte, die auf den uebergeordneten Satz der Komposition zeigt.
    fn parent_column(&self, spec: &EntitySpec) -> Option<String> {
        let parent = self.ddic.owning_relationship(spec.name())?;
        Some(self.ddic.fk_column(parent.one(), parent.many_property()))
    }

    async fn parent(
        &self,
        spec: &EntitySpec,
        reference: Option<Value>,
        active: bool,
    ) -> Result<(EntitySpec, DataRecord), ODataError> {
        let missing = || {
            ODataError::bad_request(format!(
                "'{}' ohne übergeordneten Satz ist nicht erlaubt",
                spec.name()
            ))
        };
        let parent = self
            .ddic
            .owning_relationship(spec.name())
            .and_then(|relationship| self.ddic.active_entity(relationship.one()))
            .ok_or_else(missing)?;
        let reference = reference.as_ref().and_then(Value::as_str);
        let id = KeyValue::parse(reference.ok_or_else(missing)?);
        let key = EntityKey::new(id, active || !parent.draft_enabled());
        let record = self.read(parent, &key).await?;
        Ok((parent.clone(), record))
    }

    async fn read(&self, spec: &EntitySpec, key: &EntityKey) -> Result<DataRecord, ODataError> {
        self.store
            .read_entity(&spec.setname(), key, &ODataQuery::new())
            .await
            .map_err(ODataError::from_store)
    }

    // -- Oberflaeche ----------------------------------------------------------

    /// Hat der Benutzer das Recht fuer wenigstens einen denkbaren Satz? Danach richtet sich nur,
    /// was die Oberflaeche anbietet.
    pub(crate) fn offers(&self, spec: &EntitySpec, right: Right) -> bool {
        self.scope(spec, right) != Scope::None
    }

    pub(crate) fn offered_changes(&self, spec: &EntitySpec) -> Changes {
        let mut root = spec;
        while let Some(parent) = self
            .ddic
            .owning_relationship(root.name())
            .and_then(|relationship| self.ddic.active_entity(relationship.one()))
        {
            root = parent;
        }
        let create = self.offers(root, Right::Create);
        let edit = self.offers(root, Right::Update);
        // Einen neuen Satz fuellt aus, wer ihn anlegen darf, samt untergeordneten Saetzen.
        let update = create || edit;
        if root.name() == spec.name() {
            let delete = self.offers(root, Right::Delete);
            Changes {
                create,
                update,
                edit,
                delete,
            }
        } else {
            Changes {
                create: update,
                update,
                edit: update,
                delete: update,
            }
        }
    }

    // -- Schreiben ------------------------------------------------------------

    /// Prueft das Recht am vorhandenen Satz `key`.
    pub(crate) async fn check(
        &self,
        spec: &EntitySpec,
        key: &EntityKey,
        right: Right<'_>,
    ) -> Result<(), ODataError> {
        if self.access.is_none() {
            return Ok(());
        }
        self.enter(spec)?;
        let record = self.read(spec, key).await?;
        self.readable(spec, &record).await?;
        self.check_record(spec, &record, right).await
    }

    /// Wie [`Self::check`] fuer einen Satz, den der Benutzer lesen darf.
    pub(crate) async fn check_record(
        &self,
        spec: &EntitySpec,
        record: &DataRecord,
        right: Right<'_>,
    ) -> Result<(), ODataError> {
        self.check_change(spec, record, right, None).await
    }

    /// `new_owner` ist der `Owner`, den der Satz bekommen soll. Er muss wie der bisherige in der
    /// Stufe liegen. Bei Entwuerfen zaehlt zusaetzlich der aktive Satz, ohne ihn das Anlegen.
    async fn check_change(
        &self,
        spec: &EntitySpec,
        record: &DataRecord,
        right: Right<'_>,
        new_owner: Option<Option<Uuid>>,
    ) -> Result<(), ODataError> {
        if self.access.is_none() {
            return Ok(());
        }
        if record.is_active_entity() && self.scope(spec, right) == Scope::All {
            return Ok(());
        }
        let (root, root_record) = self.root(spec, record).await?;
        let is_root = root.name() == spec.name();
        let mut right = if is_root { right } else { Right::Update };
        let mut owners = vec![owner(&root, &root_record)];
        owners.extend(new_owner);
        if !root_record.is_active_entity() {
            if is_root && right == Right::Delete && is_own_draft(&root_record) {
                return Ok(());
            }
            let active = EntityKey::new(root_record.id(), true);
            let edited = match self
                .store
                .read_entity(&root.setname(), &active, &ODataQuery::new())
                .await
            {
                Ok(active) => {
                    owners.push(owner(&root, &active));
                    true
                }
                Err(StoreError::NotFound { .. }) => false,
                Err(error) => return Err(ODataError::from_store(error)),
            };
            if matches!(right, Right::Update | Right::Delete) {
                right = if edited { Right::Update } else { Right::Create };
            }
        }
        let allowed = match self.scope(&root, right) {
            Scope::None => false,
            Scope::All => true,
            Scope::Owners(users) => owners.into_iter().all(|owner| owned_by(&users, owner)),
        };
        if allowed {
            Ok(())
        } else {
            Err(denied(&root, right))
        }
    }

    /// Darf der Benutzer einen Satz mit diesen Werten anlegen? `body` ist die Fassung fuer den
    /// Store, mit Schluessel unter `ID` und Entwurfszustand.
    pub(crate) async fn check_create(
        &self,
        spec: &EntitySpec,
        body: &Value,
    ) -> Result<(), ODataError> {
        if self.access.is_none() {
            return Ok(());
        }
        // Ein vorhandener Satz mit diesem Schluessel wuerde ueberschrieben oder verdeckt.
        if let Some(id) = body["ID"].as_str() {
            for active in [true, false] {
                if !active && !spec.draft_enabled() {
                    continue;
                }
                let key = EntityKey::new(KeyValue::parse(id), active);
                match self
                    .store
                    .read_entity(&spec.setname(), &key, &ODataQuery::new())
                    .await
                {
                    Ok(record) => self.check_record(spec, &record, Right::Update).await?,
                    Err(StoreError::NotFound { .. }) => {}
                    Err(error) => return Err(ODataError::from_store(error)),
                }
            }
        }
        if let Some(column) = self.parent_column(spec) {
            let active = !spec.draft_enabled() || body["IsActiveEntity"] == Value::Bool(true);
            return self
                .check_parent(spec, body.get(&column).cloned(), active)
                .await;
        }
        match self.scope(spec, Right::Create) {
            Scope::All => Ok(()),
            Scope::Owners(users) => match body.get(owner_column(spec.name())) {
                // Ohne Angabe traegt der Server den Benutzer selbst ein.
                None | Some(Value::Null) => Ok(()),
                Some(Value::String(text)) if text.is_empty() => Ok(()),
                Some(owner) if owned_by(&users, uuid(owner)) => Ok(()),
                Some(_) => Err(denied(spec, Right::Create)),
            },
            Scope::None => Err(denied(spec, Right::Create)),
        }
    }

    /// Einen Satz unter diesen uebergeordneten zu haengen heisst, ihn zu aendern.
    async fn check_parent(
        &self,
        spec: &EntitySpec,
        reference: Option<Value>,
        active: bool,
    ) -> Result<(), ODataError> {
        if let Some(parent) = self
            .ddic
            .owning_relationship(spec.name())
            .and_then(|relationship| self.ddic.active_entity(relationship.one()))
        {
            self.enter(parent)?;
        }
        let (parent, record) = self.parent(spec, reference, active).await?;
        self.readable(&parent, &record).await?;
        self.check_record(&parent, &record, Right::Update).await
    }

    pub(crate) async fn check_patch(
        &self,
        spec: &EntitySpec,
        key: &EntityKey,
        body: &Value,
    ) -> Result<(), ODataError> {
        if self.access.is_none() {
            return Ok(());
        }
        self.enter(spec)?;
        let record = self.read(spec, key).await?;
        self.readable(spec, &record).await?;
        self.check_patch_record(spec, &record, body).await
    }

    /// Wie [`Self::check_patch`] fuer einen Satz, den der Benutzer lesen darf.
    pub(crate) async fn check_patch_record(
        &self,
        spec: &EntitySpec,
        record: &DataRecord,
        body: &Value,
    ) -> Result<(), ODataError> {
        if let Some(column) = self.parent_column(spec) {
            self.check_record(spec, record, Right::Update).await?;
            return match body.get(&column) {
                Some(parent) => {
                    let active = record.is_active_entity();
                    self.check_parent(spec, Some(parent.clone()), active).await
                }
                None => Ok(()),
            };
        }
        let new_owner = body.get(owner_column(spec.name())).map(uuid);
        self.check_change(spec, record, Right::Update, new_owner)
            .await
    }

    /// Eigenen Entwurf darf der Benutzer auch dann verwerfen, wenn er den Satz nicht mehr lesen
    /// darf. Untergeordnete Saetze gehoeren zum Entwurf darueber.
    pub(crate) async fn is_own_draft(&self, spec: &EntitySpec, key: &EntityKey) -> bool {
        self.access.is_some()
            && !key.is_active_entity
            && self.parent_column(spec).is_none()
            && self
                .read(spec, key)
                .await
                .is_ok_and(|record| is_own_draft(&record))
    }
}

fn is_own_draft(record: &DataRecord) -> bool {
    record
        .draft_admin_data()
        .is_some_and(|draft| draft.in_process_by_user == current_principal())
}

/// Ein Benutzer gehoert sich selbst, unabhaengig davon, wer ihn angelegt hat.
fn owner_column(entity: &str) -> String {
    if entity == SYSTEM_USER {
        "ID".into()
    } else {
        fk_column(OWNER)
    }
}

fn owner(spec: &EntitySpec, record: &DataRecord) -> Option<Uuid> {
    uuid(&record.get(&owner_column(spec.name()))?)
}

fn uuid(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?).ok()
}

fn owned_by(users: &HashSet<Uuid>, owner: Option<Uuid>) -> bool {
    owner.is_some_and(|owner| users.contains(&owner))
}

/// Oder-Verknuepfung als ausgeglichener Baum: Datenbanken begrenzen die Tiefe eines Ausdrucks.
fn any_of(mut parts: Vec<Expr>) -> Expr {
    match parts.len() {
        0 => Expr::Bool(false),
        1 => parts.remove(0),
        len => {
            let right = parts.split_off(len / 2);
            Expr::BinaryOp {
                op: BinOp::Or,
                left: Box::new(any_of(parts)),
                right: Box::new(any_of(right)),
            }
        }
    }
}

fn denied(spec: &EntitySpec, right: Right) -> ODataError {
    let right = match right {
        Right::Read => "lesen".to_string(),
        Right::Create => "anlegen".to_string(),
        Right::Update => "ändern".to_string(),
        Right::Delete => "löschen".to_string(),
        Right::Action(name) => format!("Aktion '{name}' ausführen"),
    };
    forbidden(format!("Keine Berechtigung für '{}': {right}", spec.name()))
}

fn forbidden(message: String) -> ODataError {
    ODataError::from_store(StoreError::Forbidden(message))
}

/// Meldet jede Navigation am Anfang des Pfads als (Quelle, Name, Ziel) und liefert die letzte
/// erreichte Entitaet.
pub(crate) fn visit_path<'a>(
    ddic: &'a DataDictionary,
    spec: &'a EntitySpec,
    path: &[String],
    visit: &mut dyn FnMut(&EntitySpec, &str, &EntitySpec),
) -> &'a EntitySpec {
    let mut current = spec;
    for name in path {
        let Some(FieldSpec::Lookup { entity, .. }) = current.field_by_name(name) else {
            break;
        };
        let Some(target) = ddic.active_entity(entity) else {
            break;
        };
        visit(current, name, target);
        current = target;
    }
    current
}

/// [`visit_path`] fuer alle Pfade eines Ausdrucks. `variable` ist die Variable des umgebenden
/// Lambda-Ausdrucks mit ihrer Entitaet.
pub(crate) fn visit_expression(
    ddic: &DataDictionary,
    spec: &EntitySpec,
    expr: &Expr,
    variable: Option<(&str, &EntitySpec)>,
    visit: &mut dyn FnMut(&EntitySpec, &str, &EntitySpec),
) {
    match expr {
        Expr::Path(path) => match (path.split_first(), variable) {
            (Some((head, rest)), Some((name, element))) if head == name => {
                visit_path(ddic, element, rest, visit);
            }
            _ => {
                visit_path(ddic, spec, path, visit);
            }
        },
        Expr::FunctionCall { args, .. } => {
            for arg in args {
                visit_expression(ddic, spec, arg, variable, visit);
            }
        }
        Expr::UnaryNot(inner) => visit_expression(ddic, spec, inner, variable, visit),
        Expr::BinaryOp { left, right, .. } => {
            visit_expression(ddic, spec, left, variable, visit);
            visit_expression(ddic, spec, right, variable, visit);
        }
        Expr::Lambda {
            collection,
            var,
            predicate,
            ..
        } => {
            let element = visit_path(ddic, spec, collection, visit);
            visit_expression(ddic, spec, predicate, Some((var, element)), visit);
        }
        Expr::Identifier(_)
        | Expr::String(_)
        | Expr::Number(_)
        | Expr::DateTime(_)
        | Expr::Bool(_)
        | Expr::Guid(_)
        | Expr::Null => {}
    }
}

#[cfg(test)]
mod tests;
