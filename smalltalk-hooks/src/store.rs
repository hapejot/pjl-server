//! Datenbankzugriff aus Skripten: `Entitaet find:is:`, `select:is:`, `save` und `delete`.
//! Die Smalltalk-Seite steht in `PjlEntity`, den Zugriff selbst liefert der Server.

use std::cell::RefCell;
use std::error::Error;
use std::sync::Arc;

use serde_json::{Map, Value as Json};
use st::memory::{SmalltalkClass, Value};

use crate::json::{array, to_smalltalk};
use crate::smalltalk_value_to_json;

type ResultValue = Result<Value, Box<dyn Error + Send + Sync>>;

/// Mehr Treffer sind ein Fehler; ein stilles Abschneiden wuerde Regeln verfaelschen.
pub const MAX_RECORDS: usize = 1_000;

/// Datenzugriff fuer Skripte. Alle Saetze sind aktive Datensaetze, `entity` ist der Name der
/// Entitaet ohne `Set`. Fehlertexte erscheinen beim Benutzer.
pub trait ScriptStore: Send + Sync {
    /// Saetze, in denen alle Felder den angegebenen Wert haben, hoechstens `limit`.
    fn find(
        &self,
        entity: &str,
        conditions: &[(String, Json)],
        limit: usize,
    ) -> Result<Vec<Json>, String>;
    /// Legt einen Satz an und liefert den gespeicherten Stand.
    fn create(&self, entity: &str, record: &Json) -> Result<Json, String>;
    /// Aendert einzelne Felder und liefert den gespeicherten Stand.
    fn patch(&self, entity: &str, id: &str, patch: &Json) -> Result<Json, String>;
    fn delete(&self, entity: &str, id: &str) -> Result<(), String>;
}

/// Alles, was die Primitives waehrend eines Aufrufs brauchen.
pub(crate) struct Call {
    pub(crate) input: Option<Value>,
    pub(crate) json: SmalltalkClass,
    pub(crate) store: Option<Arc<dyn ScriptStore>>,
}

thread_local! {
    /// Vom Server gesetzt, gilt im aufrufenden Thread.
    static STORE: RefCell<Option<Arc<dyn ScriptStore>>> = const { RefCell::new(None) };
    /// Gilt im Thread des Skripts; jeder Aufruf hat seinen eigenen.
    static CALL: RefCell<Option<Call>> = const { RefCell::new(None) };
}

/// Stellt den Skripten, die `script` startet, den Datenzugriff bereit.
pub fn with_store<T>(store: Arc<dyn ScriptStore>, script: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<dyn ScriptStore>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            STORE.with(|current| current.replace(previous));
        }
    }
    let _restore = Restore(STORE.with(|current| current.replace(Some(store))));
    script()
}

pub(crate) fn current_store() -> Option<Arc<dyn ScriptStore>> {
    STORE.with(|store| store.borrow().clone())
}

pub(crate) fn enter(call: Call) {
    CALL.with(|current| current.replace(Some(call)));
}

/// Der Kontext des Ereignisses, von Rust aufgebaut.
pub(crate) fn input(_: &Value, _: &[Value]) -> ResultValue {
    Ok(CALL
        .with(|call| {
            call.borrow_mut()
                .as_mut()
                .and_then(|call| call.input.take())
        })
        .unwrap_or(Value::Nil))
}

/// Der Text erscheint wie bei `self error:` beim Benutzer.
fn failed(message: impl std::fmt::Display) -> Box<dyn Error + Send + Sync> {
    format!("Smalltalk error: {message}").into()
}

fn access() -> Result<(Arc<dyn ScriptStore>, SmalltalkClass), Box<dyn Error + Send + Sync>> {
    CALL.with(|call| {
        let call = call.borrow();
        let call = call
            .as_ref()
            .ok_or_else(|| failed("Datenzugriff nur waehrend eines Ereignisses"))?;
        let store = call
            .store
            .clone()
            .ok_or_else(|| failed("Hier ist kein Datenzugriff moeglich"))?;
        Ok((store, call.json.clone()))
    })
}

