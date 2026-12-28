//! Verweise: `..._ID` darf GUID, Name oder Pfad "Elternsatz/Name" des Zielsatzes sein.

use std::collections::{HashMap, HashSet};

use data_store::schema::{ColumnRole, Schema};
use data_store::{DraftDataStore, StoreError, key::KeyValue};
use serde_json::{Value, json};
use spec::data_dictionary::DataDictionary;
use spec::system_user::SYSTEM_USER_SET;
use spec::value_list::CODE_FIELD;

use super::match_fields::Transform;
use crate::srv::rights::Rights;

struct Target {
    has_draft: bool,
    /// Saetze, auf die dieser zeigt (ohne Benutzer), fuer Pfade ueber die Eltern.
    parents: Vec<(String, KeyValue)>,
}

/// Saetze je Text, fuer jede Funktion einmal abgelegt.
#[derive(Default)]
struct Texts(HashMap<(Transform, String), HashSet<KeyValue>>);

impl Texts {
    fn insert(&mut self, text: &str, id: &KeyValue) {
        for transform in [Transform::Exact, Transform::Lower, Transform::Upper] {
            let ids = self
                .0
                .entry((transform, transform.apply(text)))
                .or_default();
            ids.insert(id.clone());
        }
    }

    fn get(&self, text: &str, transform: Transform) -> Option<&HashSet<KeyValue>> {
        self.0.get(&(transform, transform.apply(text)))
    }
}

#[derive(Default)]
struct SetIndex {
    records: HashMap<KeyValue, Target>,
    by_name: Texts,
    /// Codes der Festwertlisten und eigene Schluessel.
    by_code: Texts,
}

/// Liest jedes Zielset hoechstens einmal.
pub(crate) struct References<'a> {
    rights: Option<&'a Rights>,
    store: &'a dyn DraftDataStore,
    ddic: &'a DataDictionary,
    schema: &'a Schema,
    sets: HashMap<String, SetIndex>,
}

impl<'a> References<'a> {
    pub fn new(
        rights: Option<&'a Rights>,
        store: &'a dyn DraftDataStore,
        ddic: &'a DataDictionary,
        schema: &'a Schema,
    ) -> Self {
        Self {
            rights,
            store,
            ddic,
            schema,
            sets: HashMap::new(),
        }
    }

    /// Schluessel des Zielsatzes. Ein genauer Treffer geht vor, sonst zaehlt der Vergleich mit
    /// `transform`. Aeusserer Fehler: Store, innerer: Verweis nicht eindeutig oder kein Leserecht
    /// fuer alle Zielsaetze.
    pub async fn resolve(
        &mut self,
        set: &str,
        value: &Value,
        transform: Transform,
    ) -> Result<Result<Value, String>, StoreError> {
        let text = match value {
            Value::Null => return Ok(Ok(Value::Null)),
            Value::String(text) => text.trim().to_string(),
            Value::Number(number) => number.to_string(),
            other => {
                return Ok(Err(format!(
                    "{set}: Name oder GUID erwartet, nicht {other}"
                )));
            }
        };
        if text.is_empty() {
            return Ok(Ok(Value::Null));
        }
        if let Some(message) = super::unreadable(self.rights, self.ddic, set) {
            return Ok(Err(message));
        }
        self.load(set).await?;
        let id = KeyValue::parse(&text);
        if self.sets[set].records.contains_key(&id) {
            return Ok(Ok(json!(id.to_string())));
        }
        let mut found = HashSet::new();
        for transform in [Transform::Exact, transform] {
            found = match self.sets[set].by_code.get(&text, transform) {
                Some(ids) => ids.clone(),
                None => self.find(set, &text, transform).await?,
            };
            if !found.is_empty() {
                break;
            }
        }
        let mut ids = found.iter();
        Ok(match (ids.next(), ids.next()) {
            (Some(id), None) => Ok(json!(id.to_string())),
            (None, _) => Err(format!("{set}: kein Satz '{text}'")),
            _ => Err(format!(
                "{set}: '{text}' ist nicht eindeutig ({} Saetze)",
                found.len()
            )),
        })
    }

    /// Hat der Satz einen offenen Entwurf?
    pub async fn has_draft(&mut self, set: &str, id: &Value) -> Result<bool, StoreError> {
        self.load(set).await?;
        Ok(id
            .as_str()
            .and_then(|id| self.sets[set].records.get(&KeyValue::parse(id)))
            .is_some_and(|target| target.has_draft))
    }

    /// Zuerst der ganze Text als Name, denn ein `/` kann zum Namen gehoeren (`A/B GmbH`).
    async fn find(
        &mut self,
        set: &str,
        text: &str,
        transform: Transform,
    ) -> Result<HashSet<KeyValue>, StoreError> {
        self.load(set).await?;
        if let Some(ids) = self.sets[set].by_name.get(text, transform) {
            return Ok(ids.clone());
        }
        // Von rechts: auch der Name des Elternsatzes darf ein `/` enthalten.
        for (position, _) in text.rmatch_indices('/') {
            let (path, name) = (text[..position].trim(), text[position + 1..].trim());
            let Some(candidates) = self.sets[set].by_name.get(name, transform).cloned() else {
                continue;
            };
            let mut found = HashSet::new();
            for id in candidates {
                let parents = self.sets[set].records[&id].parents.clone();
                for (parent_set, parent) in parents {
                    if super::unreadable(self.rights, self.ddic, &parent_set).is_some() {
                        continue;
                    }
                    if Box::pin(self.find(&parent_set, path, transform))
                        .await?
                        .contains(&parent)
                    {
                        found.insert(id.clone());
                    }
                }
            }
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(HashSet::new())
    }

    async fn load(&mut self, set: &str) -> Result<(), StoreError> {
        if self.sets.contains_key(set) {
            return Ok(());
        }
        let entity = self.ddic.active_entity_by_setname(set);
        let title = entity.and_then(|entity| entity.title_field());
        let is_value_list = entity.is_some_and(|entity| super::is_value_list(self.ddic, entity));
        let foreign_keys: Vec<(&str, &str)> = self
            .schema
            .set(set)
            .map_err(|error| StoreError::Metadata(error.to_string()))?
            .columns()
            .filter_map(|column| match &column.role {
                ColumnRole::ForeignKey { target_set } if target_set != SYSTEM_USER_SET => {
                    Some((column.name.as_str(), target_set.as_str()))
                }
                _ => None,
            })
            .collect();

        let mut index = SetIndex::default();
        for record in super::active_records(self.store, self.schema, set).await? {
            let text = |field: &str| {
                record
                    .get(field)
                    .and_then(|value| value.as_str().map(|text| text.trim().to_string()))
                    .filter(|text| !text.is_empty())
            };
            if let Some(name) = title.and_then(text) {
                index.by_name.insert(&name, &record.id());
            }
            if let Some(code) = is_value_list.then(|| text(CODE_FIELD)).flatten() {
                index.by_code.insert(&code, &record.id());
            }
            if let KeyValue::Text(key) = record.id() {
                index.by_code.insert(&key, &record.id());
            }
            let parents = foreign_keys
                .iter()
                .filter_map(|(field, target)| {
                    Some((target.to_string(), KeyValue::parse(&text(field)?)))
                })
                .collect();
            let target = Target {
                has_draft: record.has_draft_entity(),
                parents,
            };
            index.records.insert(record.id(), target);
        }
        self.sets.insert(set.to_string(), index);
        Ok(())
    }
}
