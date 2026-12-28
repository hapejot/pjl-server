//! Listendarstellung einer Entitaet im Designer.
//!
//! `EntityListFieldSet` hat je Feld genau eine Zeile mit allem, was die Liste betrifft:
//! Spaltenposition, Breite, Prioritaet, Filterposition und Vorbelegung. Eine leere Position
//! heisst: nicht angezeigt. `EntityViewColumnSet` enthaelt die Spalten weiterer Ansichten;
//! eine Ansicht besteht, solange eine Spalte sie nennt.
//!
//! In `ddic.json` steht das unveraendert in `list_views`, `selection_fields` und
//! `filter_defaults`. Die Zeilen folgen den Feldern: [`sync`] zieht sie nach jeder Aenderung nach.
//!
//! Felder verknuepfter Entitaeten ergaenzt der Benutzer als eigene Zeilen mit einem Pfad
//! (`account/city`), siehe [`super::paths`]. Nur diese Zeilen lassen sich anlegen und loeschen.

use std::collections::{HashMap, HashSet};

use data_store::{DataRecord, StoreError};
use serde_json::{Map, Value, json};
use spec::ListView;

use super::members::{NO_VALUE_LIST, values};
use super::paths::Model;
use super::{BuildContext, Sets, id_for, items, put, rec, text};

pub(super) const FIELDS: &str = "EntityListFieldSet";
pub(super) const VIEW_COLUMNS: &str = "EntityViewColumnSet";

/// Vom Benutzer gepflegte Angaben einer Zeile.
const SETTINGS: [&str; 5] = [
    "column_pos",
    "width",
    "priority",
    "filter_pos",
    "filter_default",
];
/// Beschriftung einer Zeile, deren Feld die Entitaet nicht (mehr) kennt.
const UNKNOWN_FIELD: &str = "(unbekanntes Feld)";

/// Vom Benutzer angelegte Zeile (`Edm.Boolean`), nur sie ist loeschbar.
const OWN_ROW: &str = "own_row";
/// `Common.FieldControl` des Pfads: 7 = Pflichtfeld, 1 = schreibgeschuetzt.
const FIELD_CONTROL: &str = "field_control";
const PATH_IDS: &str = "path_ids";

/// Eine Zeile, die es laut Modell geben soll.
struct Source {
    entity: String,
    /// Zeilen-ID, abgeleitet von der ID des Felds und nicht von seinem Namen.
    id: String,
    name: String,
    label: String,
    value_list: String,
}

fn sources(model: &Model) -> Vec<Source> {
    model
        .rows()
        .map(|member| Source {
            entity: member.entity.clone(),
            id: id_for(FIELDS, &format!("{}/{}", member.entity, member.origin)),
            name: member.name.clone(),
            label: member.label.clone(),
            value_list: member.value_list.clone(),
        })
        .collect()
}

fn is_path(name: &str) -> bool {
    name.contains('/')
}

/// ID einer Zeile, zu deren Namen es kein Feld gibt.
fn unknown_id(entity: &str, name: &str) -> String {
    id_for(FIELDS, &format!("{entity}/unknown:{name}"))
}

fn has_settings(row: &Value) -> bool {
    SETTINGS.iter().any(|key| is_set(row, key))
}

pub(super) fn is_set(row: &Value, key: &str) -> bool {
    match row.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::String(value)) => !value.trim().is_empty(),
        Some(_) => true,
    }
}

fn copy_settings(from: &Value, to: &mut Value) {
    for key in SETTINGS {
        if let Some(value) = from.get(key) {
            to[key] = value.clone();
        }
    }
}

pub(super) fn store(sets: &mut Sets, set: &str, rows: &[Value]) -> Result<(), StoreError> {
    let records = rows
        .iter()
        .map(DataRecord::from_json)
        .collect::<Result<Vec<_>, _>>()?;
    sets.insert(set.into(), records);
    Ok(())
}

