//! Listendarstellung einer Entitaet im Designer.
//!
//! `EntityListFieldSet` hat je Feld genau eine Zeile mit allem, was die Liste betrifft:
//! Spaltenposition, Breite, Prioritaet, Filterposition und Vorbelegung. Eine leere Position
//! heisst: nicht angezeigt. Weitere Ansichten sind Saetze in `EntityListViewSet`; ihre Spalten
//! stehen nach denselben Regeln in `EntityViewFieldSet`, nur ohne Filter ([`Table`]).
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

use super::members::{NO_ENTITY, NO_VALUE_LIST, by_id, values};
use super::paths::Model;
use super::{BuildContext, Sets, id_for, items, put, rec, text};

pub(super) const FIELDS: &str = "EntityListFieldSet";
pub(super) const VIEWS: &str = "EntityListViewSet";
pub(super) const VIEW_FIELDS: &str = "EntityViewFieldSet";
const FACETS: &str = "EntityFacetSet";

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

/// Eine Tabelle mit einer Zeile je Feld.
struct Table {
    set: &'static str,
    /// Fremdschluessel zum Eigentuemer der Zeilen: die Entitaet selbst oder eine Ansicht.
    owner: &'static str,
    /// Positionen, in denen es keine Luecken und Doppelten gibt.
    positions: &'static [&'static str],
}

const LIST: Table = Table {
    set: FIELDS,
    owner: "entity_ID",
    positions: &["column_pos", "filter_pos"],
};
const VIEW: Table = Table {
    set: VIEW_FIELDS,
    owner: "view_ID",
    positions: &["column_pos"],
};

impl Table {
    fn of(set: &str) -> Option<&'static Table> {
        [&LIST, &VIEW].into_iter().find(|table| table.set == set)
    }

    /// Eigentuemer mit ihrer Entitaet, als `(Eigentuemer, Entitaet)`.
    fn owners(&self, sets: &Sets) -> Vec<(String, String)> {
        let entities: Vec<String> = values(sets, "EntitySet")
            .iter()
            .filter_map(|entity| text(entity, "ID").map(str::to_string))
            .collect();
        if self.set == FIELDS {
            return entities.into_iter().map(|id| (id.clone(), id)).collect();
        }
        values(sets, VIEWS)
            .iter()
            .filter_map(|view| Some((text(view, "ID")?.into(), text(view, "entity_ID")?.into())))
            .filter(|(_, entity)| entities.contains(entity))
            .collect()
    }

    /// Zeilen-ID, abgeleitet von der Herkunft des Felds und nicht von seinem Namen.
    fn row_id(&self, owner: &str, origin: &str) -> String {
        id_for(self.set, &format!("{owner}/{origin}"))
    }

    /// ID einer Zeile, zu deren Namen es kein Feld gibt.
    fn unknown_id(&self, owner: &str, name: &str) -> String {
        self.row_id(owner, &format!("unknown:{name}"))
    }
}

/// Ein Feld, zu dem es eine Zeile geben soll.
struct Source {
    entity: String,
    origin: String,
    name: String,
    label: String,
    value_list: String,
}

fn sources(model: &Model) -> Vec<Source> {
    model
        .rows()
        .map(|member| Source {
            entity: member.entity.clone(),
            origin: member.origin.clone(),
            name: member.name.clone(),
            label: member.label.clone(),
            value_list: member.value_list.clone(),
        })
        .collect()
}

fn is_path(name: &str) -> bool {
    name.contains('/')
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
    let sources = sources(&model);
    for table in [LIST, VIEW] {
        sync_table(sets, &model, &sources, &table)?;
    }
    link_facets(sets)
}

