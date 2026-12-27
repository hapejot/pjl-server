//! `$apply` auf Entity Sets: gruppierte Kennzahlen, siehe [`odata::apply`].

use std::collections::{BTreeSet, HashMap};

use data_store::StoreError;
use odata::apply::Apply;
use odata::path::PathSegment;
use odata::query::{Expr, ODataQuery};
use serde_json::json;
use spec::{EntitySpec, FieldSpec, data_dictionary::DataDictionary};

use super::{GetResult, ODataError, entity_spec_for_segment};
use crate::AppState;

pub(super) async fn resolve(
    state: &AppState,
    params: &HashMap<String, String>,
    query: ODataQuery,
    segments: &[PathSegment],
    raw: &str,
) -> Result<GetResult, ODataError> {
    let [segment] = segments else {
        return Err(ODataError::bad_request(
            "$apply is only supported on entity sets",
        ));
    };
    if !segment.keys.is_empty() {
        return Err(ODataError::bad_request(
            "$apply is only supported on entity sets",
        ));
    }
    for option in ["$filter", "$search", "$select", "$expand", "$count"] {
        if params.contains_key(option) {
            return Err(ODataError::bad_request(format!(
                "{option} cannot be combined with $apply"
            )));
        }
    }
    let apply = Apply::parse(raw)
        .map_err(|e| ODataError::bad_request(format!("Invalid $apply '{raw}': {e}")))?;
    let spec = entity_spec_for_segment(state, segment)?;
    let set = spec.setname();
    ensure_unfiltered(state, &spec, &apply)?;

    let query = ODataQuery {
        filter: apply.filter,
        orderby: query.orderby,
        top: query.top,
        skip: query.skip,
        ..Default::default()
    };
    let rows = state
        .store
        .aggregate(&set, &query, &apply.grouping)
        .await
        .map_err(|e| match e {
            // Unbekannte Felder und nicht unterstuetzte Ausdruecke stammen aus der Anfrage.
            StoreError::Unsupported(message) | StoreError::Metadata(message) => {
                ODataError::bad_request(message)
            }
            other => ODataError::from_store(other),
        })?;
    let columns: Vec<String> = apply
        .grouping
        .keys
        .iter()
        .map(|key| nested(key))
        .chain(apply.grouping.aggregates.iter().map(|a| a.alias.clone()))
        .collect();
    Ok(GetResult::Json(json!({
        "@odata.context": format!("/Service/$metadata#{set}({})", columns.join(",")),
        "value": rows,
    })))
}

/// `["tag", "name"]` als `tag(name)`.
fn nested(path: &[String]) -> String {
    match path {
        [name] => name.clone(),
        [name, rest @ ..] => format!("{name}({})", nested(rest)),
        [] => String::new(),
    }
}

/// Kennzahlen duerfen keine Saetze zaehlen, die ein Lese-Hook ausblendet oder aendert. Fuer das
/// Set selbst laeuft `before_read` wie beim Lesen einer Liste; fuer Ziele von Pfaden laeuft kein
/// Hook, deshalb sind sie mit Lese-Hooks nicht erlaubt.
fn ensure_unfiltered(state: &AppState, spec: &EntitySpec, apply: &Apply) -> Result<(), ODataError> {
    let ddic = state.ddic();
    let mut reached = BTreeSet::new();
    if let Some(filter) = &apply.filter {
        expression_sets(&ddic, spec, filter, None, &mut reached);
    }
    let fields = apply.grouping.aggregates.iter();
    for path in apply
        .grouping
        .keys
        .iter()
        .map(Vec::as_slice)
        .chain(fields.filter_map(|a| a.function.path()))
    {
        path_sets(&ddic, spec, path, &mut reached);
    }
    let own = spec.setname();
    let blocked = if state.store.read_hooks(&own).after {
        Some(own)
    } else {
        reached.into_iter().filter(|set| *set != own).find(|set| {
            let hooks = state.store.read_hooks(set);
            hooks.before || hooks.after
        })
    };
    match blocked {
        Some(set) => Err(ODataError::bad_request(format!(
            "$apply: '{set}' wird beim Lesen durch ein Skript veraendert, Kennzahlen sind deshalb nicht moeglich"
        ))),
        None => Ok(()),
    }
}

/// Folgt den Navigationen am Anfang des Pfads und liefert die letzte erreichte Entitaet.
fn path_sets<'a>(
    ddic: &'a DataDictionary,
    spec: &'a EntitySpec,
    path: &[String],
    reached: &mut BTreeSet<String>,
) -> &'a EntitySpec {
    let mut current = spec;
    for name in path {
        let Some(FieldSpec::Lookup { entity, .. }) = current.field_by_name(name) else {
            break;
        };
        let Some(target) = ddic.active_entity(entity) else {
            break;
        };
        reached.insert(target.setname());
        current = target;
    }
    current
}

fn expression_sets(
    ddic: &DataDictionary,
    spec: &EntitySpec,
    expr: &Expr,
    variable: Option<(&str, &EntitySpec)>,
    reached: &mut BTreeSet<String>,
) {
    match expr {
        Expr::Path(path) => match (path.split_first(), variable) {
            (Some((head, rest)), Some((name, element))) if head == name => {
                path_sets(ddic, element, rest, reached);
            }
            _ => {
                path_sets(ddic, spec, path, reached);
            }
        },
        Expr::FunctionCall { args, .. } => {
            for arg in args {
                expression_sets(ddic, spec, arg, variable, reached);
            }
        }
        Expr::UnaryNot(inner) => expression_sets(ddic, spec, inner, variable, reached),
        Expr::BinaryOp { left, right, .. } => {
            expression_sets(ddic, spec, left, variable, reached);
            expression_sets(ddic, spec, right, variable, reached);
        }
        Expr::Lambda {
            collection,
            var,
            predicate,
            ..
        } => {
            let element = path_sets(ddic, spec, collection, reached);
            expression_sets(ddic, spec, predicate, Some((var, element)), reached);
        }
        Expr::Identifier(_)
        | Expr::String(_)
        | Expr::Number(_)
        | Expr::DateTime(_)
        | Expr::Bool(_)
        | Expr::Guid(_)
        | Expr::Null => {}
    }
}
