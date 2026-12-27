//! `$apply`: gruppierte Kennzahlen als eine Abfrage.
//!
//! Anders als bei `$filter` werden Pfade ueber to-one-Navigationen zu Joins. Ein Subselect je
//! Zeile waere bei grossen Zuordnungstabellen zu langsam.

use data_store::schema::{DataType, EntitySet, ForeignKeySide, ID_COLUMN, IS_ACTIVE_COLUMN};
use data_store::{param_to_json, SqlParam, StoreError};
use odata::apply::{AggregateFunction, Grouping};
use odata::query::ODataQuery;
use serde_json::{Map, Value};

use super::{conjuncts, explicitly_active, shadow_predicate, Translator, ROOT_ALIAS};
use super::{SIBLING_DRAFT_ADMIN, SIBLING_IS_ACTIVE};
use crate::ddl::quote;
use crate::sql::paging_clause;

/// Joins zu den Zielen der verwendeten Pfade, je Pfad einer.
#[derive(Debug)]
pub(super) struct PathJoins<'a> {
    /// Gezaehlt werden nur aktive Saetze: dann zaehlt auch vom Ziel der aktive.
    active_only: bool,
    joined: Vec<(Vec<String>, String, &'a EntitySet)>,
    sql: String,
}

/// Fertige Abfrage einschliesslich Sortierung und Seitenauswahl.
#[derive(Debug)]
pub struct AggregateSql {
    pub text: String,
    pub params: Vec<SqlParam>,
    /// Bedeutung der Ergebnisspalten, in ihrer Reihenfolge.
    pub columns: Vec<AggregateColumn>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AggregateColumn {
    /// Pfad im Ergebnis, `["tag", "name"]` wird zu `{"tag": {"name": ...}}`.
    pub path: Vec<String>,
    pub data_type: DataType,
}

impl AggregateSql {
    /// Eine Ergebniszeile als JSON-Objekt.
    pub fn row(&self, values: impl IntoIterator<Item = SqlParam>) -> Value {
        let mut row = Map::new();
        for (column, value) in self.columns.iter().zip(values) {
            let Some((name, parents)) = column.path.split_last() else {
                continue;
            };
            let mut target = &mut row;
            for parent in parents {
                target = target
                    .entry(parent.clone())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .expect("Pfade sind Objekte");
            }
            target.insert(name.clone(), param_to_json(&value, &column.data_type));
        }
        Value::Object(row)
    }
}

fn unsupported(what: impl std::fmt::Display) -> StoreError {
    StoreError::Unsupported(format!("$apply: {what}"))
}

impl<'a> Translator<'a> {
    /// Kennzahlen ueber die Saetze, die `filter` und `shadow_drafts` uebrig lassen. Aus `query`
    /// wirken nur Sortierung und Seitenauswahl.
    pub fn build_aggregate(
        mut self,
        grouping: &Grouping,
        query: &ODataQuery,
    ) -> Result<AggregateSql, StoreError> {
        let filters = std::mem::take(&mut self.filter);
        let active_only = self.set.draft_enabled && filters.iter().any(explicitly_active);
        self.path_joins = Some(PathJoins {
            active_only,
            joined: vec![],
            sql: String::new(),
        });

        let mut conditions = vec![];
        let mut any_joins = String::new();
        for conjunct in filters.iter().flat_map(conjuncts) {
            match self.join_any(conjunct)? {
                Some(join) => {
                    any_joins.push(' ');
                    any_joins.push_str(&join);
                }
                None => conditions.push(self.predicate(conjunct)?),
            }
        }
        if self.shadow_drafts && !active_only {
            conditions.push(shadow_predicate(
                self.dialect,
                &format!("{}.", quote(ROOT_ALIAS)),
            ));
        }

        let mut select = vec![];
        let mut columns = vec![];
        for key in &grouping.keys {
            select.push(self.field(key)?);
            columns.push(AggregateColumn {
                path: key.clone(),
                data_type: self.type_of(key)?,
            });
        }
        for aggregate in &grouping.aggregates {
            let (expression, data_type) = self.aggregate(&aggregate.function)?;
            select.push(expression);
            columns.push(AggregateColumn {
                path: vec![aggregate.alias.clone()],
                data_type,
            });
        }
        if select.is_empty() {
            return Err(unsupported("weder Gruppe noch Kennzahl"));
        }

        let mut text = format!(
            "SELECT {}",
            select
                .iter()
                .enumerate()
                .map(|(at, expression)| format!("{expression} AS {}", quote(&format!("c{at}"))))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let joins = self.path_joins.take().map(|j| j.sql).unwrap_or_default();
        // Werte sind gebunden, der Text enthaelt nur Bezeichner: nur wenn einer aus der Sicht mit
        // dem Zwilling stammt, lohnt deren Self-Join.
        let uses_sibling = [&text, &joins, &any_joins]
            .into_iter()
            .chain(&conditions)
            .any(|sql| {
                [
                    SIBLING_IS_ACTIVE,
                    SIBLING_DRAFT_ADMIN,
                    "HasActiveEntity",
                    "HasDraftEntity",
                ]
                .iter()
                .any(|column| sql.contains(&quote(column)))
            });
        let from = if uses_sibling {
            format!("({})", self.build_inner()?)
        } else {
            quote(&self.set.name)
        };
        text.push_str(&format!(
            " FROM {from} AS {}{joins}{any_joins}",
            quote(ROOT_ALIAS)
        ));
        if !conditions.is_empty() {
            text.push_str(&format!(" WHERE {}", conditions.join(" AND ")));
        }
        if !grouping.keys.is_empty() {
            let positions: Vec<_> = (1..=grouping.keys.len()).map(|n| n.to_string()).collect();
            text.push_str(&format!(" GROUP BY {}", positions.join(", ")));
        }
        text.push_str(&self.aggregate_order(grouping, &columns, query)?);
        text.push_str(&paging_clause(self.dialect, query));
        Ok(AggregateSql {
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            params: self.params,
            columns,
        })
    }

    /// Sortierung nach Ergebnisspalten. Die Gruppenfelder kommen immer dazu, damit Seiten bei
    /// gleichen Kennzahlen stabil bleiben.
    fn aggregate_order(
        &self,
        grouping: &Grouping,
        columns: &[AggregateColumn],
        query: &ODataQuery,
    ) -> Result<String, StoreError> {
        use odata::query::SortDirection;
        let mut order: Vec<(usize, SortDirection)> = vec![];
        for item in &query.orderby {
            let at = columns
                .iter()
                .position(|column| column.path.join("/") == item.property)
                .ok_or_else(|| {
                    unsupported(format!(
                        "$orderby {} ist weder Gruppenfeld noch Kennzahl",
                        item.property
                    ))
                })?;
            order.push((at, item.direction));
        }
        for at in 0..grouping.keys.len() {
            if !order.iter().any(|(used, _)| *used == at) {
                order.push((at, SortDirection::Asc));
            }
        }
        if order.is_empty() {
            return Ok(String::new());
        }
        let parts: Vec<_> = order
            .into_iter()
            .map(|(at, direction)| {
                format!(
                    "{} {}",
                    quote(&format!("c{at}")),
                    self.dialect.order_direction(direction)
                )
            })
            .collect();
        Ok(format!(" ORDER BY {}", parts.join(", ")))
    }

    fn aggregate(
        &mut self,
        function: &AggregateFunction,
    ) -> Result<(String, DataType), StoreError> {
        Ok(match function {
            AggregateFunction::Count => ("COUNT(*)".into(), DataType::Int64),
            AggregateFunction::CountDistinct(path) => (
                format!("COUNT(DISTINCT {})", self.field(path)?),
                DataType::Int64,
            ),
            AggregateFunction::Min(path) | AggregateFunction::Max(path) => {
                let data_type = self.type_of(path)?;
                // Dezimalzahlen liegen als Text im Store: '9' waere groesser als '10'.
                if !matches!(
                    data_type,
                    DataType::Int32
                        | DataType::Int64
                        | DataType::Date
                        | DataType::DateTimeOffset
                        | DataType::String { .. }
                ) {
                    return Err(unsupported(format!(
                        "min und max sind fuer den Typ von '{}' nicht moeglich",
                        path.join("/")
                    )));
                }
                let name = match function {
                    AggregateFunction::Min(_) => "MIN",
                    _ => "MAX",
                };
                (format!("{name}({})", self.field(path)?), data_type)
            }
        })
    }

    fn type_of(&self, path: &[String]) -> Result<DataType, StoreError> {
        let (name, parents) = path
            .split_last()
            .ok_or_else(|| unsupported("leerer Pfad"))?;
        let set = self.set_at(parents)?;
        if set.draft_enabled && super::is_computed_draft_flag(name) {
            return Ok(DataType::Bool);
        }
        set.get_column(name)
            .map(|column| column.data_type.clone())
            .map_err(|e| StoreError::Metadata(e.to_string()))
    }

    /// Feld am Ende eines Pfads ueber die Joins der Wurzelzeile.
    pub(super) fn joined_value(&mut self, path: &[String]) -> Result<String, StoreError> {
        let (name, parents) = path
            .split_last()
            .ok_or_else(|| unsupported("leerer Pfad"))?;
        let (alias, set) = self.join_path(parents)?;
        set.get_column(name)
            .map_err(|e| StoreError::Metadata(e.to_string()))?;
        Ok(format!("{}.{}", quote(&alias), quote(name)))
    }

    fn join_path(&mut self, path: &[String]) -> Result<(String, &'a EntitySet), StoreError> {
        let Some((nav, parents)) = path.split_last() else {
            return Ok((ROOT_ALIAS.to_string(), self.set));
        };
        let joins = self.path_joins.as_ref().expect("nur bei $apply");
        if let Some((_, alias, set)) = joins.joined.iter().find(|(known, ..)| known == path) {
            return Ok((alias.clone(), set));
        }
        let active_only = joins.active_only;
        let (parent, parent_set) = self.join_path(parents)?;
        let target = self.set_at(path)?;
        let assoc = parent_set
            .get_association(nav)
            .map_err(|e| StoreError::Metadata(e.to_string()))?;
        let ForeignKeySide::Here { column } = &assoc.foreign_key else {
            return Err(unsupported(format!(
                "Navigation {nav} ohne lokalen Fremdschluessel"
            )));
        };
        let alias = self.fresh_alias();
        let mut on = format!(
            "{}.{} = {}.{}",
            quote(&alias),
            quote(ID_COLUMN),
            quote(&parent),
            quote(column)
        );
        if target.draft_enabled && active_only {
            let active = format!("{}.{}", quote(&alias), quote(IS_ACTIVE_COLUMN));
            on.push_str(&format!(
                " AND {}",
                self.dialect.bool_predicate(&active, true)
            ));
        } else if target.draft_enabled {
            on.push_str(&self.draft_first(target, &alias));
        }
        let joins = self.path_joins.as_mut().expect("nur bei $apply");
        joins.sql.push_str(&format!(
            " LEFT JOIN {} AS {} ON {on}",
            quote(&target.name),
            quote(&alias)
        ));
        joins.joined.push((path.to_vec(), alias.clone(), target));
        Ok((alias, target))
    }
}