fn sync_table(
    sets: &mut Sets,
    model: &Model,
    sources: &[Source],
    table: &Table,
) -> Result<(), StoreError> {
    let mut rows = values(sets, table.set);
    let owners = table.owners(sets);
    let entity_of: HashMap<&str, &str> = owners
        .iter()
        .map(|(owner, entity)| (owner.as_str(), entity.as_str()))
        .collect();
    let mut owners_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for (owner, entity) in &owners {
        owners_of.entry(entity).or_default().push(owner);
    }
    let index: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((text(row, "ID")?.to_string(), i)))
        .collect();

    let mut current: HashSet<String> = HashSet::new();
    let mut names: HashSet<(String, String)> = HashSet::new();
    let wanted = sources.iter().flat_map(|source| {
        let owners = owners_of.get(source.entity.as_str());
        owners.into_iter().flatten().map(move |&o| (source, o))
    });
    for (source, owner) in wanted {
        let id = table.row_id(owner, &source.origin);
        let known = index.get(&id).copied();
        if source.name.is_empty() {
            // Name noch nicht vergeben oder voruebergehend geleert.
            if let Some(i) = known {
                current.insert(id);
                if let Some(name) = text(&rows[i], "field") {
                    names.insert((owner.to_string(), name.to_string()));
                }
            }
            continue;
        }
        if !names.insert((owner.to_string(), source.name.clone())) {
            continue;
        }
        let i = known.unwrap_or_else(|| {
            let mut row = json!({ "ID": id, "IsActiveEntity": true });
            row[table.owner] = json!(owner);
            // Angaben zu diesem Namen gab es schon, nur das Feld fehlte bisher.
            if let Some(&i) = index.get(&table.unknown_id(owner, &source.name)) {
                copy_settings(&rows[i], &mut row);
            }
            rows.push(row);
            rows.len() - 1
        });
        let row = &mut rows[i];
        row["entity_ID"] = json!(source.entity);
        row["field"] = json!(source.name);
        row["label"] = json!(source.label);
        if table.set == FIELDS {
            row["value_list"] = json!(source.value_list);
        }
        row[OWN_ROW] = json!(false);
        row[FIELD_CONTROL] = json!(1);
        current.insert(id);
    }

    rows.retain_mut(|row| {
        let (Some(id), Some(owner)) = (text(row, "ID"), text(row, table.owner)) else {
            return false;
        };
        if current.contains(id) {
            return true;
        }
        let Some(entity) = entity_of.get(owner) else {
            return false;
        };
        let Some(name) = text(row, "field") else {
            // Neue Zeile, deren Pfad noch fehlt.
            return is_own(row);
        };
        if !is_path(name) {
            return id == table.unknown_id(owner, name)
                && !names.contains(&(owner.to_string(), name.to_string()))
                && has_settings(row);
        }
        row["entity_ID"] = json!(entity);
        follow_path(model, row)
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
            if table.set == FIELDS {
                row["value_list"] = json!(NO_VALUE_LIST);
            }
            row[OWN_ROW] = json!(true);
            row[FIELD_CONTROL] = json!(control);
        }
    }
    store(sets, table.set, &rows)
}

