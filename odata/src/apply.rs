//! `$apply` (OData Data Aggregation) in einem begrenzten Umfang:
//!
//! ```text
//! filter(<Ausdruck>)/groupby((<Pfad>,...),aggregate(<Ausdruck>,...))
//! filter(<Ausdruck>)/aggregate(<Ausdruck>,...)
//! ```
//!
//! Aggregate: `$count as X` sowie `<Pfad> with countdistinct|min|max as X`. Alles andere ist ein
//! Fehler und wird nicht stillschweigend ausgelassen.

use crate::query::{BinOp, Expr};

/// Zerlegtes `$apply`.
#[derive(Debug, Clone)]
pub struct Apply {
    pub filter: Option<Expr>,
    pub grouping: Grouping,
}

/// Gruppierung und Kennzahlen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Grouping {
    /// Pfade wie `["tag", "name"]`. Leer: ein Ergebnis ueber alle Saetze.
    pub keys: Vec<Vec<String>>,
    pub aggregates: Vec<Aggregate>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    pub alias: String,
    pub function: AggregateFunction,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AggregateFunction {
    Count,
    CountDistinct(Vec<String>),
    Min(Vec<String>),
    Max(Vec<String>),
}

impl AggregateFunction {
    /// Ausgewertetes Feld; `$count` hat keines.
    pub fn path(&self) -> Option<&[String]> {
        match self {
            Self::Count => None,
            Self::CountDistinct(path) | Self::Min(path) | Self::Max(path) => Some(path),
        }
    }
}

impl Apply {
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut filter: Option<Expr> = None;
        let mut grouping: Option<Grouping> = None;
        for step in split_top_level(input, '/')? {
            let (name, args) = call(step)?;
            if grouping.is_some() {
                return Err(format!(
                    "'{name}' nach der Gruppierung wird nicht unterstuetzt"
                ));
            }
            match name {
                "filter" => {
                    let next = Expr::parse(args)?;
                    filter = Some(match filter.take() {
                        Some(previous) => Expr::BinaryOp {
                            op: BinOp::And,
                            left: Box::new(previous),
                            right: Box::new(next),
                        },
                        None => next,
                    });
                }
                "groupby" => grouping = Some(parse_groupby(args)?),
                "aggregate" => {
                    grouping = Some(Grouping {
                        keys: vec![],
                        aggregates: parse_aggregates(args)?,
                    });
                }
                other => {
                    return Err(format!(
                        "'{other}' wird nicht unterstuetzt (moeglich: filter, groupby, aggregate)"
                    ));
                }
            }
        }
        let grouping = grouping.ok_or("groupby oder aggregate fehlt")?;
        grouping.check_names()?;
        Ok(Self { filter, grouping })
    }
}

impl Grouping {
    fn check_names(&self) -> Result<(), String> {
        for (at, key) in self.keys.iter().enumerate() {
            if self.keys[..at].contains(key) {
                return Err(format!("'{}' kommt doppelt vor", key.join("/")));
            }
        }
        for (at, aggregate) in self.aggregates.iter().enumerate() {
            let alias = &aggregate.alias;
            if self.keys.iter().any(|key| key[0] == *alias)
                || self.aggregates[..at].iter().any(|a| a.alias == *alias)
            {
                return Err(format!("'{alias}' kommt doppelt vor"));
            }
        }
        Ok(())
    }
}

fn parse_groupby(args: &str) -> Result<Grouping, String> {
    let parts = split_top_level(args, ',')?;
    let (keys, aggregates) = match parts.as_slice() {
        [keys] => (keys, vec![]),
        [keys, aggregate] => {
            let (name, args) = call(aggregate)?;
            if name != "aggregate" {
                return Err(format!("groupby: '{name}' statt aggregate"));
            }
            (keys, parse_aggregates(args)?)
        }
        _ => return Err("groupby erwartet ((Felder),aggregate(...))".into()),
    };
    let keys = keys
        .strip_prefix('(')
        .and_then(|keys| keys.strip_suffix(')'))
        .ok_or("groupby: Felder stehen in Klammern, z. B. groupby((status))")?;
    if keys.contains(['(', ')']) {
        return Err("groupby: rollup und Ausdruecke werden nicht unterstuetzt".into());
    }
    let keys = keys.split(',').map(path).collect::<Result<_, _>>()?;
    Ok(Grouping { keys, aggregates })
}

