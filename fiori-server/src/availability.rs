//! Bedingung, unter der eine Aktion angeboten wird (`available_if` in `ddic.json`).
//!
//! Die Oberflaeche blendet den Button danach aus oder sperrt ihn. Die Schnittstelle bleibt
//! aufrufbar, deshalb prueft [`ensure_available`] dieselbe Bedingung vor dem Skript.

use serde_json::Value;
use spec::{EntitySpec, data_dictionary::DataDictionary};

use crate::extension::ActionError;

/// Die Eigenschaft der gebundenen Instanz hat einen der Werte. Unterstuetzt werden
/// Boolean- und String-Werte und `null`.
#[derive(Clone, Debug, PartialEq)]
pub struct Availability {
    pub property: String,
    pub any_of: Vec<Value>,
}

impl Availability {
    /// Bedingung der Aktion `action`, falls sie eine hat.
    pub(crate) fn of(
        ddic: &DataDictionary,
        entity: &EntitySpec,
        action: &spec::EntityAction,
    ) -> anyhow::Result<Option<Self>> {
        let Some(condition) = &action.available_if else {
            return Ok(None);
        };
        let resolved = ddic
            .resolve_action_condition(entity, condition)
            .map_err(|e| anyhow::anyhow!("{}.{}: {e}", entity.name(), action.name))?;
        Ok(Some(Self {
            property: resolved.column,
            any_of: resolved
                .values
                .into_iter()
                .map(|(value, _)| value)
                .collect(),
        }))
    }

    /// CSDL-Ausdruck "verfuegbar"; `prefix` steht vor dem Pfad (z. B. `in/`).
    pub(crate) fn available_xml(&self, prefix: &str) -> String {
        self.expression("Eq", "Or", prefix)
    }

    /// CSDL-Ausdruck "nicht verfuegbar" fuer `UI.Hidden`.
    pub(crate) fn hidden_xml(&self) -> String {
        self.expression("Ne", "And", "")
    }

    /// `Or` und `And` haben in CSDL genau zwei Operanden, mehr Werte werden geschachtelt.
    fn expression(&self, compare: &str, join: &str, prefix: &str) -> String {
        self.any_of
            .iter()
            .map(|value| {
                format!(
                    "<{compare}><Path>{prefix}{}</Path>{}</{compare}>",
                    self.property,
                    literal(value)
                )
            })
            .reduce(|left, right| format!("<{join}>{left}{right}</{join}>"))
            .unwrap_or_default()
    }
}

fn literal(value: &Value) -> String {
    match value {
        Value::Bool(flag) => format!("<Bool>{flag}</Bool>"),
        Value::String(text) => format!("<String>{}</String>", quick_xml::escape::escape(text)),
        _ => "<Null/>".into(),
    }
}

/// Lehnt eine Skript-Aktion ab, deren Bedingung der Datensatz nicht erfuellt.
pub(crate) fn ensure_available(
    ddic: &DataDictionary,
    entity: &EntitySpec,
    action: &str,
    record: &Value,
) -> Result<(), ActionError> {
    let Some(action) = entity.actions().iter().find(|a| a.name == action) else {
        return Ok(());
    };
    let Some(condition) = &action.available_if else {
        return Ok(());
    };
    let condition = ddic
        .resolve_action_condition(entity, condition)
        .map_err(ActionError::Failed)?;
    let actual = &record[&condition.column];
    if condition.values.iter().any(|(value, _)| value == actual) {
        return Ok(());
    }
    let labels: Vec<&str> = condition.values.iter().map(|(_, l)| l.as_str()).collect();
    let allowed = match labels.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} oder {last}", rest.join(", ")),
        _ => labels.concat(),
    };
    Err(ActionError::Failed(format!(
        "'{}' geht nur, wenn {} {allowed} ist",
        action.label, condition.label
    )))
}