/// Facetten und Ansichten verbinden: `view_ID` merkt sich die gewaehlte Ansicht, damit die
/// Facette einer Umbenennung folgt. An der Ansicht steht, welche Facetten sie verwenden.
fn link_facets(sets: &mut Sets) -> Result<(), StoreError> {
    let entity_names = by_id(&values(sets, "EntitySet"), "name");
    let relations = values(sets, "RelationSet");
    let targets: HashMap<(&str, &str), &str> = relations
        .iter()
        .filter_map(|relation| {
            let key = (text(relation, "one_ID")?, text(relation, "source_field")?);
            Some((key, text(relation, "many_ID")?))
        })
        .collect();
    let mut views = values(sets, VIEWS);
    let mut used: HashMap<String, Vec<String>> = HashMap::new();
    let mut facets = values(sets, FACETS);
    for facet in &mut facets {
        let owner = text(facet, "entity_ID").unwrap_or_default().to_string();
        let name = text(facet, "facet").unwrap_or_default().to_string();
        let target = targets.get(&(owner.as_str(), name.as_str())).copied();
        facet["target_entity"] = json!(
            target
                .and_then(|id| entity_names.get(id))
                .map_or(NO_ENTITY, String::as_str)
        );
        let of_target = || {
            views
                .iter()
                .filter(|view| target.is_some() && text(view, "entity_ID") == target)
        };
        let chosen = of_target()
            .find(|view| text(facet, "view_ID").is_some_and(|id| text(view, "ID") == Some(id)))
            .or_else(|| {
                of_target()
                    .find(|view| text(view, "name").is_some_and(|n| text(facet, "view") == Some(n)))
            });
        let Some(view) = chosen else {
            facet["view_ID"] = Value::Null;
            continue;
        };
        let id = text(view, "ID").unwrap_or_default().to_string();
        // Ein gerade geleerter Name laesst die Angabe an der Facette stehen.
        if let Some(name) = text(view, "name") {
            facet["view"] = json!(name);
        }
        facet["view_ID"] = json!(id);
        let owner = entity_names.get(&owner).map_or("?", String::as_str);
        used.entry(id).or_default().push(format!("{owner}/{name}"));
    }
    store(sets, FACETS, &facets)?;
    for view in &mut views {
        let used_by = text(view, "ID").and_then(|id| used.get(id));
        view["used_by"] = json!(used_by.map(|facets| facets.join(", ")));
        view["unused"] = json!(used_by.is_none());
    }
    store(sets, VIEWS, &views)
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
    let sources = sources(&Model::new(sets));
    for table in [LIST, VIEW] {
        let mut model: HashMap<String, usize> = HashMap::new();
        for (owner, entity) in table.owners(sets) {
            for (i, source) in sources.iter().enumerate() {
                if source.entity == entity {
                    model.insert(table.row_id(&owner, &source.origin), i);
                }
            }
        }
        let mut rows = values(sets, table.set);
        // Eigene Zeilen ohne Pfad oder ohne Angaben stehen nicht in `ddic.json`.
        rows.retain(|row| !is_own(row) || (text(row, "field").is_some() && has_settings(row)));
        for key in table.positions {
            renumber(&mut rows, key, |row| {
                text(row, table.owner).map(str::to_string)
            });
        }
        rows.sort_by_key(|row| {
            let owner = text(row, table.owner).unwrap_or_default().to_string();
            let last = |key| position(row, key).unwrap_or(u64::MAX);
            let model = text(row, "ID").and_then(|id| model.get(id)).copied();
            (
                owner,
                last("column_pos"),
                last("filter_pos"),
                !is_set(row, "filter_default"),
                model.unwrap_or(usize::MAX),
            )
        });
        store(sets, table.set, &rows)?;
    }
    Ok(())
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

/// Neue Zeilen in [`FIELDS`] und [`VIEW_FIELDS`] legt nur der Benutzer an.
pub(super) fn prepare_create(record: &mut Map<String, Value>) {
    record.insert(OWN_ROW.into(), json!(true));
    record.insert(FIELD_CONTROL.into(), json!(7));
}

/// Vorgaben einer neuen Ansicht.
pub(super) fn prepare_view(record: &mut Map<String, Value>) {
    if !record.get("tab").is_some_and(Value::is_boolean) {
        record.insert("tab".into(), json!(true));
    }
    record.insert("unused".into(), json!(true));
}

/// Spalten der Standardansicht in die neue Ansicht `id` kopieren. Hat die Liste keine Spalten,
/// zeigt die Ansicht wie sie das Titelfeld.
pub(super) fn copy_default(sets: &mut Sets, id: &str) -> Result<(), StoreError> {
    let view = values(sets, VIEWS)
        .into_iter()
        .find(|view| text(view, "ID") == Some(id));
    let Some(entity) = view.as_ref().and_then(|view| text(view, "entity_ID")) else {
        return Ok(());
    };
    // Legt die Zeilen der eigenen Felder an.
    sync(sets)?;
    let list = values(sets, FIELDS);
    let mut rows = values(sets, VIEW_FIELDS);
    let own: Vec<usize> = (0..rows.len())
        .filter(|&i| text(&rows[i], "view_ID") == Some(id))
        .collect();
    let mut copied = false;
    for column in &list {
        if text(column, "entity_ID") != Some(entity) || position(column, "column_pos").is_none() {
            continue;
        }
        let Some(name) = text(column, "field") else {
            continue;
        };
        let row = match own.iter().find(|&&i| text(&rows[i], "field") == Some(name)) {
            Some(&i) => &mut rows[i],
            None => {
                let row_id = if is_path(name) {
                    VIEW.row_id(id, &format!("copy:{name}"))
                } else {
                    VIEW.unknown_id(id, name)
                };
                rows.push(json!({
                    "ID": row_id, "IsActiveEntity": true, "view_ID": id, "entity_ID": entity,
                    "field": name, PATH_IDS: column.get(PATH_IDS), OWN_ROW: true,
                }));
                rows.last_mut().expect("eben angehaengt")
            }
        };
        for key in ["column_pos", "width", "priority"] {
            row[key] = column.get(key).cloned().unwrap_or(Value::Null);
        }
        copied = true;
    }
    if !copied {
        let title = values(sets, "EntitySet")
            .iter()
            .find(|row| text(row, "ID") == Some(entity))
            .and_then(|row| text(row, "title_field").map(str::to_string))
            .unwrap_or_else(|| "name".into());
        let first = own
            .iter()
            .find(|&&i| text(&rows[i], "field") == Some(&title))
            .or(own.first());
        if let Some(&i) = first {
            rows[i]["column_pos"] = json!(1);
        }
    }
    // Spalten zuerst, sonst stehen sie hinter der ersten Seite der Tabelle.
    let (mut new, others): (Vec<Value>, Vec<Value>) = rows
        .into_iter()
        .partition(|row| text(row, "view_ID") == Some(id));
    new.sort_by_key(|row| position(row, "column_pos").unwrap_or(u64::MAX));
    new.extend(others);
    store(sets, VIEW_FIELDS, &new)
}

/// Eingegebenen Pfad der Zeile `i` pruefen.
fn check_field(
    model: &Model,
    table: &Table,
    rows: &mut [Value],
    i: usize,
) -> Result<(), StoreError> {
    let entity = text(&rows[i], "entity_ID").unwrap_or_default().to_string();
    let owner = text(&rows[i], table.owner).map(str::to_string);
    let name = text(&rows[i], "field")
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    rows[i][PATH_IDS] = Value::Null;
    rows[i]["field"] = json!(name);
    if !is_own(&rows[i]) {
        return Err(StoreError::Conflict(
            "Der Name gehoert zu einem Feld der Entitaet und laesst sich hier nicht aendern".into(),
        ));
    }
    let Some(name) = name else {
        return Ok(());
    };
    if !is_path(&name) {
        return Err(StoreError::Conflict(format!(
            "'{name}' ist kein Pfad. Eigene Felder haben schon eine Zeile, hier geht es um \
             Felder verknuepfter Entitaeten, z. B. account/city"
        )));
    }
    model.check(&entity, &name).map_err(StoreError::Conflict)?;
    let of_owner = |row: &Value| text(row, table.owner) == owner.as_deref();
    if rows
        .iter()
        .enumerate()
        .any(|(j, row)| j != i && of_owner(row) && text(row, "field") == Some(&name))
    {
        return Err(StoreError::Conflict(format!(
            "Fuer '{name}' gibt es schon eine Zeile"
        )));
    }
    // Wer einen Pfad ergaenzt, will ihn sehen: Spalte ans Ende.
    if !has_settings(&rows[i]) {
        let last = rows
            .iter()
            .filter(|row| of_owner(row))
            .filter_map(|row| position(row, "column_pos"))
            .max();
        rows[i]["column_pos"] = json!(last.unwrap_or(0) + 1);
    }
    Ok(())
}

/// Eingegebenen Namen der Ansicht `id` pruefen.
fn check_view(sets: &mut Sets, id: &str) -> Result<(), StoreError> {
    let mut views = values(sets, VIEWS);
    let Some(i) = views.iter().position(|view| text(view, "ID") == Some(id)) else {
        return Ok(());
    };
    let Some(name) = text(&views[i], "name").map(|name| name.trim().to_string()) else {
        return Ok(());
    };
    views[i]["name"] = json!(name);
    let problem = if name == ListView::DEFAULT {
        Some("Die Spalten der Ansicht 'default' stehen im Abschnitt 'List'".to_string())
    } else if name.starts_with(ListView::RESERVED_PREFIX) {
        Some(format!(
            "Namen mit '{}' am Anfang vergibt der Server",
            ListView::RESERVED_PREFIX
        ))
    } else if name
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | '/' | '@'))
    {
        Some(format!(
            "'{name}': Der Name darf keine Leerzeichen und keines der Zeichen # / @ enthalten. \
             Die Beschriftung steht in 'Title'"
        ))
    } else if views.iter().enumerate().any(|(j, view)| {
        j != i
            && text(view, "name") == Some(&name)
            && text(view, "entity_ID") == text(&views[i], "entity_ID")
    }) {
        Some(format!("Die Ansicht '{name}' gibt es schon"))
    } else {
        None
    };
    match problem {
        Some(problem) => Err(StoreError::Conflict(problem)),
        None => store(sets, VIEWS, &views),
    }
}