/// Zeilen an die Felder angleichen: neue Felder bekommen eine Zeile, umbenannte behalten ihre
/// Angaben, geloeschte verlieren sie. Die Reihenfolge vorhandener Zeilen bleibt bestehen, damit
/// die Tabelle beim Bearbeiten nicht springt.
pub(super) fn sync(sets: &mut Sets) -> Result<(), StoreError> {
    let model = Model::new(sets);
    let mut rows = values(sets, FIELDS);
    let entities: HashSet<String> = values(sets, "EntitySet")
        .iter()
        .filter_map(|entity| text(entity, "ID").map(str::to_string))
        .collect();
    let index: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((text(row, "ID")?.to_string(), i)))
        .collect();

    let mut current: HashSet<String> = HashSet::new();
    let mut names: HashSet<(String, String)> = HashSet::new();
    let mut renamed: HashMap<(String, String), String> = HashMap::new();
    for source in sources(&model) {
        if !entities.contains(&source.entity) {
            continue;
        }
        let known = index.get(&source.id).copied();
        if source.name.is_empty() {
            // Name noch nicht vergeben oder voruebergehend geleert.
            if let Some(i) = known {
                current.insert(source.id);
                if let Some(name) = text(&rows[i], "field") {
                    names.insert((source.entity, name.to_string()));
                }
            }
            continue;
        }
        if !names.insert((source.entity.clone(), source.name.clone())) {
            continue;
        }
        let i = known.unwrap_or_else(|| {
            let mut row = json!({
                "ID": source.id, "IsActiveEntity": true, "entity_ID": source.entity,
            });
            // Angaben zu diesem Namen gab es schon, nur das Feld fehlte bisher.
            let unknown = unknown_id(&source.entity, &source.name);
            if let Some(&i) = index.get(&unknown) {
                copy_settings(&rows[i], &mut row);
            }
            rows.push(row);
            rows.len() - 1
        });
        let row = &mut rows[i];
        if let Some(old) = text(row, "field").filter(|old| *old != source.name) {
            renamed.insert((source.entity, old.to_string()), source.name.clone());
        }
        row["field"] = json!(source.name);
        row["label"] = json!(source.label);
        row["value_list"] = json!(source.value_list);
        row[OWN_ROW] = json!(false);
        row[FIELD_CONTROL] = json!(1);
        current.insert(source.id);
    }

    let mut removed: HashSet<(String, String)> = HashSet::new();
    rows.retain_mut(|row| {
        let (Some(id), Some(entity)) = (text(row, "ID"), text(row, "entity_ID")) else {
            return false;
        };
        if current.contains(id) {
            return true;
        }
        let Some(name) = text(row, "field") else {
            // Neue Zeile, deren Pfad noch fehlt.
            return is_own(row) && entities.contains(entity);
        };
        if is_path(name) {
            return entities.contains(entity) && follow_path(&model, row);
        }
        let key = (entity.to_string(), name.to_string());
        if id == unknown_id(entity, name) {
            return entities.contains(entity) && !names.contains(&key) && has_settings(row);
        }
        if !names.contains(&key) && !renamed.contains_key(&key) {
            removed.insert(key);
        }
        false
    });
    for row in &mut rows {
        let name = text(row, "field").unwrap_or_default();
        if !current.contains(text(row, "ID").unwrap_or_default()) {
            let label = if name.is_empty() {
                String::new()
            } else {
                text(row, "entity_ID")
                    .filter(|_| is_path(name))
                    .and_then(|entity| model.label(entity, name))
                    .unwrap_or_else(|| UNKNOWN_FIELD.into())
            };
            let control = if name.is_empty() || is_path(name) {
                7
            } else {
                1
            };
            row["label"] = json!(label);
            row["value_list"] = json!(NO_VALUE_LIST);
            row[OWN_ROW] = json!(true);
            row[FIELD_CONTROL] = json!(control);
        }
    }
    store(sets, FIELDS, &rows)?;

    let mut columns = values(sets, VIEW_COLUMNS);
    columns.retain_mut(|column| {
        let (Some(entity), Some(name)) = (text(column, "entity_ID"), text(column, "field")) else {
            return true;
        };
        if is_path(name) {
            return follow_path(&model, column);
        }
        let key = (entity.to_string(), name.to_string());
        if let Some(new) = renamed.get(&key) {
            column["field"] = json!(new);
        }
        !removed.contains(&key)
    });
    store(sets, VIEW_COLUMNS, &columns)
}

