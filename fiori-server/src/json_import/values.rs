//! Werte aus der Datei an den Spaltentyp anpassen und mit gespeicherten vergleichen.

use chrono::{DateTime, NaiveDate};
use data_store::schema::{Column, DataType};
use serde_json::{Value, json};
use uuid::Uuid;

/// Wert fuer die Spalte pruefen und umwandeln. Texte werden an den Enden gekuerzt,
/// leere Texte sind `null`.
pub fn normalize(column: &Column, value: &Value) -> Result<Value, String> {
    let trimmed = value.as_str().map(str::trim);
    if value.is_null() || trimmed == Some("") {
        return Ok(Value::Null);
    }
    let expected = |what: &str| Err(format!("{}: {what} erwartet, nicht {value}", column.name));
    match &column.data_type {
        DataType::String { max_length } => {
            let text = match (trimmed, value) {
                (Some(text), _) => text.to_string(),
                (None, Value::Number(_) | Value::Bool(_)) => value.to_string(),
                _ => return expected("Text"),
            };
            let length = text.chars().count();
            if let Some(max) = max_length.filter(|max| length > *max as usize) {
                return Err(format!(
                    "{}: Text zu lang ({length} Zeichen, erlaubt {max})",
                    column.name
                ));
            }
            Ok(json!(text))
        }
        DataType::Bool => match value {
            Value::Bool(_) => Ok(value.clone()),
            _ => expected("true oder false"),
        },
        DataType::Int32 | DataType::Int64 => {
            let number = match trimmed {
                Some(text) => text.parse::<i64>().ok(),
                None => value.as_i64().or_else(|| {
                    // Tabellenprogramme liefern ganze Zahlen auch als `5.0`.
                    let number = value.as_f64()?;
                    (number.fract() == 0.0 && number.abs() < 9e15).then_some(number as i64)
                }),
            };
            match number {
                Some(n) if column.data_type == DataType::Int64 || i32::try_from(n).is_ok() => {
                    Ok(json!(n))
                }
                _ => expected("ganze Zahl"),
            }
        }
        DataType::Decimal { .. } => {
            let text = match (trimmed, value) {
                (Some(text), _) => text.to_string(),
                (None, Value::Number(number)) => number.to_string(),
                _ => return expected("Zahl"),
            };
            if is_plain_decimal(&text) {
                Ok(json!(text))
            } else {
                expected("Zahl mit Punkt als Dezimalzeichen")
            }
        }
        DataType::Date => match trimmed {
            Some(text) if NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok() => Ok(json!(text)),
            _ => expected("Datum im Format JJJJ-MM-TT"),
        },
        DataType::DateTimeOffset => match trimmed {
            Some(text) if DateTime::parse_from_rfc3339(text).is_ok() => Ok(json!(text)),
            _ => expected("Zeitpunkt mit Zeitzone, z. B. 2026-01-31T08:00:00Z"),
        },
        DataType::Guid => match trimmed.map(Uuid::parse_str) {
            Some(Ok(id)) => Ok(json!(id.to_string())),
            _ => expected("GUID"),
        },
        DataType::Binary => match trimmed {
            Some(_) => Ok(value.clone()),
            None => expected("Text"),
        },
    }
}

fn is_plain_decimal(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let text = text.strip_prefix('-').unwrap_or(text);
    match text.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(text),
    }
}