/// Nach dem Schreiben der Zeile `id`: Eingaben pruefen und Positionen freimachen.
pub(super) fn after_write(
    sets: &mut Sets,
    set: &str,
    id: &str,
    changed: &Map<String, Value>,
) -> Result<(), StoreError> {
    if set == VIEWS && changed.contains_key("name") {
        return check_view(sets, id);
    }
    if set == FACETS && (changed.contains_key("view") || changed.contains_key("facet")) {
        // Neu gewaehlt: die Zuordnung folgt dem Namen, nicht der bisherigen Ansicht.
        let mut facets = values(sets, FACETS);
        for facet in &mut facets {
            if text(facet, "ID") == Some(id) {
                facet["view_ID"] = Value::Null;
            }
        }
        return store(sets, FACETS, &facets);
    }
    let Some(table) = Table::of(set) else {
        return Ok(());
    };
    let mut rows = values(sets, set);
    let Some(i) = rows.iter().position(|row| text(row, "ID") == Some(id)) else {
        return Ok(());
    };
    if let Some(row) = rows[i].as_object_mut() {
        normalize(row, table.positions)?;
    }
    let owner = text(&rows[i], table.owner).map(str::to_string);
    let entity = table
        .owners(sets)
        .into_iter()
        .find(|(id, _)| Some(id) == owner.as_ref())
        .map(|(_, entity)| entity)
        .unwrap_or_default();
    rows[i]["entity_ID"] = json!(entity);
    let model = Model::new(sets);
    if changed.contains_key("field") {
        check_field(&model, table, &mut rows, i)?;
    }
    let row = rows[i].clone();
    if table.set == FIELDS {
        check_filter(sets, &model, &row, changed)?;
    }
    for key in table.positions {
        if !changed.contains_key(*key) {
            continue;
        }
        if let Some(wanted) = position(&row, key) {
            make_room(&mut rows, id, key, wanted, |other| {
                text(other, table.owner) == owner.as_deref()
            });
        }
    }
    if changed.contains_key("field") {
        place_behind_used(&mut rows, id, table);
    }
    store(sets, set, &rows)
}

