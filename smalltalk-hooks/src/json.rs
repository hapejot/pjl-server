//! `PjlJsonObject`: Datensaetze als Smalltalk-Objekte. Aufbau und Feldzugriff laufen in Rust,
//! damit auch lange Listen schnell uebergeben werden.

use std::error::Error;
use std::sync::{Arc, Mutex};

use serde_json::Value as Json;
use st::memory::{SmalltalkClass, SmalltalkObject, SmalltalkString, Value};

type ResultValue = Result<Value, Box<dyn Error + Send + Sync>>;

pub(crate) const CLASS: &str = "PjlJsonObject";
/// Reihenfolge der Instanzvariablen.
const KEYS: usize = 0;
const VALUES: usize = 1;
const COUNT: usize = 2;
/// Ein Skript soll nicht unbegrenzt Felder anlegen; die Suche ist linear.
const MAX_FIELDS: usize = 1_000;

pub(crate) fn array(items: Vec<Value>) -> Value {
    Value::Array(Arc::new(Mutex::new(items)))
}

/// Text eines Strings oder Symbols, sonst `None`.
pub(crate) fn text(value: &Value) -> Result<Option<String>, String> {
    match value {
        Value::String(text) => text.to_rust_string().map(Some),
        // Der Interpreter speichert Symbole mit ihrem `#`.
        Value::Symbol(text) => Ok(Some(text.strip_prefix('#').unwrap_or(text).to_string())),
        _ => Ok(None),
    }
}

/// Wandelt JSON in Smalltalk-Werte; `class` ist die Klasse `PjlJsonObject`.
pub(crate) fn to_smalltalk(value: &Json, class: &SmalltalkClass) -> Result<Value, String> {
    Ok(match value {
        Json::Null => Value::Nil,
        Json::Bool(value) => Value::Boolean(*value),
        Json::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(value), _) => Value::Integer(value),
            (None, Some(value)) => Value::Float(value),
            _ => return Err(format!("Zahl nicht darstellbar: {number}")),
        },
        Json::String(text) => Value::String(SmalltalkString::new(text)?),
        Json::Array(items) => array(
            items
                .iter()
                .map(|item| to_smalltalk(item, class))
                .collect::<Result<_, _>>()?,
        ),
        Json::Object(map) => {
            let mut keys = Vec::with_capacity(map.len());
            let mut values = Vec::with_capacity(map.len());
            for (key, value) in map {
                keys.push(Value::String(SmalltalkString::new(key)?));
                values.push(to_smalltalk(value, class)?);
            }
            let object = SmalltalkObject::new(class.clone());
            object.set_instance_var(COUNT, count(keys.len())?)?;
            object.set_instance_var(KEYS, array(keys))?;
            object.set_instance_var(VALUES, array(values))?;
            Value::Object(object)
        }
    })
}

fn count(len: usize) -> Result<Value, String> {
    i64::try_from(len)
        .map(Value::Integer)
        .map_err(|error| error.to_string())
}

type Items = Arc<Mutex<Vec<Value>>>;

/// Schluessel, Werte und Anzahl. Ohne `initialize` ist das Objekt leer.
fn parts(object: &SmalltalkObject) -> Result<Option<(Items, Items, usize)>, String> {
    match (
        object.get_instance_var(KEYS)?,
        object.get_instance_var(VALUES)?,
        object.get_instance_var(COUNT)?,
    ) {
        (Value::Nil, Value::Nil, Value::Nil) => Ok(None),
        (Value::Array(keys), Value::Array(values), Value::Integer(count)) => {
            Ok(Some((keys, values, usize::try_from(count).unwrap_or(0))))
        }
        _ => Err("PjlJsonObject hat ein ungueltiges Layout".into()),
    }
}

fn position(keys: &Items, count: usize, key: &str) -> Result<Option<usize>, String> {
    let keys = keys.lock().map_err(|error| error.to_string())?;
    for (index, candidate) in keys.iter().take(count).enumerate() {
        if text(candidate)?.as_deref() == Some(key) {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

fn receiver(value: &Value) -> Result<&SmalltalkObject, String> {
    match value {
        Value::Object(object) => Ok(object),
        _ => Err("PjlJsonObject erwartet".into()),
    }
}

/// `at: key`, ohne Eintrag nil.
pub(crate) fn at(this: &Value, args: &[Value]) -> ResultValue {
    let (Some((keys, values, count)), [key]) = (parts(receiver(this)?)?, args) else {
        return Ok(Value::Nil);
    };
    let Some(key) = text(key)? else {
        return Ok(Value::Nil);
    };
    let Some(index) = position(&keys, count, &key)? else {
        return Ok(Value::Nil);
    };
    let values = values.lock().map_err(|error| error.to_string())?;
    Ok(values.get(index).cloned().unwrap_or(Value::Nil))
}

pub(crate) fn includes_key(this: &Value, args: &[Value]) -> ResultValue {
    let (Some((keys, _, count)), [key]) = (parts(receiver(this)?)?, args) else {
        return Ok(Value::Boolean(false));
    };
    Ok(Value::Boolean(match text(key)? {
        Some(key) => position(&keys, count, &key)?.is_some(),
        None => false,
    }))
}

/// `at: key put: value`, liefert den Wert.
pub(crate) fn at_put(this: &Value, args: &[Value]) -> ResultValue {
    let object = receiver(this)?;
    let [key, value] = args else {
        return Err("PjlJsonObject: Schluessel und Wert erwartet".into());
    };
    let Some(name) = text(key)? else {
        return Err("Smalltalk error: PjlJsonObject: Der Schluessel muss ein Text sein".into());
    };
    let (keys, values, size) = match parts(object)? {
        Some(parts) => parts,
        None => {
            let empty = || Arc::new(Mutex::new(Vec::new()));
            let (keys, values): (Items, Items) = (empty(), empty());
            object.set_instance_var(KEYS, Value::Array(keys.clone()))?;
            object.set_instance_var(VALUES, Value::Array(values.clone()))?;
            object.set_instance_var(COUNT, Value::Integer(0))?;
            (keys, values, 0)
        }
    };
    let index = match position(&keys, size, &name)? {
        Some(index) => index,
        None if size >= MAX_FIELDS => {
            return Err(
                "Smalltalk error: PjlJsonObject: maximale Feldanzahl ueberschritten".into(),
            );
        }
        None => {
            // Kopie, damit ein spaeter veraenderter String den Schluessel nicht mitaendert.
            put(&keys, size, Value::String(SmalltalkString::new(&name)?))?;
            object.set_instance_var(COUNT, count(size + 1)?)?;
            size
        }
    };
    put(&values, index, value.clone())?;
    Ok(value.clone())
}

fn put(items: &Items, index: usize, value: Value) -> Result<(), String> {
    let mut items = items.lock().map_err(|error| error.to_string())?;
    if index >= items.len() {
        items.resize(index + 1, Value::Nil);
    }
    items[index] = value;
    Ok(())
}