/// Einheitliche Schreibweise fuer Vergleiche: Derselbe Wert ergibt denselben Text, auch
/// wenn der Store ihn anders darstellt (`1.50` und `1.5`, Zeitzonen). `null` ist `None`.
pub fn comparable(column: &Column, value: &Value) -> Option<String> {
    let text = match value {
        Value::Null => return None,
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    Some(match &column.data_type {
        DataType::Decimal { scale, .. } => decimal_key(&text, *scale as usize),
        DataType::DateTimeOffset => DateTime::parse_from_rfc3339(&text)
            .map(|time| time.timestamp_micros().to_string())
            .unwrap_or(text),
        DataType::Guid => text.to_lowercase(),
        _ => text,
    })
}

/// Auf die Nachkommastellen der Spalte gerundet, denn so speichert PostgreSQL. Reicht die
/// Genauigkeit von `f64` dafuer nicht, zaehlt der exakte Text.
fn decimal_key(text: &str, scale: usize) -> String {
    let whole = text.trim_start_matches('-').split('.').next().unwrap_or("");
    match text.parse::<f64>() {
        Ok(number) if whole.len() + scale <= 15 => {
            let key = format!("{number:.scale$}");
            if key.trim_start_matches(['-', '0', '.']).is_empty() {
                "0".into()
            } else {
                key
            }
        }
        _ if text.contains('.') => text.trim_end_matches('0').trim_end_matches('.').to_string(),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(data_type: DataType) -> Column {
        Column::new("feld", data_type)
    }

    const MONEY: DataType = DataType::Decimal {
        precision: 15,
        scale: 2,
    };

    #[test]
    fn values_are_adapted_to_the_column() {
        let text = DataType::String {
            max_length: Some(5),
        };
        for (data_type, value, expected) in [
            (text.clone(), json!("  Süd  "), json!("Süd")),
            (text.clone(), json!("   "), Value::Null),
            (text.clone(), json!(4711), json!("4711")),
            (text, json!("äöüßé"), json!("äöüßé")),
            (DataType::Int32, json!(5.0), json!(5)),
            (DataType::Int32, json!(" 7 "), json!(7)),
            (MONEY, json!(1.5), json!("1.5")),
            (MONEY, json!("-12.30"), json!("-12.30")),
            (DataType::Date, json!("2026-02-28"), json!("2026-02-28")),
            (DataType::Bool, json!(false), json!(false)),
            (DataType::Int64, Value::Null, Value::Null),
        ] {
            let column = column(data_type);
            assert_eq!(normalize(&column, &value).unwrap(), expected, "{value}");
        }
    }

    #[test]
    fn unsuitable_values_are_rejected() {
        let text = DataType::String {
            max_length: Some(3),
        };
        for (data_type, value) in [
            (text.clone(), json!("lang")),
            (text, json!(["a"])),
            (DataType::Int32, json!(1.5)),
            (DataType::Int32, json!(3_000_000_000_i64)),
            (MONEY, json!("12,50")),
            (MONEY, json!("1.200,50")),
            (MONEY, json!("abc")),
            (DataType::Date, json!("31.12.2026")),
            (DataType::Date, json!("2026-02-30")),
            (DataType::DateTimeOffset, json!("2026-01-01T08:00:00")),
            (DataType::Bool, json!("ja")),
            (DataType::Guid, json!("Muster GmbH")),
        ] {
            assert!(normalize(&column(data_type), &value).is_err(), "{value}");
        }
    }

    #[test]
    fn equal_values_compare_equal() {
        let equal = |data_type: DataType, a: Value, b: Value| {
            let column = column(data_type);
            comparable(&column, &a) == comparable(&column, &b)
        };
        assert!(equal(MONEY, json!("1.50"), json!(1.5)));
        assert!(equal(MONEY, json!("0.30"), json!("0.30000000000000004")));
        assert!(equal(MONEY, json!("-0.001"), json!("0")));
        assert!(!equal(MONEY, json!("1.50"), json!("1.51")));
        let exact = DataType::Decimal {
            precision: 30,
            scale: 2,
        };
        assert!(!equal(
            exact.clone(),
            json!("12345678901234567.01"),
            json!("12345678901234567.02")
        ));
        assert!(equal(
            exact,
            json!("12345678901234560"),
            json!("12345678901234560.00")
        ));
        assert!(equal(
            DataType::DateTimeOffset,
            json!("2026-01-01T09:00:00+01:00"),
            json!("2026-01-01T08:00:00.000Z")
        ));
    }
}