/// Filterposition und Vorbelegung einer Zeile der Standardansicht pruefen.
fn check_filter(
    sets: &Sets,
    model: &Model,
    row: &Value,
    changed: &Map<String, Value>,
) -> Result<(), StoreError> {
    let name = text(row, "field").unwrap_or_default();
    let entity = text(row, "entity_ID").unwrap_or_default();
    if ["filter_pos", "field"]
        .iter()
        .any(|key| changed.contains_key(*key))
        && is_set(row, "filter_pos")
    {
        if model.through_collection(entity, name) {
            return Err(StoreError::Conflict(format!(
                "'{name}' fuehrt ueber eine Sammlung und kann kein Filter sein"
            )));
        }
        let measure = values(sets, "FieldSet").iter().any(|field| {
            text(field, "entity_ID") == Some(entity)
                && text(field, "name") == Some(name)
                && text(field, "kind") == Some("Measure")
        });
        if measure {
            return Err(StoreError::Conflict(format!(
                "'{name}' ist ein Feld mit Einheit und kann kein Filter sein"
            )));
        }
    }
    if changed.contains_key("filter_default") && is_set(row, "filter_default") {
        let relation = values(sets, "RelationSet").iter().any(|relation| {
            text(relation, "many_ID") == Some(entity)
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
    Ok(())
}

/// Neue Pfadzeile hinter die Zeilen mit Position setzen, sonst stuende sie am Tabellenende.
fn place_behind_used(rows: &mut Vec<Value>, id: &str, table: &Table) {
    let Some(i) = rows.iter().position(|row| text(row, "ID") == Some(id)) else {
        return;
    };
    let row = rows.remove(i);
    let last = rows.iter().rposition(|other| {
        text(other, table.owner) == text(&row, table.owner)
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

/// Zeilen einer Tabelle beim Einlesen, gesucht nach Eigentuemer und Feldname.
struct Rows {
    table: Table,
    rows: Vec<Value>,
    index: HashMap<(String, String), usize>,
}

impl Rows {
    fn new(sets: &Sets, table: Table) -> Self {
        let rows = values(sets, table.set);
        let index = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let key = (text(row, table.owner)?, text(row, "field")?);
                Some(((key.0.to_string(), key.1.to_string()), i))
            })
            .collect();
        Self { table, rows, index }
    }

    fn set(&mut self, owner: &str, entity: &str, field: &str, key: &str, value: Value) {
        let (table, rows) = (&self.table, &mut self.rows);
        let i = *self
            .index
            .entry((owner.to_string(), field.to_string()))
            .or_insert_with(|| {
                let mut row = json!({
                    "ID": table.unknown_id(owner, field), "IsActiveEntity": true,
                    "entity_ID": entity, "field": field, "label": UNKNOWN_FIELD,
                });
                row[table.owner] = json!(owner);
                rows.push(row);
                rows.len() - 1
            });
        self.rows[i][key] = value;
    }

    fn set_columns(&mut self, owner: &str, entity: &str, view: &Value) {
        for (order, column) in items(view, "columns").iter().enumerate() {
            if let Some(field) = column_field(column) {
                self.set(owner, entity, field, "column_pos", json!(order + 1));
                for key in ["width", "priority"] {
                    self.set(owner, entity, field, key, json!(text(column, key)));
                }
            }
        }
    }
}

/// Zeilen aller Entitaeten aus `base` aufbauen. Setzt die uebrigen Sets voraus.
pub(super) fn project(base: &Value, sets: &mut Sets) -> Result<(), StoreError> {
    let entities: Vec<(&Value, &str, String)> = items(base, "entities")
        .iter()
        .filter_map(|entity| {
            let name = text(entity, "name")?;
            Some((entity, name, id_for("EntitySet", name)))
        })
        .collect();
    let view_id = |entity: &str, view: &str| id_for(VIEWS, &format!("{entity}/{view}"));
    let mut views = Vec::new();
    for (entity, name, entity_id) in &entities {
        for (order, view) in items(entity, "list_views").iter().enumerate() {
            let Some(view_name) = text(view, "name").filter(|v| *v != ListView::DEFAULT) else {
                continue;
            };
            views.push(rec(
                VIEWS,
                view_id(name, view_name),
                json!({
                    "name": view_name, "title": text(view, "title"), "role": text(view, "role"),
                    "tab": view.get("tab").and_then(Value::as_bool).unwrap_or(true),
                    "order": order, "entity_ID": entity_id,
                }),
            ));
        }
    }
    sets.insert(VIEWS.into(), views);
    sync(sets)?;
    let mut list = Rows::new(sets, LIST);
    let mut further = Rows::new(sets, VIEW);
    for (entity, name, entity_id) in &entities {
        for view in items(entity, "list_views") {
            match text(view, "name") {
                Some(ListView::DEFAULT) => list.set_columns(entity_id, entity_id, view),
                Some(view_name) => {
                    further.set_columns(&view_id(name, view_name), entity_id, view);
                }
                None => {}
            }
        }
        for (order, field) in items(entity, "selection_fields").iter().enumerate() {
            if let Some(field) = field.as_str() {
                list.set(entity_id, entity_id, field, "filter_pos", json!(order + 1));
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
            list.set(entity_id, entity_id, field, "filter_default", json!(value));
        }
    }
    for rows in [list, further] {
        store(sets, rows.table.set, &rows.rows)?;
    }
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

/// `list_views` einer Entitaet. `original` ist ihr Stand im Basis-JSON; daraus kommen die Stelle
/// der Standardansicht und Angaben, die der Designer nicht kennt.
pub(super) fn build_views(
    context: &BuildContext,
    entity_id: &str,
    original: &Value,
) -> Result<Vec<Value>, StoreError> {
    let columns = |table: &Table, owner: &str, old: Option<&Value>| {
        let rows = context
            .records(table.set)
            .iter()
            .filter(|row| text(row, table.owner) == Some(owner))
            .filter(|row| position(row, "column_pos").is_some());
        build_columns(&sorted(rows, "column_pos"), old)
    };
    let object = |old: Option<&Value>| old.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut views: Vec<(u64, Map<String, Value>)> = Vec::new();

    let old = view_named(original, ListView::DEFAULT);
    let default = columns(&LIST, entity_id, old);
    if !default.is_empty() {
        // Die Standardansicht hat keinen eigenen Satz. Sie bleibt vor der Ansicht stehen, der sie
        // in der Datei vorangeht.
        let place = items(original, "list_views")
            .iter()
            .skip_while(|view| text(view, "name") != Some(ListView::DEFAULT))
            .skip(1)
            .find_map(|next| {
                context
                    .records(VIEWS)
                    .iter()
                    .filter(|view| text(view, "entity_ID") == Some(entity_id))
                    .find(|view| text(view, "name") == text(next, "name"))
                    .and_then(|view| position(view, "order"))
            });
        let mut view = object(old);
        view.insert("name".into(), json!(ListView::DEFAULT));
        view.insert("columns".into(), Value::Array(default));
        let place = match (place, old) {
            (Some(place), _) => place,
            (None, Some(_)) => u64::MAX - 1,
            (None, None) => 0,
        };
        views.push((place, view));
    }
    for record in context.records(VIEWS) {
        if text(record, "entity_ID") != Some(entity_id) {
            continue;
        }
        let entity = text(original, "name").unwrap_or_default();
        let name = text(record, "name").ok_or_else(|| {
            StoreError::Conflict(format!("{entity}: Eine Listenansicht hat keinen Namen"))
        })?;
        let old = view_named(original, name);
        let columns = columns(&VIEW, text(record, "ID").unwrap_or_default(), old);
        if columns.is_empty() {
            return Err(StoreError::Conflict(format!(
                "{entity}: Die Listenansicht '{name}' braucht mindestens eine Spalte"
            )));
        }
        let mut view = object(old);
        view.insert("name".into(), json!(name));
        for key in ["role", "title"] {
            put(&mut view, key, &json!(text(record, key)));
        }
        if record.get("tab").and_then(Value::as_bool) == Some(false) {
            view.insert("tab".into(), json!(false));
        } else if view.get("tab") != Some(&json!(true)) {
            view.remove("tab");
        }
        view.insert("columns".into(), Value::Array(columns));
        views.push((position(record, "order").unwrap_or(u64::MAX), view));
    }
    views.sort_by_key(|(place, _)| *place);
    Ok(views
        .into_iter()
        .map(|(_, view)| Value::Object(view))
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
