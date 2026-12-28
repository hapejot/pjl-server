//! Erweiterungspunkte des Fiori-Servers.
//!
//! Der Server kennt keine konkreten Fachmodelle. Ein Binary, das ihn benutzt,
//! reicht Erweiterungen ein, die ihn um Routen und UI-Beitraege ergaenzen:
//!
//! * zusaetzliche HTTP-Routen (z. B. Proxy, Fragmente),
//! * UI5-Modulpfade fuer eigene Fragmente/Controller,
//! * Beitraege zu `content` der Object Page einer Hauptentitaet
//!   (Custom Sections, ausgeblendete Standard-Facets).
//!
//! Abhaengigkeit nur in eine Richtung: Erweiterungen kennen den Server,
//! der Server kennt keine Erweiterung.

use std::sync::Arc;

use axum::Router;
use data_store::EntityKey;
use serde_json::{Value, json};

use crate::AppState;
pub use crate::access::routes::RouteAccess;

/// Angabe an einem Button aus [`Extension::list_actions`] oder
/// [`Extension::object_page_content`]: Aktion der Entitaet, deren Recht er braucht. Ohne das
/// Recht fehlt der Button. Ins Manifest gelangt die Angabe nicht.
pub const REQUIRED_ACTION: &str = "requiredAction";

pub trait Extension: Send + Sync {
    /// Zusaetzliche Routen. Bekommt den Server-Zustand (Store, Konfiguration),
    /// liefert einen fertigen Router ohne offenen State.
    fn routes(&self, _state: AppState) -> Router {
        Router::new()
    }

    /// Zugang zu den Routen aus [`Self::routes`], wenn Rollen eingeschaltet sind: Pfad wie bei
    /// `Router::route` und wer ihn erreicht. Routen ohne Eintrag erreicht nur der Administrator.
    fn route_access(&self) -> Vec<(&'static str, RouteAccess)> {
        Vec::new()
    }