fn is_own(row: &Value) -> bool {
    row.get(OWN_ROW).and_then(Value::as_bool) == Some(true)
}

/// Pfad einer Zeile an Umbenennungen angleichen. `false`: ein Teil des Pfads ist geloescht.
fn follow_path(model: &Model, row: &mut Value) -> bool {
    let (Some(entity), Some(path)) = (text(row, "entity_ID"), text(row, "field")) else {
        return true;
    };
    let path = match text(row, PATH_IDS) {
        Some(ids) => match model.renamed(ids, path) {
            Some(path) => path,
            None => return false,
        },
        None => path.to_string(),
    };
    // Ein gerade geleerter Name laesst sich nicht aufloesen: dann die alten IDs behalten.
    let ids = model.ids(entity, &path);
    if text(row, PATH_IDS).is_none() || model.label(entity, &path).is_some() {
        row[PATH_IDS] = json!(ids);
    }
    row["field"] = json!(path);
    true
}

/// Positionen lueckenlos ab 1 vergeben und die Zeilen danach ordnen: Spalten, dann reine
/// Filter, dann der Rest in Modellreihenfolge.
pub(super) fn arrange(sets: &mut Sets) -> Result<(), StoreError> {
    let model: HashMap<String, usize> = sources(&Model::new(sets))
        .into_iter()
        .enumerate()
        .map(|(i, source)| (source.id, i))
        .collect();
    let mut rows = values(sets, FIELDS);
    // Eigene Zeilen ohne Pfad oder ohne Angaben stehen nicht in `ddic.json`.
    rows.retain(|row| !is_own(row) || (text(row, "field").is_some() && has_settings(row)));
    for key in ["column_pos", "filter_pos"] {
        renumber(&mut rows, key, |row| {
            text(row, "entity_ID").map(str::to_string)
        });
    }
    rows.sort_by_key(|row| {
        let entity = text(row, "entity_ID").unwrap_or_default().to_string();
        let last = |key| position(row, key).unwrap_or(u64::MAX);
        let model = text(row, "ID").and_then(|id| model.get(id)).copied();
        (
            entity,
            last("column_pos"),
            last("filter_pos"),
            !is_set(row, "filter_default"),
            model.unwrap_or(usize::MAX),
        )
    });
    store(sets, FIELDS, &rows)?;

    let mut columns = values(sets, VIEW_COLUMNS);
    renumber(&mut columns, "order", view_key);
    for column in &mut columns {
        // Ohne Position: ans Ende der Ansicht.
        if position(column, "order").is_none() {
            column["order"] = Value::Null;
        }
    }
    store(sets, VIEW_COLUMNS, &columns)
}

fn view_key(column: &Value) -> Option<String> {
    let (entity, view) = (text(column, "entity_ID")?, text(column, "view")?);
    Some(format!("{entity}/{view}"))
}

pub(super) fn position(row: &Value, key: &str) -> Option<u64> {
    row.get(key).and_then(Value::as_u64)
}

fn renumber(rows: &mut [Value], key: &str, group: impl Fn(&Value) -> Option<String>) {
    let mut order: Vec<usize> = (0..rows.len())
        .filter(|&i| position(&rows[i], key).is_some())
        .collect();
    order.sort_by_key(|&i| position(&rows[i], key));
    let mut next: HashMap<String, u64> = HashMap::new();
    for i in order {
        let Some(group) = group(&rows[i]) else {
            continue;
        };
        let number = next.entry(group).or_insert(0);
        *number += 1;
        rows[i][key] = json!(*number);
    }
}

