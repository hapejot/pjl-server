//! Felder einer Entitaet im Designer: Art, Bezug und Position.
//!
//! Was ein Feld ist, steht in `ddic.json` auf mehrere Angaben verteilt (`Atom`/`Measure`,
//! `edm_type`, `multiline`, `link`, `value_list`). `FieldSet` fuehrt sie weiter einzeln. Fuer die
//! Oberflaeche leitet [`sync`] daraus ab:
//!
//! * `category`: die Art, siehe [`Category`],
//! * `reference`: je nach Art Festwertliste, Zielentitaet oder Einheitenfeld,
//! * `position`: Platz in der Reihenfolge der Felder, lueckenlos ab 1,
//! * `hide_*`: Angaben, die zur Art nicht passen und leer sind.
//!
//! [`after_write`] schreibt Eingaben dorthin zurueck. Kombinationen, die keine Art beschreibt,
//! bleiben so lange erhalten, bis jemand die Art aendert.

use std::collections::HashMap;

use data_store::StoreError;
use serde_json::{Map, Value, json};
use spec::entity_spec::DEFAULT_TITLE_FIELD;

use super::list_fields::{is_set, normalize, position, store};
use super::members::{by_id, values};
use super::{Sets, text};

pub(super) const SET: &str = "FieldSet";

/// Woraus der Bezug gewaehlt wird; Filterwert der Wertehilfe (`EntityMember/entity`). Bei
/// Betraegen und Mengen ist es der Name der Entitaet selbst.
pub(super) const VALUE_LISTS: &str = "(value lists)";
pub(super) const ENTITIES: &str = "(entities)";
const NO_REFERENCE: &str = "(no reference)";

const INTEGERS: [&str; 5] = [
    "Edm.Int32",
    "Edm.Int64",
    "Edm.Int16",
    "Edm.Byte",
    "Edm.SByte",
];
const DECIMALS: [&str; 3] = ["Edm.Decimal", "Edm.Double", "Edm.Single"];
const TIMESTAMPS: [&str; 2] = ["Edm.DateTimeOffset", "Edm.DateTime"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Text,
    LongText,
    Link,
    Integer,
    Decimal,
    YesNo,
    Date,
    Timestamp,
    Amount,
    Quantity,
    ValueList,
    Reference,
    /// Technische Typen wie `Edm.Guid` und `Edm.Binary`.
    Other,
}

/// Anzeigenamen in der Reihenfolge von [`Category`].
pub(super) const CATEGORIES: [&str; 13] = [
    "Text",
    "Long Text",
    "Link",
    "Integer",
    "Decimal",
    "Yes/No",
    "Date",
    "Timestamp",
    "Amount",
    "Quantity",
    "Value List",
    "Reference",
    "Other",
];

const ALL: [Category; 13] = [
    Category::Text,
    Category::LongText,
    Category::Link,
    Category::Integer,
    Category::Decimal,
    Category::YesNo,
    Category::Date,
    Category::Timestamp,
    Category::Amount,
    Category::Quantity,
    Category::ValueList,
    Category::Reference,
    Category::Other,
];

impl Category {
    fn name(self) -> &'static str {
        CATEGORIES[self as usize]
    }

    fn parse(name: &str) -> Option<Self> {
        ALL.into_iter().find(|category| category.name() == name)
    }

    fn of(row: &Value) -> Self {
        if text(row, "kind") == Some("Measure") {
            return if text(row, "measure_kind") == Some("Unit") {
                Self::Quantity
            } else {
                Self::Amount
            };
        }
        match text(row, "value_help_type") {
            Some("FieldValueList") => return Self::ValueList,
            Some("EntityRef") => return Self::Reference,
            _ => {}
        }
        match text(row, "type").unwrap_or("Edm.String") {
            "Edm.String" if flag(row, "multiline") => Self::LongText,
            "Edm.String" if flag(row, "link") => Self::Link,
            "Edm.String" => Self::Text,
            "Edm.Boolean" => Self::YesNo,
            "Edm.Date" => Self::Date,
            other if INTEGERS.contains(&other) => Self::Integer,
            other if DECIMALS.contains(&other) => Self::Decimal,
            other if TIMESTAMPS.contains(&other) => Self::Timestamp,
            _ => Self::Other,
        }
    }

    fn is_measure(self) -> bool {
        matches!(self, Self::Amount | Self::Quantity)
    }

    /// Zulaessige EDM-Typen, der erste ist die Vorgabe.
    fn types(self) -> &'static [&'static str] {
        match self {
            Self::Text | Self::LongText | Self::Link | Self::ValueList => &["Edm.String"],
            Self::Integer => &INTEGERS,
            Self::Decimal => &DECIMALS,
            Self::YesNo => &["Edm.Boolean"],
            Self::Date => &["Edm.Date"],
            Self::Timestamp => &TIMESTAMPS,
            Self::Amount | Self::Quantity => &["Edm.Decimal"],
            Self::Reference => &["Edm.String", "Edm.Guid", "Edm.Int32", "Edm.Int64"],
            Self::Other => &["Edm.Guid", "Edm.Binary"],
        }
    }
}