/// Die Klasse heisst wie die Entitaet.
fn entity_name(class: &Value) -> Result<&'static str, Box<dyn Error + Send + Sync>> {
    match class {
        Value::Class(class) => Ok(class.name()?),
        _ => Err(failed("Klasse einer Entitaet erwartet")),
    }
}

fn json(value: &Value) -> Result<Json, Box<dyn Error + Send + Sync>> {
    smalltalk_value_to_json(value).map_err(failed)
}

/// `{entity. fields. values. limit}`; ohne `limit` gilt [`MAX_RECORDS`].
pub(crate) fn find(_: &Value, args: &[Value]) -> ResultValue {
    let [entity, fields, values, limit] = args else {
        return Err("Pjl_Store_find: vier Argumente erwartet".into());
    };
    let (store, class) = access()?;
    let entity = entity_name(entity)?;
    let (Json::Array(fields), Json::Array(values)) = (json(fields)?, json(values)?) else {
        return Err("Pjl_Store_find: Felder und Werte als Array erwartet".into());
    };
    let conditions = fields
        .into_iter()
        .zip(values)
        .map(|(field, value)| match (field, value) {
            (Json::String(_), Json::Array(_) | Json::Object(_)) => {
                Err(failed("Suchwert muss Text, Zahl, Boolean oder nil sein"))
            }
            (Json::String(field), value) => Ok((field, value)),
            _ => Err(failed("Feldname als Text erwartet")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let limit = match limit {
        Value::Integer(limit) => Some(usize::try_from(*limit)?),
        _ => None,
    };
    let records = store
        .find(entity, &conditions, limit.unwrap_or(MAX_RECORDS + 1))
        .map_err(failed)?;
    if limit.is_none() && records.len() > MAX_RECORDS {
        return Err(failed(format!(
            "{entity}: mehr als {MAX_RECORDS} Treffer, bitte die Suche einschraenken"
        )));
    }
    Ok(array(
        records
            .iter()
            .map(|record| to_smalltalk(record, &class))
            .collect::<Result<_, _>>()?,
    ))
}

pub(crate) fn create(_: &Value, args: &[Value]) -> ResultValue {
    let [entity, record] = args else {
        return Err("Pjl_Store_create: zwei Argumente erwartet".into());
    };
    let (store, class) = access()?;
    let created = store
        .create(entity_name(entity)?, &json(record)?)
        .map_err(failed)?;
    Ok(to_smalltalk(&created, &class)?)
}

/// `{entity. base. patch}`; schreibt nur Felder, die sich von `base` unterscheiden.
pub(crate) fn patch(_: &Value, args: &[Value]) -> ResultValue {
    let [entity, base, patch] = args else {
        return Err("Pjl_Store_patch: drei Argumente erwartet".into());
    };
    let (store, class) = access()?;
    let stored = json(base)?;
    let Json::Object(patch) = json(patch)? else {
        return Ok(base.clone());
    };
    let changed: Map<_, _> = patch
        .into_iter()
        .filter(|(field, value)| stored.get(field).unwrap_or(&Json::Null) != value)
        .collect();
    if changed.is_empty() {
        return Ok(base.clone());
    }
    let updated = store
        .patch(entity_name(entity)?, id(&stored)?, &Json::Object(changed))
        .map_err(failed)?;
    Ok(to_smalltalk(&updated, &class)?)
}

pub(crate) fn delete(_: &Value, args: &[Value]) -> ResultValue {
    let [entity, base] = args else {
        return Err("Pjl_Store_delete: zwei Argumente erwartet".into());
    };
    let (store, _) = access()?;
    store
        .delete(entity_name(entity)?, id(&json(base)?)?)
        .map_err(failed)?;
    Ok(Value::Nil)
}

fn id(record: &Json) -> Result<&str, Box<dyn Error + Send + Sync>> {
    record["ID"]
        .as_str()
        .ok_or_else(|| failed("Der Datensatz hat keine ID"))
}
