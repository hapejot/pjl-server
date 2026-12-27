//! Gemeinsame Query-Ausfuehrung fuer alle Backends, die ihre Datensaetze als
//! Dokumente halten (YAML, SQLite). Damit verhalten sich `$filter`, `$orderby`,
//! `$skip` und `$top` in jeder Implementierung identisch.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use odata::query::{Expr, ODataQuery, SortDirection};
use serde_json::Value;

use crate::datastore::DataRecord;
use crate::error::StoreError;
use crate::filter_eval::evaluate;
use crate::schema::{Cardinality, EntitySet};

/// Fremdschluessel der ToOne-Navigationen aus `$expand`. Die Expansion liest sie
/// aus der Elternzeile; fehlen sie wegen `$select`, werden die Navigationen null.
/// Backends sollen sie deshalb mitlesen und mit [`DataRecord::remove_field`]
/// wieder entfernen, wenn der Client sie nicht angefordert hat.
pub fn expand_key_columns(set: &EntitySet, query: &ODataQuery) -> Vec<String> {
    query
        .expand
        .iter()
        .filter_map(|item| set.get_association(&item.navigation_property).ok())
        .filter(|a| matches!(a.cardinality, Cardinality::ToOne))
        .map(|a| a.foreign_key.column().to_string())
        .collect()
}

/// Schluessel und Draft-Flags; sie stehen immer in der Antwort.
const RECORD_FIELDS: [&str; 4] = ["ID", "IsActiveEntity", "HasActiveEntity", "HasDraftEntity"];
/// Eigenschaften des Draft-Modells, die nicht als Spalte im Schema stehen.
const DRAFT_FIELDS: [&str; 4] = [
    "DraftAdministrativeData",
    "DraftAdministrativeData_ID",
    "DraftMessages",
    "SiblingEntity",
];

/// Namen aus `$select`, geprueft gegen das Schema. `None` = alle Felder (`$select`
/// fehlt oder enthaelt `*`). Ein Feld, das `set` nicht kennt, ist ein Fehler.
fn selected_names<'a>(
    set: &EntitySet,
    query: &'a ODataQuery,
) -> Result<Option<Vec<&'a str>>, StoreError> {
    if query.select.is_empty() || query.select.iter().any(|s| s.trim() == "*") {
        return Ok(None);
    }
    let mut names = Vec::with_capacity(query.select.len());
    for path in &query.select {
        let name = path.split('/').next().unwrap_or(path).trim();
        let known = set.has_column(name)
            || set.get_association(name).is_ok()
            || RECORD_FIELDS.contains(&name)
            || DRAFT_FIELDS.contains(&name);
        if !known {
            return Err(StoreError::PropertyNotFound(format!("{}.{name}", set.name)));
        }
        names.push(name);
    }
    Ok(Some(names))
}

/// Prueft `$select` beim Lesen eines einzelnen Satzes. Gekuerzt wird erst die
/// Antwort: Hooks und Navigation brauchen den vollstaendigen Satz.
pub fn validate_select(set: &EntitySet, query: &ODataQuery) -> Result<(), StoreError> {
    selected_names(set, query).map(|_| ())
}

/// Tabellenspalten fuer `$select` in der Hauptliste, ohne Navigationen. Leer =
/// alle Spalten. Schluessel und Draft-Verwaltung ergaenzt der Store.
pub fn select_columns(set: &EntitySet, query: &ODataQuery) -> Result<Vec<String>, StoreError> {
    let Some(names) = selected_names(set, query)? else {
        return Ok(vec![]);
    };
    // `ID` immer: sonst hiesse eine Auswahl nur aus Navigationen "alle Spalten".
    let mut columns = vec!["ID".to_string()];
    for name in names {
        let is_column = match name {
            "HasActiveEntity" | "HasDraftEntity" | "DraftMessages" => set.draft_enabled,
            _ => set.has_column(name),
        };
        if is_column && !columns.iter().any(|c| c == name) {
            columns.push(name.to_string());
        }
    }
    Ok(columns)
}

/// `$select` innerhalb von `$expand`: welche Felder der eingebetteten Saetze in
/// die Antwort kommen.
///
/// Angewendet wird es erst beim Einbetten. Bis dahin brauchen die Stores auch
/// nicht angeforderte Spalten, etwa Fremdschluessel zum Gruppieren.
pub struct ExpandProjection(Option<HashSet<String>>);