/// Positionen aus dem Browser pruefen. Leer heisst: keine Position.
pub(super) fn normalize(record: &mut Map<String, Value>, keys: &[&str]) -> Result<(), StoreError> {
    for key in keys {
        let Some(value) = record.get(*key) else {
            continue;
        };
        let number = match value {
            Value::Null => continue,
            Value::String(text) if text.trim().is_empty() => {
                record.insert((*key).into(), Value::Null);
                continue;
            }
            Value::String(text) => text.trim().parse::<u32>().ok(),
            value => value.as_u64().and_then(|n| u32::try_from(n).ok()),
        }
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            StoreError::Conflict("Position muss eine ganze Zahl ab 1 sein (leer: keine)".into())
        })?;
        record.insert((*key).into(), json!(number));
    }
    Ok(())
}

/// Ist `position` in der Gruppe belegt, ruecken die belegten Zeilen dahinter um eins weiter.
fn make_room(
    rows: &mut [Value],
    id: &str,
    key: &str,
    position_wanted: u64,
    group: impl Fn(&Value) -> bool,
) {
    let mut wanted = position_wanted;
    let mut order: Vec<usize> = (0..rows.len())
        .filter(|&i| text(&rows[i], "ID") != Some(id) && group(&rows[i]))
        .filter(|&i| position(&rows[i], key).is_some_and(|p| p >= position_wanted))
        .collect();
    order.sort_by_key(|&i| position(&rows[i], key));
    for i in order {
        if position(&rows[i], key).is_some_and(|p| p > wanted) {
            break;
        }
        wanted += 1;
        rows[i][key] = json!(wanted);
    }
}

/// Neue Zeilen in [`FIELDS`] legt nur der Benutzer an.
pub(super) fn prepare_create(record: &mut Map<String, Value>) {
    record.insert(OWN_ROW.into(), json!(true));
    record.insert(FIELD_CONTROL.into(), json!(7));
}

/// Eingegebenen Feldnamen oder Pfad der Zeile `i` pruefen.
fn check_field(model: &Model, set: &str, rows: &mut [Value], i: usize) -> Result<(), StoreError> {
    let entity = text(&rows[i], "entity_ID").unwrap_or_default().to_string();
    let name = text(&rows[i], "field")
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    rows[i][PATH_IDS] = Value::Null;
    rows[i]["field"] = json!(name);
    if set == FIELDS && !is_own(&rows[i]) {
        return Err(StoreError::Conflict(
            "Der Name gehoert zu einem Feld der Entitaet und laesst sich hier nicht aendern".into(),
        ));
    }
    let Some(name) = name else {
        return Ok(());
    };
    if is_path(&name) {
        model.check(&entity, &name).map_err(StoreError::Conflict)?;
    } else if set == FIELDS {
        return Err(StoreError::Conflict(format!(
            "'{name}' ist kein Pfad. Eigene Felder haben schon eine Zeile, hier geht es um \
             Felder verknuepfter Entitaeten, z. B. account/city"
        )));
    }
    if set == FIELDS {
        let of_entity = |row: &Value| text(row, "entity_ID") == Some(entity.as_str());
        if rows
            .iter()
            .enumerate()
            .any(|(j, row)| j != i && of_entity(row) && text(row, "field") == Some(&name))
        {
            return Err(StoreError::Conflict(format!(
                "Fuer '{name}' gibt es schon eine Zeile"
            )));
        }
        // Wer einen Pfad ergaenzt, will ihn sehen: Spalte ans Ende.
        if !has_settings(&rows[i]) {
            let last = rows
                .iter()
                .filter(|row| of_entity(row))
                .filter_map(|row| position(row, "column_pos"))
                .max();
            rows[i]["column_pos"] = json!(last.unwrap_or(0) + 1);
        }
    }
    Ok(())
}

