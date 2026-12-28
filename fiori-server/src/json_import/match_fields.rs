//! Abgleichfelder: `lower(name), account_ID`.
//!
//! Die Funktionen gelten nur fuer den Vergleich, nie fuer den gespeicherten Wert. Bei Verweisen
//! gelten sie fuer die Suche nach dem Namen des Zielsatzes.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transform {
    Exact,
    Lower,
    Upper,
}

impl Transform {
    pub fn apply(self, text: &str) -> String {
        match self {
            Transform::Exact => text.to_string(),
            Transform::Lower => text.to_lowercase(),
            Transform::Upper => text.to_uppercase(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchField {
    pub field: String,
    pub transform: Transform,
}

/// Liest die Liste. Leer, doppelte Felder und unbekannte Funktionen sind Fehler.
pub fn parse(text: &str) -> Result<Vec<MatchField>, String> {
    if text.trim().is_empty() {
        return Err("Abgleichfelder fehlen".into());
    }
    let mut fields: Vec<MatchField> = Vec::new();
    for item in text.split(',').map(str::trim) {
        let (transform, field) = match item.split_once('(') {
            None => (Transform::Exact, item),
            Some((function, rest)) => {
                let transform = match function.trim() {
                    "lower" => Transform::Lower,
                    "upper" => Transform::Upper,
                    other => {
                        return Err(format!(
                            "Abgleichfelder: unbekannte Funktion '{other}' (erlaubt: lower, upper)"
                        ));
                    }
                };
                let field = rest
                    .strip_suffix(')')
                    .ok_or_else(|| format!("Abgleichfelder: ')' fehlt in '{item}'"))?;
                (transform, field.trim())
            }
        };
        let valid = !field.is_empty() && field.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !valid {
            return Err(format!("Abgleichfelder: '{item}' ist kein Feld"));
        }
        if fields.iter().any(|f| f.field == field) {
            return Err(format!("Abgleichfelder: '{field}' ist doppelt"));
        }
        fields.push(MatchField {
            field: field.into(),
            transform,
        });
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_functions_are_parsed() {
        let fields = parse(" lower(name) , upper( city ),account_ID").unwrap();
        let expected = [
            ("name", Transform::Lower),
            ("city", Transform::Upper),
            ("account_ID", Transform::Exact),
        ];
        assert_eq!(fields.len(), 3);
        for (field, (name, transform)) in fields.iter().zip(expected) {
            assert_eq!((field.field.as_str(), field.transform), (name, transform));
        }
    }

    #[test]
    fn invalid_lists_are_rejected() {
        for text in [
            "",
            "  ",
            "name,",
            ",name",
            "lower(name",
            "lower()",
            "trim(name)",
            "lower(upper(name))",
            "name, lower(name)",
            "first name",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn transforms_know_umlauts() {
        assert_eq!(Transform::Lower.apply("MÜLLER"), "müller");
        assert_eq!(Transform::Upper.apply("müller"), "MÜLLER");
    }
}