fn flag(row: &Value, key: &str) -> bool {
    row.get(key).and_then(Value::as_bool) == Some(true)
}

/// Namen, die der Bezug braucht.
struct Names {
    entities: HashMap<String, String>,
    lists: HashMap<String, String>,
}

impl Names {
    fn new(sets: &Sets) -> Self {
        Self {
            entities: by_id(&values(sets, "EntitySet"), "name"),
            lists: by_id(&values(sets, "ValueListSet"), "name"),
        }
    }

    fn reference(&self, category: Category, row: &Value) -> Option<String> {
        match category {
            Category::ValueList => text(row, "value_list_ID")
                .and_then(|id| self.lists.get(id))
                .cloned(),
            // Bezeichnet das Set keine Entitaet des Modells, steht es hier unveraendert.
            Category::Reference => text(row, "entity_set").map(|set| {
                set.strip_suffix("Set")
                    .filter(|name| self.entities.values().any(|entity| entity == name))
                    .unwrap_or(set)
                    .to_string()
            }),
            Category::Amount | Category::Quantity => text(row, "unit_field").map(str::to_string),
            _ => None,
        }
    }

    fn scope(&self, category: Category, row: &Value) -> &str {
        match category {
            Category::ValueList => VALUE_LISTS,
            Category::Reference => ENTITIES,
            Category::Amount | Category::Quantity => text(row, "entity_ID")
                .and_then(|id| self.entities.get(id))
                .map_or(NO_REFERENCE, String::as_str),
            _ => NO_REFERENCE,
        }
    }
}

/// Abgeleitete Angaben aller Felder nachfuehren. Die Reihenfolge der Zeilen bleibt, damit die
/// Tabelle beim Bearbeiten nicht springt; [`arrange`] ordnet sie beim Sichern.
pub(super) fn sync(sets: &mut Sets) -> Result<(), StoreError> {
    let names = Names::new(sets);
    let mut rows = values(sets, SET);
    for row in &mut rows {
        let category = Category::of(row);
        let edm_type = text(row, "type").unwrap_or("Edm.String").to_string();
        let string = edm_type == "Edm.String" && !category.is_measure();
        let decimal = edm_type == "Edm.Decimal" || category.is_measure();
        let formatted = matches!(
            category,
            Category::Integer | Category::Decimal | Category::Date | Category::Timestamp
        );
        let lookup = category == Category::Reference;
        let help = lookup || category == Category::ValueList;
        // Gesetzte Angaben bleiben sichtbar, auch wenn sie ungewoehnlich sind.
        let hide = |relevant: bool, keys: &[&str]| {
            json!(!relevant && !keys.iter().any(|key| is_set(row, key)))
        };
        let derived = json!({
            "type": edm_type,
            "category": category.name(),
            "reference": names.reference(category, row),
            "reference_scope": names.scope(category, row),
            "reference_control": if names.scope(category, row) == NO_REFERENCE { 1 } else { 7 },
            "hide_type": category.is_measure(),
            "hide_length": hide(string, &["max_length"]),
            "hide_precision": hide(decimal, &["precision", "scale"]),
            "hide_format": hide(formatted, &["display_format"]),
            "hide_lookup": !lookup,
            "hide_help": !help,
        });
        if let (Some(row), Value::Object(derived)) = (row.as_object_mut(), derived) {
            row.extend(derived);
        }
    }
    number(&mut rows, None);
    store(sets, SET, &rows)
}