/// Nach dem Schreiben der Zeile `id`: Eingaben pruefen und Positionen freimachen.
pub(super) fn after_write(
    sets: &mut Sets,
    set: &str,
    id: &str,
    changed: &Map<String, Value>,
) -> Result<(), StoreError> {
    let keys: &[&str] = match set {
        FIELDS => &["column_pos", "filter_pos"],
        VIEW_COLUMNS => &["order"],
        _ => return Ok(()),
    };
    let mut rows = values(sets, set);
    let Some(i) = rows.iter().position(|row| text(row, "ID") == Some(id)) else {
        return Ok(());
    };
    if let Some(row) = rows[i].as_object_mut() {
        normalize(row, keys)?;
    }
    let model = Model::new(sets);
    if changed.contains_key("field") {
        check_field(&model, set, &mut rows, i)?;
    }
    let row = rows[i].clone();
    let name = text(&row, "field").unwrap_or_default();
    let entity = text(&row, "entity_ID").unwrap_or_default();
    if set == VIEW_COLUMNS {
        if text(&row, "view") == Some(ListView::DEFAULT) {
            return Err(StoreError::Conflict(format!(
                "Die Spalten der Ansicht '{}' stehen in der Tabelle 'List'",
                ListView::DEFAULT
            )));
        }
    } else if ["filter_pos", "field"]
        .iter()
        .any(|key| changed.contains_key(*key))
        && is_set(&row, "filter_pos")
    {
        if model.through_collection(entity, name) {
            return Err(StoreError::Conflict(format!(
                "'{name}' fuehrt ueber eine Sammlung und kann kein Filter sein"
            )));
        }
        let measure = values(sets, "FieldSet").iter().any(|field| {
            text(field, "entity_ID") == text(&row, "entity_ID")
                && text(field, "name") == text(&row, "field")
                && text(field, "kind") == Some("Measure")
        });
        if measure {
            return Err(StoreError::Conflict(format!(
                "'{}' ist ein Feld mit Einheit und kann kein Filter sein",
                text(&row, "field").unwrap_or_default()
            )));
        }
    }
    if changed.contains_key("filter_default") && is_set(&row, "filter_default") {
        let relation = values(sets, "RelationSet").iter().any(|relation| {
            text(relation, "many_ID") == text(&row, "entity_ID")
                && text(relation, "target_field") == Some(name)
        });
        if relation
            || is_path(name)
            || spec::system_user::audit_fields()
                .iter()
                .any(|f| f.name() == name)
        {
            return Err(StoreError::Conflict(format!(
                "'{name}' laesst sich nicht vorbelegen: nur eigene Felder der Entitaet"
            )));
        }
    }
    for key in keys.iter().filter(|key| changed.contains_key(**key)) {
        let Some(wanted) = position(&row, key) else {
            continue;
        };
        make_room(&mut rows, id, key, wanted, |other| {
            if set == VIEW_COLUMNS {
                view_key(other).is_some() && view_key(other) == view_key(&row)
            } else {
                text(other, "entity_ID") == text(&row, "entity_ID")
            }
        });
    }
    if set == FIELDS && changed.contains_key("field") {
        place_behind_used(&mut rows, id);
    }
    store(sets, set, &rows)
}

/// Neue Pfadzeile hinter die Zeilen mit Position setzen, sonst stuende sie am Tabellenende.
fn place_behind_used(rows: &mut Vec<Value>, id: &str) {
    let Some(i) = rows.iter().position(|row| text(row, "ID") == Some(id)) else {
        return;
    };
    let row = rows.remove(i);
    let last = rows.iter().rposition(|other| {
        text(other, "entity_ID") == text(&row, "entity_ID")
            && (is_set(other, "column_pos") || is_set(other, "filter_pos"))
    });
    rows.insert(last.map_or(i, |last| last + 1), row);
}

// ---------------------------------------------------------------------------
// ddic.json -> Zeilen
// ---------------------------------------------------------------------------

/// Feldname einer Spalte: Kurzform (Zeichenkette) oder Objekt mit `field`.
fn column_field(column: &Value) -> Option<&str> {
    column.as_str().or_else(|| text(column, "field"))
}