    /// UI5-Modulpfade als `(Namespace, URL)`, z. B. `("video.ext", "/ext/video")`.
    /// Werden im generierten `Component.js` registriert.
    fn ui5_paths(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Beitrag zu `content` der Object Page der Hauptentitaet `entity`.
    /// Erwartet das Format `{"body": {"sections": {...}}, "header": {"actions": {...}}}`,
    /// beide Teile sind optional.
    fn object_page_content(&self, _entity: &str) -> Option<Value> {
        None
    }

    /// Zusaetzliche Ansichten der ListReport-Seite (View-Leiste) der Hauptentitaet
    /// `entity`, z. B. eine Custom-View mit eigenem Fragment:
    /// `{"key": "...", "label": "...", "template": "ns.fragment.Name"}`.
    fn list_views(&self, _entity: &str) -> Vec<Value> {
        Vec::new()
    }

    /// Zusaetzliche Spalten der Listen-Tabelle der Hauptentitaet `entity`.
    /// Liefert `{ "<Schluessel>": { "template": "...", "header": "...", "position": {...} } }`.
    fn list_columns(&self, _entity: &str) -> Option<Value> {
        None
    }

    /// Zusaetzliche Buttons der Listen-Tabelle der Hauptentitaet `entity`, die ein eigenes
    /// UI5-Modul aufrufen: `{ "<Schluessel>": { "press": "ns.Modul.funktion", "text": "..." } }`.
    fn list_actions(&self, _entity: &str) -> Option<Value> {
        None
    }

    /// Gebundene Aktionen auf Entity Sets (siehe [`BoundAction`]).
    fn actions(&self) -> Vec<BoundAction> {
        Vec::new()
    }

    /// Felder der Hauptentitaet `entity`, die aus dem Formular der Standard-Object-Page
    /// entfallen (z. B. weil eine Erweiterung sie in einem eigenen Abschnitt zeigt).
    fn hidden_fields(&self, _entity: &str) -> Vec<String> {
        Vec::new()
    }

    /// UI5-Module, die mit der Komponente geladen werden, z. B. `video/ext/Format`
    /// (Pfad ueber `ui5_paths` aufgeloest). Globale Formatter brauchen das.
    fn ui5_modules(&self) -> Vec<String> {
        Vec::new()
    }

    /// Statusabschnitt fuer `/status`: `(Abschnittsname, JSON)`. Nur Lesewerte,
    /// keine Geheimnisse. `None` = kein Beitrag.
    fn status(&self) -> Option<(String, Value)> {
        None
    }

    /// Eigene 3270-Ansichten: `(Befehlsname, Fabrik)`. Der Name wird in der
    /// Befehlszeile der Startseite eingegeben, z. B. `cache`.
    fn status_views(&self) -> Vec<(&'static str, crate::term3270::ViewFactory)> {
        Vec::new()
    }

    /// Store-Hooks (Lesen, Schreiben, Filter). Werden in Registrierungsreihenfolge
    /// um den Store gelegt, in allen Modi.
    fn hooks(&self) -> Vec<Arc<dyn crate::hook::Hook>> {
        Vec::new()
    }

    /// Controller-Erweiterungen als `(Ziel-Controller, Controller-Name)`, z. B.
    /// `("sap.fe.templates.ObjectPage.ObjectPageController", "video.ext.ObjectPageController")`.
    /// Gehen ins Manifest unter `sap.ui5/extends/extensions/sap.ui.controllerExtensions`.
    fn controller_extensions(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

pub type Extensions = Vec<Arc<dyn Extension>>;

/// Fehler einer Erweiterungs-Aktion. Wird in `srv` auf einen OData-Fehler abgebildet.
/// Prueft den Patch einer Skript-Aktion und bildet ihn auf Store-Spalten ab.
///
/// Erlaubt sind Atome (auch `computed`/`immutable`, die nur fuer Eingaben von aussen
/// gesperrt sind), Measures und Felder mit Festwertliste. Letztere sind im aktiven Modell Lookups mit Spalte `{feld}_ID`;
/// das Skript setzt den Code (`status = "done"`), gespeichert wird die ID des Eintrags.
pub fn resolve_action_patch(
    ddic: &spec::data_dictionary::DataDictionary,
    entity: &spec::EntitySpec,
    patch: Value,
) -> Result<Value, ActionError> {
    let Value::Object(fields) = patch else {
        return Err(ActionError::Failed("Patch muss ein Objekt sein".into()));
    };
    let mut resolved = serde_json::Map::new();
    for (field, value) in fields {
        let rejected = || {
            ActionError::Failed(format!(
                "Feld '{field}' kann durch eine Aktion nicht geaendert werden"
            ))
        };
        if entity.primary_key_name() == field {
            return Err(rejected());
        }
        match entity.field_by_name(&field) {
            Some(spec::FieldSpec::Atom { .. } | spec::FieldSpec::Measure { .. }) => {
                resolved.insert(field, value);
            }
            Some(spec::FieldSpec::Lookup { .. }) => {
                let list = ddic
                    .converted_value_fields()
                    .iter()
                    .find(|c| c.entity() == entity.name() && c.field() == field)
                    .and_then(|c| {
                        ddic.value_lists()
                            .iter()
                            .find(|l| l.id().eq_ignore_ascii_case(c.list_id()))
                    })
                    .ok_or_else(rejected)?;
                let id = match &value {
                    Value::Null => Value::Null,
                    Value::String(code) if list.values().iter().any(|v| v.code() == code) => {
                        Value::String(crate::server::value_entry_key(list, code).to_string())
                    }
                    _ => {
                        let allowed: Vec<&str> = list.values().iter().map(|v| v.code()).collect();
                        return Err(ActionError::Failed(format!(
                            "Feld '{field}': unbekannter Wert {value} (erlaubt: {})",
                            allowed.join(", ")
                        )));
                    }
                };
                resolved.insert(format!("{field}_ID"), id);
            }
            _ => return Err(rejected()),
        }
    }
    Ok(Value::Object(resolved))
}

#[derive(Debug, thiserror::Error)]
pub enum ActionError {
    /// Fachlicher Fehler, z. B. "Video hat keinen Agenten".
    #[error("{0}")]
    Failed(String),
    /// Fehler aus dem Store.
    #[error(transparent)]
    Store(#[from] data_store::StoreError),
}

/// Implementierung einer Aktion. `key` ist der Schluessel der gebundenen Instanz.
/// `Value::Null` als Ergebnis wird als `204 No Content` beantwortet.
#[async_trait::async_trait]
pub trait ActionHandler: Send + Sync {
    async fn invoke(&self, state: &AppState, key: &EntityKey) -> Result<Value, ActionError>;
}

/// Gebundene Aktion (`IsBound="true"`) auf dem Entity Set `set`, z. B. `VideoSet`.
/// Aufruf per `POST /Service/<set>(<key>)/Service.<name>`.
#[derive(Clone)]
pub struct BoundAction {
    /// Entity Set, auf dem die Aktion liegt (z. B. `VideoSet`).
    pub set: String,
    /// Name der Aktion ohne Namespace (z. B. `convert`).
    pub name: String,
    /// Entitaetstyp des Rueckgabewerts (z. B. `VideoJob`), `None` ohne Rueckgabe.
    pub returns: Option<String>,
    pub handler: Arc<dyn ActionHandler>,
    /// Button im Header der Object Page; `None` = nur per API aufrufbar.
    pub header: Option<HeaderButton>,
    /// Verfuegbarkeit: die Aktion ist nur verfuegbar, wenn die Eigenschaft den Wert hat.
    /// Wird als `Core.OperationAvailable` am Action-Element deklariert.
    pub available_if: Option<Availability>,
}

/// `<property> == <equals>` an der gebundenen Instanz (`in/<property>` in CSDL).
/// Unterstuetzt werden Boolean- und String-Werte.
#[derive(Clone)]
pub struct Availability {
    pub property: String,
    pub equals: Value,
}

impl From<&spec::ActionCondition> for Availability {
    fn from(condition: &spec::ActionCondition) -> Self {
        Self {
            property: condition.field.clone(),
            equals: condition.equals.clone(),
        }
    }
}

/// Lehnt eine Skript-Aktion ab, deren Bedingung der Datensatz nicht erfuellt. Die
/// Oberflaeche blendet nur den Button aus, die Schnittstelle bleibt aufrufbar.
pub(crate) fn ensure_available(
    entity: &spec::EntitySpec,
    action: &str,
    record: &Value,
) -> Result<(), ActionError> {
    let Some(action) = entity.actions().iter().find(|a| a.name == action) else {
        return Ok(());
    };
    match &action.available_if {
        Some(condition) if record[&condition.field] != condition.equals => {
            Err(ActionError::Failed(format!(
                "'{}' ist nur moeglich, wenn {} = {} ist",
                action.label, condition.field, condition.equals
            )))
        }
        _ => Ok(()),
    }
}

/// Aktion als Button im Object-Page-Header (`UI.Identification`, `DataFieldForAction`).
#[derive(Clone)]
pub struct HeaderButton {
    /// Beschriftung des Buttons.
    pub text: String,
}

/// Alle gebundenen Aktionen aller Erweiterungen.
pub fn bound_actions(extensions: &[Arc<dyn Extension>]) -> Vec<BoundAction> {
    extensions.iter().flat_map(|ext| ext.actions()).collect()
}

/// Gebundene Aktion `name` auf dem Entity Set `set`.
pub fn find_action(
    extensions: &[Arc<dyn Extension>],
    set: &str,
    name: &str,
) -> Option<BoundAction> {
    bound_actions(extensions)
        .into_iter()
        .find(|a| a.set == set && a.name == name)
}

/// Name der Entitaet zu einem Entity Set. Skripte kennen nur Entitaeten; der Zusatz `Set`
/// gehoert zu OData und zu den Tabellen.
pub(crate) fn script_entity(set_name: &str) -> &str {
    set_name.strip_suffix("Set").unwrap_or(set_name)
}

/// Prueft, dass jede im DDIC deklarierte Aktion von einer Erweiterung bedient wird.
pub fn ensure_actions_bound(
    ddic: &spec::data_dictionary::DataDictionary,
    extensions: &[Arc<dyn Extension>],
) -> anyhow::Result<()> {
    let bound = bound_actions(extensions);
    for entity in ddic.entities() {
        let (name, set) = (entity.name(), entity.setname());
        for action in entity.actions() {
            anyhow::ensure!(
                bound.iter().any(|a| a.set == set && a.name == action.name),
                "{name}: Aktion '{}' ohne Implementierung (action_{} in {name}.st oder {name}.rhai)",
                action.name,
                action.name
            );
        }
    }
    Ok(())
}

/// Zusammengefuehrtes `content` der Object Page fuer `entity`, `None` ohne Beitraege.
pub fn object_page_content(extensions: &[Arc<dyn Extension>], entity: &str) -> Option<Value> {
    let contents: Vec<Value> = extensions
        .iter()
        .filter_map(|ext| ext.object_page_content(entity))
        .collect();
    let mut merged = serde_json::Map::new();
    for (area, part) in [("body", "sections"), ("header", "actions")] {
        let entries = merge(contents.iter().map(|content| content[area][part].clone()));
        if let Some(entries) = entries {
            merged.insert(area.into(), json!({ part: entries }));
        }
    }
    (!merged.is_empty()).then_some(Value::Object(merged))
}

/// Vereinigt Objekte, spaetere Eintraege gewinnen. `None`, wenn nichts zusammenkommt.
fn merge(values: impl Iterator<Item = Value>) -> Option<Value> {
    let mut merged = serde_json::Map::new();
    for value in values {
        if let Value::Object(entries) = value {
            merged.extend(entries);
        }
    }
    (!merged.is_empty()).then_some(Value::Object(merged))
}

/// Zusaetzliche View-Eintraege aller Erweiterungen fuer die ListReport von `entity`.
pub fn list_views(extensions: &[Arc<dyn Extension>], entity: &str) -> Vec<Value> {
    extensions
        .iter()
        .flat_map(|ext| ext.list_views(entity))
        .collect()
}

/// Ausgeblendete Formularfelder der Hauptentitaet `entity` (alle Erweiterungen).
pub fn hidden_fields(extensions: &[Arc<dyn Extension>], entity: &str) -> Vec<String> {
    extensions
        .iter()
        .flat_map(|ext| ext.hidden_fields(entity))
        .collect()
}

/// `sap.ui5/extends`-Block des Manifests fuer die Controller-Erweiterungen aller Erweiterungen.
pub fn controller_extensions_manifest(extensions: &[Arc<dyn Extension>]) -> Value {
    let mut controllers = std::collections::BTreeMap::<String, Vec<String>>::new();
    for ext in extensions {
        for (target, controller) in ext.controller_extensions() {
            controllers.entry(target).or_default().push(controller);
        }
    }
    if controllers.is_empty() {
        json!({})
    } else {
        let map: serde_json::Map<_, _> = controllers
            .into_iter()
            .map(|(target, names)| {
                let value = match names.as_slice() {
                    [name] => json!({ "controllerName": name }),
                    _ => json!({ "controllerNames": names }),
                };
                (target, value)
            })
            .collect();
        json!({ "extensions": { "sap.ui.controllerExtensions": map } })
    }
}

/// UI5-Module aller Erweiterungen, in Registrierungsreihenfolge.
pub fn ui5_modules(extensions: &[Arc<dyn Extension>]) -> Vec<String> {
    extensions
        .iter()
        .flat_map(|ext| ext.ui5_modules())
        .collect()
}

/// Zusaetzliche Listenspalten aller Erweiterungen, als `columns`-Objekt der
/// `@com.sap.vocabularies.UI.v1.LineItem`-Konfiguration.
pub fn list_columns(extensions: &[Arc<dyn Extension>], entity: &str) -> Option<Value> {
    merge(extensions.iter().filter_map(|ext| ext.list_columns(entity)))
}

/// Zusaetzliche Buttons aller Erweiterungen, als `actions`-Objekt derselben Konfiguration.
pub fn list_actions(extensions: &[Arc<dyn Extension>], entity: &str) -> Option<Value> {
    merge(extensions.iter().filter_map(|ext| ext.list_actions(entity)))
}
