//! Smalltalk-Klassen als Alternative zu Rhai-Skript-Hooks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use data_store::{DataRecord, EntityKey, ReadHooks, StoreError};
use odata::query::ODataQuery;
use serde_json::{Value, json};
use smalltalk_hooks::{SmalltalkError, SmalltalkHooks};
use spec::data_dictionary::DataDictionary;
use tracing::trace;

use crate::availability::Availability;
use crate::extension::{
    ActionError, ActionHandler, BoundAction, Extension, HeaderButton, script_entity,
};
use crate::hook::{CurrentRecords, Extender, Hook, HookError, Operation};
use crate::proxy::{ProxyExtension, Upstreams};
use crate::script_store::StoreAccess;

/// Skripte laufen synchron. Der Server-Thread gibt seine uebrigen Aufgaben vorher ab, damit
/// ein langsames Skript keine anderen Anfragen aufhaelt.
pub(crate) fn run_script<T>(access: Option<StoreAccess>, script: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    let script = || match access {
        Some(access) => smalltalk_hooks::with_store(Arc::new(access), script),
        None => script(),
    };
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(script),
        _ => script(),
    }
}

fn op_name(op: Operation) -> &'static str {
    match op {
        Operation::Create => "create",
        Operation::Patch => "patch",
        Operation::Delete => "delete",
        Operation::Read => "read",
        Operation::DraftEdit => "draft_edit",
        Operation::DraftActivate => "draft_activate",
        Operation::DraftPrepare => "draft_prepare",
    }
}

fn key_value(key: &EntityKey) -> Value {
    json!({"ID": key.id.to_string(), "IsActiveEntity": key.is_active_entity})
}

fn script_err(error: SmalltalkError) -> HookError {
    HookError::Hook(report_script_error(&error))
}

/// Text fuer die Oberflaeche. Programmierfehler stehen zusaetzlich mit der Aufrufkette im Log.
pub(crate) fn report_script_error(error: &SmalltalkError) -> String {
    let raw = error.to_string();
    let message = smalltalk_user_message(&raw);
    if !raw.contains(USER_ERROR) {
        tracing::error!("{message}{}", call_chain(&raw));
    }
    message
}

/// Stammt die Meldung aus `self error:`, also vom Verfasser des Skripts?
pub(crate) fn is_user_error(error: &SmalltalkError) -> bool {
    error.to_string().contains(USER_ERROR)
}

/// Kennzeichnet Meldungen aus `self error:`.
const USER_ERROR: &str = "Smalltalk error: ";
const STACK: &str = "\nSmalltalk stack";

/// Meldungen aus `self error:` unveraendert, alle anderen mit der Methode, in der sie auftraten.
/// Aufbau: `Link.beforePatch:: Runtime: Text\nSmalltalk stack ...`.
fn smalltalk_user_message(message: &str) -> String {
    if let Some((_, detail)) = message.split_once(USER_ERROR) {
        return detail
            .split('\n')
            .next()
            .unwrap_or(detail)
            .trim()
            .to_string();
    }
    let message = message.split(STACK).next().unwrap_or(message).trim();
    match message.split_once(":: ") {
        Some((method, detail)) => format!(
            "Skriptfehler in {method}: {}",
            detail.strip_prefix("Runtime: ").unwrap_or(detail)
        ),
        None => message.to_string(),
    }
}

/// Die Aufrufkette ohne Empfaenger und Argumente, denn die koennen Nutzdaten enthalten.
fn call_chain(message: &str) -> String {
    let Some((_, stack)) = message.split_once(STACK) else {
        return String::new();
    };
    stack
        .lines()
        .filter(|line| line.starts_with("  at "))
        .map(|line| format!("\n{}", line.split(": send ").next().unwrap_or(line)))
        .collect()
}

fn record_to_value(record: &DataRecord) -> Result<Value, HookError> {
    serde_json::to_value(record)
        .map_err(|error| HookError::Store(StoreError::Serialize(error.to_string())))
}