fn parse_aggregates(args: &str) -> Result<Vec<Aggregate>, String> {
    split_top_level(args, ',')?
        .into_iter()
        .map(|item| {
            let words: Vec<&str> = item.split_whitespace().collect();
            let (function, alias) = match words.as_slice() {
                ["$count", "as", alias] => (AggregateFunction::Count, alias),
                [field, "with", method, "as", alias] => {
                    let field = path(field)?;
                    let function = match *method {
                        "countdistinct" => AggregateFunction::CountDistinct(field),
                        "min" => AggregateFunction::Min(field),
                        "max" => AggregateFunction::Max(field),
                        other => {
                            return Err(format!(
                            "'{other}' wird nicht unterstuetzt (moeglich: countdistinct, min, max)"
                        ))
                        }
                    };
                    (function, alias)
                }
                _ => {
                    return Err(format!(
                        "aggregate: '{item}' statt '$count as Name' oder 'Feld with Methode as Name'"
                    ))
                }
            };
            Ok(Aggregate {
                alias: identifier(alias)?,
                function,
            })
        })
        .collect()
}

fn path(text: &str) -> Result<Vec<String>, String> {
    text.trim().split('/').map(identifier).collect()
}

fn identifier(text: &str) -> Result<String, String> {
    let valid = text
        .chars()
        .enumerate()
        .all(|(at, c)| c == '_' || c.is_ascii_alphabetic() || (at > 0 && c.is_ascii_digit()));
    if text.is_empty() || !valid {
        return Err(format!("'{text}' ist kein gueltiger Name"));
    }
    Ok(text.to_string())
}

/// `name(args)`.
fn call(text: &str) -> Result<(&str, &str), String> {
    text.split_once('(')
        .and_then(|(name, rest)| Some((name.trim(), rest.strip_suffix(')')?)))
        .ok_or_else(|| format!("'{text}' ist keine Transformation"))
}

/// Teilt an `separator`, ausser in Klammern und Textliteralen.
fn split_top_level(text: &str, separator: char) -> Result<Vec<&str>, String> {
    let mut parts = vec![];
    let (mut depth, mut quoted, mut start) = (0usize, false, 0);
    for (at, c) in text.char_indices() {
        match c {
            // `''` im Literal schaltet zweimal um und bleibt damit im Literal.
            '\'' => quoted = !quoted,
            _ if quoted => {}
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1).ok_or("schliessende Klammer zu viel")?,
            c if c == separator && depth == 0 => {
                parts.push(text[start..at].trim());
                start = at + c.len_utf8();
            }
            _ => {}
        }
    }
    if quoted || depth > 0 {
        return Err("Klammer oder Anfuehrungszeichen nicht geschlossen".into());
    }
    parts.push(text[start..].trim());
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_group_and_aggregates() {
        let apply = Apply::parse(
            "filter(contains(name,')/(') and a eq 1)/filter(b eq 'x''y')/\
             groupby((tag_ID, tag/name), aggregate($count as n, video_ID with countdistinct as v))",
        )
        .unwrap();
        assert!(matches!(
            apply.filter,
            Some(Expr::BinaryOp { op: BinOp::And, .. })
        ));
        assert_eq!(
            apply.grouping.keys,
            [
                vec!["tag_ID".to_string()],
                vec!["tag".into(), "name".into()]
            ]
        );
        assert_eq!(
            apply.grouping.aggregates[0].function,
            AggregateFunction::Count
        );
        assert_eq!(
            apply.grouping.aggregates[1],
            Aggregate {
                alias: "v".into(),
                function: AggregateFunction::CountDistinct(vec!["video_ID".into()])
            }
        );
        let total = Apply::parse("aggregate(x with max as m)").unwrap();
        assert!(total.filter.is_none() && total.grouping.keys.is_empty());
    }

    #[test]
    fn unsupported_or_broken_input_is_rejected() {
        for bad in [
            "",
            "filter(a eq 1)",
            "groupby(a)",
            "groupby((a),filter(a eq 1))",
            "groupby((a))/filter(a eq 1)",
            "groupby((a),aggregate(b with sum as s))",
            "groupby((a),aggregate(b as s))",
            "groupby((a),aggregate($count as a))",
            "groupby((a,a))",
            "groupby((a),aggregate($count as \"x))",
            "groupby((rollup($all,a)))",
            "compute(a add 1 as b)",
            "groupby((a)",
            "filter(a eq 'x)/groupby((a))",
        ] {
            assert!(Apply::parse(bad).is_err(), "{bad}");
        }
    }
}