/// Felder je Entitaet nach ihrer Position ordnen.
pub(super) fn arrange(sets: &mut Sets) -> Result<(), StoreError> {
    let mut rows = values(sets, SET);
    // Stabil: Entitaeten in der Reihenfolge ihres ersten Felds, Felder ohne Position ans Ende.
    let mut entities: HashMap<String, usize> = HashMap::new();
    for row in &rows {
        let next = entities.len();
        entities.entry(owner(row)).or_insert(next);
    }
    rows.sort_by_key(|row| {
        (
            entities.get(&owner(row)).copied(),
            position(row, "position").unwrap_or(u64::MAX),
        )
    });
    store(sets, SET, &rows)
}

fn owner(row: &Value) -> String {
    text(row, "entity_ID").unwrap_or_default().to_string()
}

/// Positionen je Entitaet lueckenlos vergeben. `moved` steht danach genau an der Position, die
/// in seiner Zeile steht, die uebrigen Felder behalten ihre Reihenfolge untereinander.
fn number(rows: &mut [Value], moved: Option<usize>) {
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for i in (0..rows.len()).filter(|i| Some(*i) != moved) {
        groups.entry(owner(&rows[i])).or_default().push(i);
    }
    if let Some(i) = moved {
        groups.entry(owner(&rows[i])).or_default();
    }
    for (entity, mut order) in groups {
        order.sort_by_key(|&i| position(&rows[i], "position").unwrap_or(u64::MAX));
        if let Some(i) = moved.filter(|&i| owner(&rows[i]) == entity) {
            let wanted = position(&rows[i], "position").unwrap_or(u64::MAX);
            let index = usize::try_from(wanted.saturating_sub(1)).unwrap_or(usize::MAX);
            order.insert(index.min(order.len()), i);
        }
        for (number, i) in order.into_iter().enumerate() {
            rows[i]["position"] = json!(number + 1);
        }
    }
}

/// Nach dem Schreiben des Felds `id`: Art, Bezug und Position uebernehmen.
pub(super) fn after_write(
    sets: &mut Sets,
    set: &str,
    id: &str,
    changed: &Map<String, Value>,
) -> Result<(), StoreError> {
    let has = |key: &str| changed.contains_key(key);
    if set != SET || !(has("category") || has("reference") || has("position")) {
        return Ok(());
    }
    let mut rows = values(sets, SET);
    let Some(i) = rows.iter().position(|row| text(row, "ID") == Some(id)) else {
        return Ok(());
    };
    if has("category") {
        let name = text(&rows[i], "category").unwrap_or(Category::Text.name());
        let category = Category::parse(name).ok_or_else(|| {
            StoreError::Conflict(format!(
                "Art '{name}' gibt es nicht, erlaubt: {}",
                CATEGORIES.join(", ")
            ))
        })?;
        if category != Category::of(&rows[i]) {
            set_category(&mut rows[i], category);
        }
    }
    if has("reference") {
        set_reference(sets, &mut rows[i])?;
    }
    if has("position") {
        if let Some(row) = rows[i].as_object_mut() {
            normalize(row, &["position"])?;
        }
        number(&mut rows, Some(i));
    }
    store(sets, SET, &rows)
}

/// Stellt ein Feld auf `category` um. Angaben, die nicht mehr passen, werden geleert.
fn set_category(row: &mut Value, category: Category) {
    let types = category.types();
    let edm_type = text(row, "type")
        .filter(|current| types.contains(current))
        .unwrap_or(types[0])
        .to_string();
    let mut clear = vec![
        "display_format",
        "value_list_ID",
        "entity_set",
        "key_property",
        "display_property",
    ];
    if category.is_measure() {
        // Zwischen Betrag und Menge gewechselt: das Einheitenfeld passt nicht mehr.
        clear.extend(["max_length", "computed", "immutable"]);
        row["measure_kind"] = json!(if category == Category::Quantity {
            "Unit"
        } else {
            "Currency"
        });
    } else {
        clear.push("measure_kind");
        if edm_type != "Edm.String" {
            clear.push("max_length");
        }
        if edm_type != "Edm.Decimal" {
            clear.extend(["precision", "scale"]);
        }
    }
    clear.push("unit_field");
    for key in clear {
        row[key] = Value::Null;
    }
    row["type"] = json!(edm_type);
    row["kind"] = json!(if category.is_measure() {
        "Measure"
    } else {
        "Atom"
    });
    row["multiline"] = json!(category == Category::LongText);
    row["link"] = json!(category == Category::Link);
    row["prefer_dialog"] = json!(false);
    row["value_help_type"] = json!(match category {
        Category::ValueList => "FieldValueList",
        Category::Reference => "EntityRef",
        _ => "None",
    });
}