fn record_from_value(value: &Value) -> Result<DataRecord, HookError> {
    Ok(DataRecord::from_json(value)?)
}

pub struct SmalltalkHook {
    hooks: Arc<SmalltalkHooks>,
    ddic: Arc<DataDictionary>,
}

impl SmalltalkHook {
    fn run<T>(&self, store: &Extender, script: impl FnOnce() -> T) -> T {
        run_script(
            StoreAccess::new(store.outermost(), self.ddic.clone()),
            script,
        )
    }
}

#[async_trait::async_trait]
impl Hook for SmalltalkHook {
    fn read_hooks(&self, set_name: &str) -> ReadHooks {
        let (before, after) = self.hooks.read_events(script_entity(set_name));
        ReadHooks { before, after }
    }

    async fn before(
        &self,
        store: &Extender,
        set_name: &str,
        op: Operation,
        value: &mut Value,
    ) -> Result<(), HookError> {
        self.run(store, || {
            self.hooks
                .before(script_entity(set_name), op_name(op), value)
        })
        .map_err(script_err)
    }

    async fn before_with_current(
        &self,
        store: &Extender,
        set_name: &str,
        op: Operation,
        key: Option<&EntityKey>,
        value: &mut Value,
        current: &CurrentRecords,
    ) -> Result<(), HookError> {
        let current = json!({
            "active": current.active.as_ref().map(record_to_value).transpose()?,
            "draft": current.draft.as_ref().map(record_to_value).transpose()?,
        });
        let patch = self
            .run(store, || {
                self.hooks.before_operation(
                    script_entity(set_name),
                    op_name(op),
                    value,
                    key.map(key_value),
                    Some(&current),
                )
            })
            .map_err(script_err)?;
        // Der Payload enthaelt hier nur den Schluessel. Aenderungen am Datensatz muessen
        // deshalb im Entwurf stehen, bevor der Store ihn aktiviert.
        if let (Some(patch), Some(key)) = (patch, key) {
            let draft = EntityKey::new(key.id.clone(), false);
            store.raw().patch_entity(set_name, &draft, &patch).await?;
        }
        Ok(())
    }

    async fn after(
        &self,
        store: &Extender,
        set_name: &str,
        op: Operation,
        value: &mut DataRecord,
    ) -> Result<(), HookError> {
        let mut payload = record_to_value(value)?;
        if op == Operation::Read {
            self.run(store, || {
                self.hooks
                    .after_read(script_entity(set_name), "entity", None, None, &mut payload)
            })
            .map_err(script_err)?;
        } else {
            self.run(store, || {
                self.hooks
                    .after(script_entity(set_name), op_name(op), &mut payload)
            })
            .map_err(script_err)?;
        }
        *value = record_from_value(&payload)?;
        Ok(())
    }

    async fn before_read(
        &self,
        store: &Extender,
        set_name: &str,
        key: Option<&EntityKey>,
        query: &mut ODataQuery,
    ) -> Result<(), HookError> {
        let mut value = serde_json::to_value(&*query)
            .map_err(|error| HookError::Store(StoreError::Serialize(error.to_string())))?;
        self.run(store, || {
            self.hooks
                .before_read(script_entity(set_name), key.map(key_value), &mut value)
        })
        .map_err(script_err)?;
        *query = serde_json::from_value(value)
            .map_err(|error| HookError::Hook(format!("{set_name}.before_read: query: {error}")))?;
        Ok(())
    }

    async fn after_read_list(
        &self,
        store: &Extender,
        set_name: &str,
        records: &mut Vec<DataRecord>,
    ) -> Result<(), HookError> {
        let mut payload = Value::Array(
            records
                .iter()
                .map(record_to_value)
                .collect::<Result<Vec<_>, _>>()?,
        );
        self.run(store, || {
            self.hooks
                .after_read(script_entity(set_name), "list", None, None, &mut payload)
        })
        .map_err(script_err)?;
        let Value::Array(items) = payload else {
            return Err(HookError::Hook("after_read: Liste erwartet".into()));
        };
        *records = items
            .iter()
            .map(record_from_value)
            .collect::<Result<_, _>>()?;
        Ok(())
    }

