//! Datenzugriff fuer Smalltalk-Skripte. Lesen und Schreiben laufen durch den aeussersten
//! Store, also mit allen Hooks der Ziel-Entitaet und mit dem Benutzer der Anfrage.

use std::future::Future;
use std::sync::Arc;

use data_store::{DraftDataStore, EntityKey, StoreError, Transaction, key::KeyValue};
use odata::query::{BinOp, Expr, ODataQuery};
use serde_json::{Value, json};
use smalltalk_hooks::ScriptStore;
use spec::{EntitySpec, data_dictionary::DataDictionary};
use tokio::runtime::Handle;

use crate::system_user::CURRENT_USER;

/// So viele Skripte duerfen sich ueber `find`, `save` und `delete` gegenseitig ausloesen.
const MAX_DEPTH: usize = 10;

tokio::task_local! {
    /// Verschachtelungstiefe der Skripte in der laufenden Anfrage.
    static DEPTH: usize;
}

/// Gilt fuer genau einen Skriptaufruf: Benutzer, Tiefe und Transaktion stammen aus der Task, die ihn
/// startet, denn das Skript laeuft in einem eigenen Thread.
pub(crate) struct StoreAccess {
    store: Arc<dyn DraftDataStore>,
    /// Aktiviertes Dictionary.
    ddic: Arc<DataDictionary>,
    handle: Handle,
    user: Option<String>,
    depth: usize,
    transaction: Option<Transaction>,
}

impl StoreAccess {
    /// `None` ausserhalb einer Tokio-Runtime.
    pub(crate) fn new(store: Arc<dyn DraftDataStore>, ddic: Arc<DataDictionary>) -> Option<Self> {
        Some(Self {
            store,
            ddic,
            handle: Handle::try_current().ok()?,
            user: CURRENT_USER.try_with(Clone::clone).ok().flatten(),
            depth: DEPTH.try_with(|depth| *depth).unwrap_or(0),
            transaction: Transaction::current(),
        })
    }

    fn run<T>(&self, access: impl Future<Output = Result<T, StoreError>>) -> Result<T, String> {
        if self.depth >= MAX_DEPTH {
            return Err(format!(
                "Skripte loesen sich gegenseitig aus, mehr als {MAX_DEPTH} Ebenen"
            ));
        }
        let access = DEPTH.scope(self.depth + 1, access);
        let access = Transaction::scope_optional(self.transaction.clone(), access);
        self.handle
            .block_on(CURRENT_USER.scope(self.user.clone(), access))
            .map_err(|error| match error {
                // Meldungen aus Skripten und Pruefungen ohne den technischen Zusatz.
                StoreError::Conflict(message) | StoreError::Forbidden(message) => message,
                error => error.to_string(),
            })
    }

    fn entity(&self, name: &str) -> Result<&EntitySpec, String> {
        self.ddic
            .active_entity(name)
            .ok_or_else(|| format!("Unbekannte Entitaet '{name}'"))
    }

    async fn read(&self, set: &str, key: &EntityKey) -> Result<Value, StoreError> {
        let record = self.store.read_entity(set, key, &ODataQuery::new()).await?;
        serde_json::to_value(record).map_err(|error| StoreError::Serialize(error.to_string()))
    }
}

fn active_key(id: &str) -> EntityKey {
    EntityKey::new_active(id)
}

fn equals(field: &str, value: &Value) -> Result<Expr, String> {
    let right = match value {
        Value::Null => Expr::Null,
        Value::Bool(value) => Expr::Bool(*value),
        Value::Number(value) => Expr::Number(
            value
                .as_f64()
                .ok_or_else(|| format!("Zahl nicht darstellbar: {value}"))?,
        ),
        // Schluessel werden in einheitlicher Schreibweise verglichen.
        Value::String(value) if field == "ID" || field.ends_with("_ID") => {
            return Ok(KeyValue::parse(value).equals_filter(field));
        }
        Value::String(value) => Expr::String(value.clone()),
        other => return Err(format!("Suchwert nicht erlaubt: {other}")),
    };
    Ok(binary(BinOp::Eq, Expr::Identifier(field.into()), right))
}

fn binary(op: BinOp, left: Expr, right: Expr) -> Expr {
    Expr::BinaryOp {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

impl ScriptStore for StoreAccess {
    fn find(
        &self,
        entity: &str,
        conditions: &[(String, Value)],
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let entity = self.entity(entity)?;
        let mut filters = conditions
            .iter()
            .map(|(field, value)| equals(field, value))
            .collect::<Result<Vec<_>, _>>()?;
        // Ohne diesen Filter verdeckt ein offener Entwurf den aktiven Satz.
        if entity.draft_enabled() {
            filters.push(equals("IsActiveEntity", &json!(true))?);
        }
        let mut query = ODataQuery::new();
        query.filter = filters
            .into_iter()
            .reduce(|left, right| binary(BinOp::And, left, right));
        query.top = Some(u32::try_from(limit).map_err(|error| error.to_string())?);
        let set = entity.setname();
        let records = self.run(self.store.get_collection(&set, &query))?;
        records
            .iter()
            .map(|record| serde_json::to_value(record).map_err(|error| error.to_string()))
            .collect()
    }

    fn create(&self, entity: &str, record: &Value) -> Result<Value, String> {
        let entity = self.entity(entity)?;
        let mut record = record.clone();
        // Ein eigenes Schluesselfeld ist zugleich die ID des Satzes.
        if record.get("ID").is_none_or(Value::is_null) {
            if let Some(key) = entity
                .primary_key()
                .and_then(|key| record.get(key))
                .cloned()
            {
                record["ID"] = key;
            }
        }
        record["IsActiveEntity"] = json!(true);
        let set = entity.setname();
        self.run(async {
            let created = self.store.create_entity(&set, &record).await?;
            self.read(&set, &EntityKey::from(&created)).await
        })
    }

    fn patch(&self, entity: &str, id: &str, patch: &Value) -> Result<Value, String> {
        let set = self.entity(entity)?.setname();
        let key = active_key(id);
        self.run(async {
            self.store.patch_entity(&set, &key, patch).await?;
            self.read(&set, &key).await
        })
    }

    fn delete(&self, entity: &str, id: &str) -> Result<(), String> {
        let set = self.entity(entity)?.setname();
        self.run(crate::srv::delete_record(
            self.store.as_ref(),
            &self.ddic,
            &set,
            &active_key(id),
        ))
    }
}