/// Traegt den Bezug dort ein, wo ihn die Art des Felds erwartet.
fn set_reference(sets: &Sets, row: &mut Value) -> Result<(), StoreError> {
    let name = text(row, "reference")
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    match Category::of(row) {
        Category::ValueList => {
            let lists = by_id(&values(sets, "ValueListSet"), "name");
            let id = match &name {
                Some(name) => {
                    let id = lists.iter().find(|(_, list)| *list == name);
                    Some(id.map(|(id, _)| id).ok_or_else(|| {
                        StoreError::Conflict(format!("Festwertliste '{name}' gibt es nicht"))
                    })?)
                }
                None => None,
            };
            row["value_list_ID"] = json!(id);
        }
        Category::Reference => {
            let entities = values(sets, "EntitySet");
            let entity = entities
                .iter()
                .find(|entity| name.is_some() && text(entity, "name") == name.as_deref());
            let set = match (&name, entity) {
                (Some(name), Some(_)) => Some(format!("{name}Set")),
                // Sets ausserhalb des Modells (Erweiterungen) mit vollem Namen.
                (Some(name), None) if name.ends_with("Set") => Some(name.clone()),
                (Some(name), None) => {
                    return Err(StoreError::Conflict(format!(
                        "Entitaet '{name}' gibt es nicht"
                    )));
                }
                (None, _) => None,
            };
            if text(row, "entity_set") != set.as_deref() {
                // Schluessel und Anzeigefeld gehoerten zum bisherigen Ziel.
                // Verweist schon ein anderes Feld dorthin, gilt dessen Angabe (etwa `code`).
                let fields = values(sets, SET);
                let known = fields.iter().find(|field| {
                    set.is_some()
                        && text(field, "ID") != text(row, "ID")
                        && Category::of(field) == Category::Reference
                        && text(field, "entity_set") == set.as_deref()
                });
                let of_known = |key| known.and_then(|f| text(f, key)).map(str::to_string);
                row["key_property"] = json!(of_known("key_property"));
                row["display_property"] = json!(
                    of_known("display_property").or_else(|| entity.and_then(|e| title_of(sets, e)))
                );
                row["entity_set"] = json!(set);
            }
        }
        Category::Amount | Category::Quantity => row["unit_field"] = json!(name),
        other => {
            if let Some(name) = name {
                return Err(StoreError::Conflict(format!(
                    "Bezug '{name}': ein Feld der Art '{}' hat keinen Bezug",
                    other.name()
                )));
            }
        }
    }
    Ok(())
}

/// Titelfeld einer Entitaet, ersatzweise ihr Feld `name`.
fn title_of(sets: &Sets, entity: &Value) -> Option<String> {
    if let Some(title) = text(entity, "title_field") {
        return Some(title.to_string());
    }
    values(sets, SET)
        .iter()
        .any(|field| {
            text(field, "entity_ID") == text(entity, "ID")
                && text(field, "name") == Some(DEFAULT_TITLE_FIELD)
        })
        .then(|| DEFAULT_TITLE_FIELD.to_string())
}

/// Vor dem Schreiben nach `ddic.json`: Arten mit Bezug brauchen ihn.
pub(super) fn check(row: &Value) -> Result<(), StoreError> {
    let (key, missing) = match Category::of(row) {
        Category::ValueList => ("value_list_ID", "die Festwertliste"),
        Category::Reference => ("entity_set", "die Zielentitaet"),
        Category::Amount | Category::Quantity => ("unit_field", "das Einheitenfeld"),
        _ => return Ok(()),
    };
    if is_set(row, key) {
        return Ok(());
    }
    Err(StoreError::Conflict(format!(
        "Feld '{}' ({}): {missing} fehlt, siehe 'Reference'",
        text(row, "name").unwrap_or_default(),
        Category::of(row).name()
    )))
}

#[cfg(test)]
mod tests;