fn view_named<'a>(entity: &'a Value, name: &str) -> Option<&'a Value> {
    items(entity, "list_views")
        .iter()
        .find(|view| text(view, "name") == Some(name))
}

/// Zeilen aller Entitaeten aus `base` aufbauen. Setzt die uebrigen Sets voraus.
pub(super) fn project(base: &Value, sets: &mut Sets) -> Result<(), StoreError> {
    sync(sets)?;
    let mut rows = values(sets, FIELDS);
    let mut index: HashMap<(String, String), usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| {
            let key = (text(row, "entity_ID")?, text(row, "field")?);
            Some(((key.0.to_string(), key.1.to_string()), i))
        })
        .collect();
    let mut columns = Vec::new();
    for entity in items(base, "entities") {
        let Some(name) = text(entity, "name") else {
            continue;
        };
        let entity_id = id_for("EntitySet", name);
        let mut set_value = |field: &str, key: &str, value: Value| {
            let i = *index
                .entry((entity_id.clone(), field.to_string()))
                .or_insert_with(|| {
                    rows.push(json!({
                        "ID": unknown_id(&entity_id, field), "IsActiveEntity": true,
                        "entity_ID": entity_id, "field": field, "label": UNKNOWN_FIELD,
                        "value_list": NO_VALUE_LIST,
                    }));
                    rows.len() - 1
                });
            rows[i][key] = value;
        };
        for view in items(entity, "list_views") {
            let Some(view_name) = text(view, "name") else {
                continue;
            };
            for (order, column) in items(view, "columns").iter().enumerate() {
                let Some(field) = column_field(column) else {
                    continue;
                };
                let (width, priority) = (text(column, "width"), text(column, "priority"));
                if view_name == ListView::DEFAULT {
                    set_value(field, "column_pos", json!(order + 1));
                    set_value(field, "width", json!(width));
                    set_value(field, "priority", json!(priority));
                } else {
                    let id = id_for(VIEW_COLUMNS, &format!("{name}/{view_name}/{order}"));
                    columns.push(rec(
                        VIEW_COLUMNS,
                        id,
                        json!({
                            "view": view_name, "field": field, "order": order + 1,
                            "width": width, "priority": priority, "entity_ID": entity_id,
                        }),
                    ));
                }
            }
        }
        for (order, field) in items(entity, "selection_fields").iter().enumerate() {
            if let Some(field) = field.as_str() {
                set_value(field, "filter_pos", json!(order + 1));
            }
        }
        for (field, value) in entity
            .get("filter_defaults")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_string);
            set_value(field, "filter_default", json!(value));
        }
    }
    store(sets, FIELDS, &rows)?;
    sets.insert(VIEW_COLUMNS.into(), columns);
    // Beschriftung und Herkunft der Pfade eintragen.
    sync(sets)?;
    arrange(sets)
}

// ---------------------------------------------------------------------------
// Zeilen -> ddic.json
// ---------------------------------------------------------------------------

fn sorted<'a>(rows: impl Iterator<Item = &'a Value>, key: &str) -> Vec<&'a Value> {
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by_key(|row| position(row, key).unwrap_or(u64::MAX));
    rows
}

/// Spalten einer Ansicht. Unbekannte Schluessel und die Kurzform einer Spalte ohne Breite und
/// Prioritaet bleiben aus `original` erhalten.
fn build_columns(rows: &[&Value], original: Option<&Value>) -> Vec<Value> {
    rows.iter()
        .filter_map(|row| {
            let field = text(row, "field")?;
            let (width, priority) = (text(row, "width"), text(row, "priority"));
            let old = original
                .into_iter()
                .flat_map(|view| items(view, "columns"))
                .find(|column| column_field(column) == Some(field));
            if width.is_none() && priority.is_none() && old.is_some_and(Value::is_string) {
                return Some(json!(field));
            }
            let mut column = old.and_then(Value::as_object).cloned().unwrap_or_default();
            column.insert("field".into(), json!(field));
            put(&mut column, "width", &json!(width));
            put(&mut column, "priority", &json!(priority));
            Some(Value::Object(column))
        })
        .collect()
}