impl ExpandProjection {
    pub fn new(set: &EntitySet, query: &ODataQuery) -> Result<Self, StoreError> {
        let Some(names) = selected_names(set, query)? else {
            return Ok(Self(None));
        };
        let mut keep: HashSet<String> = RECORD_FIELDS.map(String::from).into();
        keep.extend(names.into_iter().map(String::from));
        for item in &query.expand {
            keep.insert(format!("{}@odata.count", item.navigation_property));
            keep.insert(item.navigation_property.clone());
        }
        Ok(Self(Some(keep)))
    }

    /// Eingebettete Darstellung eines Satzes.
    pub fn embed(&self, record: &DataRecord) -> Value {
        let mut value = record.core_json();
        if let (Some(keep), Some(object)) = (&self.0, value.as_object_mut()) {
            object.retain(|name, _| keep.contains(name));
        }
        value
    }
}

/// Ordnungsrelation fuer JSON-Werte. `Null` sortiert vor allen anderen Werten,
/// unvergleichbare Typen gelten als gleich (stabile Sortierung bleibt erhalten).
pub fn compare_json(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x
            .as_f64()
            .partial_cmp(&y.as_f64())
            .unwrap_or(Ordering::Equal),
        (Value::String(x), Value::String(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Less,
        (_, Value::Null) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

/// Wendet `$filter` an.
pub fn apply_filter(records: &mut Vec<DataRecord>, query: &ODataQuery) {
    if let Some(filter) = &query.filter {
        records.retain(|r| evaluate(r, filter) == Value::Bool(true));
    }
}

/// Wendet `$orderby` an - die Kriterien werden von hinten nach vorne
/// angewendet, damit das erste Kriterium dominiert.
pub fn apply_orderby(records: &mut [DataRecord], query: &ODataQuery) {
    for item in query.orderby.iter().rev() {
        records.sort_by(|a, b| {
            let expr = Expr::Identifier(item.property.clone());
            let ord = compare_json(&evaluate(a, &expr), &evaluate(b, &expr));
            if item.direction == SortDirection::Desc {
                ord.reverse()
            } else {
                ord
            }
        });
    }
}

/// Wendet `$skip` und `$top` an.
pub fn apply_paging(records: &mut Vec<DataRecord>, query: &ODataQuery) {
    if let Some(skip) = query.skip {
        records.drain(..(skip as usize).min(records.len()));
    }
    if let Some(top) = query.top {
        records.truncate(top as usize);
    }
}

/// Wendet `$skip` und `$top` je Elternsatz an, fuer `$expand=nav($top=...)`: die
/// Kinder aller Eltern liegen in einer Liste, `foreign_key` nennt den Elternsatz.
/// Die Reihenfolge bleibt erhalten.
///
/// Liefert die Anzahl der Kinder je Elternsatz vor dem Abschneiden (`$count`).
pub fn apply_paging_per_parent(
    records: &mut Vec<DataRecord>,
    foreign_key: &str,
    query: &ODataQuery,
) -> HashMap<String, usize> {
    let skip = query.skip.unwrap_or(0) as usize;
    let top = query.top.map_or(usize::MAX, |top| top as usize);
    let mut seen: HashMap<String, usize> = HashMap::new();
    records.retain(|record| {
        let parent = match record.get(foreign_key) {
            Some(Value::String(id)) => id,
            other => other.unwrap_or(Value::Null).to_string(),
        };
        let position = seen.entry(parent).or_default();
        let keep = *position >= skip && *position - skip < top;
        *position += 1;
        keep
    });
    seen
}

/// `$filter`, `$orderby`, `$skip`, `$top` in dieser Reihenfolge.
pub fn apply_query(records: &mut Vec<DataRecord>, query: &ODataQuery) {
    apply_filter(records, query);
    apply_orderby(records, query);
    apply_paging(records, query);
}

/// Query fuer eine reine Zaehlung: Seitenaufteilung und Projektionen entfallen.
pub fn count_query(query: &ODataQuery) -> ODataQuery {
    let mut q = query.clone();
    q.top = None;
    q.skip = None;
    q.expand.clear();
    q.select = vec![];
    q
}