    async fn after_property(
        &self,
        store: &Extender,
        set_name: &str,
        key: &EntityKey,
        property: &str,
        value: &mut Value,
    ) -> Result<(), HookError> {
        self.run(store, || {
            self.hooks.after_read(
                script_entity(set_name),
                "property",
                Some(key_value(key)),
                Some(property),
                value,
            )
        })
        .map_err(script_err)
    }
}

/// Spaltennamen je Entitaet; Beziehungen erscheinen im Datensatz als `<name>_ID`.
fn field_names(ddic: &DataDictionary) -> BTreeMap<String, Vec<String>> {
    ddic.entities()
        .iter()
        .map(|entity| {
            let mut names = BTreeSet::from(["ID".to_string(), "IsActiveEntity".to_string()]);
            names.extend(entity.fields().filter_map(|field| match field {
                spec::FieldSpec::Lookup {
                    collection: true, ..
                } => None,
                spec::FieldSpec::Lookup { .. } => Some(field.with_id_suffix()),
                _ => Some(field.name().to_string()),
            }));
            (entity.name().to_string(), names.into_iter().collect())
        })
        .collect()
}

pub struct SmalltalkExtension {
    hooks: Arc<SmalltalkHooks>,
    /// Aktiviertes Dictionary fuer den Datenzugriff der Skripte.
    ddic: Arc<DataDictionary>,
    actions: Vec<BoundAction>,
}

impl SmalltalkExtension {
    pub fn new(hooks: SmalltalkHooks) -> Self {
        Self {
            hooks: Arc::new(hooks),
            ddic: Arc::default(),
            actions: Vec::new(),
        }
    }

    pub fn with_actions(mut self, ddic: &DataDictionary) -> anyhow::Result<Self> {
        self.hooks.set_fields(field_names(ddic))?;
        let mut active = ddic.clone();
        active.activate();
        self.ddic = Arc::new(active);
        for entity in ddic.entities() {
            let mut names = std::collections::HashSet::new();
            for action in entity.actions() {
                let mut chars = action.name.chars();
                anyhow::ensure!(
                    chars
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'),
                    "{}: ungueltiger Aktionsname '{}'",
                    entity.name(),
                    action.name
                );
                anyhow::ensure!(
                    names.insert(&action.name),
                    "{}: doppelte Aktion '{}'",
                    entity.name(),
                    action.name
                );
                anyhow::ensure!(
                    !action.label.trim().is_empty(),
                    "{}.{}: Beschriftung fehlt",
                    entity.name(),
                    action.name
                );
                let set = entity.setname();
                // Entitaeten ohne Smalltalk-Skript bedient ggf. eine andere Skriptsprache.
                if !self.hooks.has_script(entity.name()) {
                    continue;
                }
                anyhow::ensure!(
                    self.hooks.has_action(entity.name(), &action.name),
                    "{}: Methode action_{} fehlt",
                    entity.name(),
                    action.name
                );
                self.actions.push(BoundAction {
                    set: set.clone(),
                    name: action.name.clone(),
                    returns: Some(entity.name().to_string()),
                    handler: Arc::new(SmalltalkAction {
                        hooks: self.hooks.clone(),
                        set,
                        name: action.name.clone(),
                    }),
                    header: action.header.then(|| HeaderButton {
                        text: action.label.clone(),
                    }),
                    available_if: Availability::of(ddic, &entity, &action)?,
                });
            }
        }
        trace!("with actions returned okay");
        Ok(self)
    }
}

impl SmalltalkExtension {
    /// Weiterleitungen der `ddic.json`; `None`, wenn es keine gibt.
    pub fn proxies(&self, upstreams: &Upstreams) -> anyhow::Result<Option<ProxyExtension>> {
        ProxyExtension::new(self.hooks.clone(), self.ddic.clone(), upstreams)
    }
}