/// `list_views` einer Entitaet. `original` ist ihr Stand im Basis-JSON; daraus kommen die
/// Reihenfolge der Ansichten und Angaben, die der Designer nicht zeigt (`role`).
pub(super) fn build_views(
    context: &BuildContext,
    entity_id: &str,
    original: &Value,
) -> Result<Vec<Value>, StoreError> {
    let of_entity = |row: &&Value| text(row, "entity_ID") == Some(entity_id);
    let mut views: Vec<(&str, Vec<&Value>)> = Vec::new();
    let default = sorted(
        context
            .records(FIELDS)
            .iter()
            .filter(of_entity)
            .filter(|row| position(row, "column_pos").is_some()),
        "column_pos",
    );
    if !default.is_empty() {
        views.push((ListView::DEFAULT, default));
    }
    for column in sorted(
        context.records(VIEW_COLUMNS).iter().filter(of_entity),
        "order",
    ) {
        let Some(field) = text(column, "field") else {
            continue;
        };
        let name = text(column, "view").ok_or_else(|| {
            StoreError::Conflict(format!("Spalte '{field}': Name der Ansicht fehlt"))
        })?;
        match views.iter_mut().find(|(view, _)| *view == name) {
            Some((_, columns)) => columns.push(column),
            None => views.push((name, vec![column])),
        }
    }
    let known: Vec<&str> = items(original, "list_views")
        .iter()
        .filter_map(|view| text(view, "name"))
        .collect();
    views.sort_by_key(|(name, _)| known.iter().position(|k| k == name).unwrap_or(usize::MAX));
    Ok(views
        .into_iter()
        .map(|(name, rows)| {
            let old = view_named(original, name);
            let mut view = old.and_then(Value::as_object).cloned().unwrap_or_default();
            view.insert("name".into(), json!(name));
            view.insert("columns".into(), Value::Array(build_columns(&rows, old)));
            Value::Object(view)
        })
        .collect())
}

/// `selection_fields` einer Entitaet.
pub(super) fn build_filters(context: &BuildContext, entity_id: &str) -> Vec<Value> {
    let rows = context
        .records(FIELDS)
        .iter()
        .filter(|row| text(row, "entity_ID") == Some(entity_id))
        .filter(|row| position(row, "filter_pos").is_some());
    sorted(rows, "filter_pos")
        .into_iter()
        .filter_map(|row| text(row, "field").map(|field| json!(field)))
        .collect()
}

/// `filter_defaults` einer Entitaet.
pub(super) fn build_defaults(
    context: &BuildContext,
    entity_id: &str,
    original: &Value,
) -> Result<Map<String, Value>, StoreError> {
    let mut defaults = Map::new();
    for row in context.records(FIELDS) {
        if text(row, "entity_ID") != Some(entity_id) {
            continue;
        }
        let (Some(field), Some(value)) = (text(row, "field"), text(row, "filter_default")) else {
            continue;
        };
        let spec = context
            .records("FieldSet")
            .iter()
            .find(|f| text(f, "entity_ID") == Some(entity_id) && text(f, "name") == Some(field));
        let value = match spec {
            Some(spec) if text(spec, "type") == Some("Edm.Boolean") => {
                let flag = value.trim().to_lowercase().parse::<bool>().map_err(|_| {
                    StoreError::Conflict(format!(
                        "Filterdefault '{field}' muss true oder false sein"
                    ))
                })?;
                json!(flag)
            }
            Some(_) => json!(value),
            // Typ hier nicht bekannt (z. B. Komponentenfeld): unveraenderte Werte beibehalten.
            None => original
                .get("filter_defaults")
                .and_then(|defaults| defaults.get(field))
                .filter(|old| old.to_string() == value)
                .cloned()
                .unwrap_or_else(|| json!(value)),
        };
        defaults.insert(field.into(), value);
    }
    Ok(defaults)
}

#[cfg(test)]
mod tests;