struct SmalltalkAction {
    hooks: Arc<SmalltalkHooks>,
    set: String,
    name: String,
}

#[async_trait::async_trait]
impl ActionHandler for SmalltalkAction {
    async fn invoke(&self, state: &crate::AppState, key: &EntityKey) -> Result<Value, ActionError> {
        if !key.is_active_entity {
            return Err(ActionError::Failed(
                "Aktionen sind nur fuer aktive Datensaetze erlaubt".into(),
            ));
        }
        let ddic = state.ddic();
        let entity = ddic
            .active_entity_by_setname(&self.set)
            .ok_or_else(|| ActionError::Failed(format!("Unbekanntes Set '{}'", self.set)))?;
        if entity.draft_enabled() {
            match state.store.read_sibling_entity(&self.set, key).await {
                Ok(_) => {
                    return Err(ActionError::Failed(
                        "Der Datensatz hat einen offenen Entwurf".into(),
                    ));
                }
                Err(StoreError::NotFound { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let record = state
            .store
            .read_entity(&self.set, key, &ODataQuery::new())
            .await?;
        let record =
            serde_json::to_value(record).map_err(|error| ActionError::Failed(error.to_string()))?;
        crate::availability::ensure_available(&ddic, entity, &self.name, &record)?;
        let access = StoreAccess::new(state.store.clone(), ddic.clone());
        let patch = run_script(access, || {
            self.hooks
                .action(script_entity(&self.set), &self.name, record)
        })
        .map_err(|error| ActionError::Failed(report_script_error(&error)))?;
        let patch = crate::extension::resolve_action_patch(&ddic, entity, patch)?;
        if patch.as_object().is_some_and(|fields| !fields.is_empty()) {
            state.store.patch_entity(&self.set, key, &patch).await?;
        }
        let updated = state
            .store
            .read_entity(&self.set, key, &ODataQuery::new())
            .await?;
        serde_json::to_value(updated).map_err(|error| ActionError::Failed(error.to_string()))
    }
}

impl Extension for SmalltalkExtension {
    fn actions(&self) -> Vec<BoundAction> {
        self.actions.clone()
    }

    fn hooks(&self) -> Vec<Arc<dyn Hook>> {
        vec![Arc::new(SmalltalkHook {
            hooks: self.hooks.clone(),
            ddic: self.ddic.clone(),
        })]
    }

    fn status(&self) -> Option<(String, Value)> {
        Some(("smalltalk".to_string(), self.hooks.status()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smalltalk_error_text_is_user_friendly() {
        let raw = "Account.beforeDraftPrepare:: Runtime: Smalltalk error: Stadt ist nicht Hannover\nSmalltalk stack (innermost first):\n  at False>>ifFalse:";
        assert_eq!(smalltalk_user_message(raw), "Stadt ist nicht Hannover");
    }

    #[test]
    fn script_bugs_name_method_and_selector() {
        let raw = "Link.beforePatch:: Runtime: Link does not understand #foo:bar: (not found in its class hierarchy)\nSmalltalk stack (innermost first):\n  at Link>>baz: [ip 3]: send #foo:bar: to 'geheim'\n  at <script> [ip 12]: send #beforePatch: to a Link";
        assert_eq!(
            smalltalk_user_message(raw),
            "Skriptfehler in Link.beforePatch: Link does not understand #foo:bar: (not found in its class hierarchy)"
        );
        assert_eq!(
            call_chain(raw),
            "\n  at Link>>baz: [ip 3]\n  at <script> [ip 12]"
        );
    }

    #[test]
    fn hook_error_does_not_prefix_audit() {
        let error: StoreError = HookError::Hook("Stadt ist nicht Hannover".to_string()).into();
        assert_eq!(error.to_string(), "Conflict: Stadt ist nicht Hannover");
    }
}
