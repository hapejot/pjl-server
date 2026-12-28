//! JSON-Import: Ein JQ-Skript formt eine Datei in Saetze einer Entitaet um, der Server
//! gleicht sie mit dem Bestand ab und legt sie an oder aendert sie.
//!
//! Zuerst wird der ganze Import geplant, dann geschrieben. Der Probelauf
//! ([`Mode::Check`]) endet nach der Planung und prueft deshalb dasselbe, nur ohne die
//! Hooks der Zielentitaet. Fehler betreffen nur ihren Satz, ein gemeinsames
//! Zuruecknehmen gibt es nicht. Konzept: `docs/konzept-json-import-de.md`.

pub mod match_fields;
mod references;
pub mod service;
mod values;

use std::collections::{BTreeMap, HashMap, HashSet};

use data_store::schema::{Column, ColumnRole, DataType, EntitySet, Schema, WritePolicy};
use data_store::{DataRecord, DraftDataStore, EntityKey, StoreError};
use jq_sandbox::{JqError, Sandbox};
use odata::query::{BinOp, Expr, ODataQuery};
use serde::Serialize;
use serde_json::{Map, Value, json};
use spec::data_dictionary::DataDictionary;
use spec::json_import::JSON_IMPORT;
use spec::organization::{ORG_UNIT, USER_ROLE};
use spec::system_user::{SYSTEM_USER, fk_column, is_read_only_audit_field};
use spec::{EntitySpec, system_user};

use crate::srv::rights::Rights;
use match_fields::{MatchField, Transform};
use references::References;

/// So viele Fehler nennt der Bericht einzeln, gezaehlt werden alle.
const MAX_ERRORS: usize = 100;

/// Eine Zeile aus `JsonImport`.
#[derive(Debug, Clone)]
pub struct Definition {
    pub target_entity: String,
    pub script: String,
    pub match_fields: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Probelauf, schreibt nichts.
    Check,
    Run,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{0}")]
    Definition(String),
    #[error("{0}")]
    Forbidden(String),
    #[error(transparent)]
    Script(#[from] JqError),
    #[error("Das Skript muss genau eine Liste von Saetzen liefern: {0}")]
    Result(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub mode: Mode,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    /// Saetze, die in der Datei mehrfach vorkommen (ohne den ersten).
    pub duplicates: usize,
    pub failed: usize,
    /// Die ersten Fehler, siehe `failed` fuer die Anzahl.
    pub errors: Vec<RowError>,
}

#[derive(Debug, Serialize)]
pub struct RowError {
    /// Position in der Liste des Skripts, ab 1.
    pub row: usize,
    pub message: String,
}

impl Report {
    fn new(mode: Mode) -> Self {
        Self {
            mode,
            created: 0,
            updated: 0,
            unchanged: 0,
            duplicates: 0,
            failed: 0,
            errors: Vec::new(),
        }
    }

    fn fail(&mut self, row: usize, message: String) {
        self.failed += 1;
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(RowError { row, message });
        }
    }
}

/// Vergleichstexte der Abgleichfelder.
type MatchKey = Vec<Option<String>>;
/// Vergleichstexte aller Felder eines Satzes.
type Content = BTreeMap<String, Option<String>>;

/// Geprueftes Ziel einer Definition.
struct Target {
    schema: Schema,
    set: String,
    /// Eigenes Schluesselfeld statt `ID`.
    primary_key: Option<String>,
    match_fields: Vec<MatchField>,
}

impl Target {
    fn new(ddic: &DataDictionary, definition: &Definition) -> Result<Self, String> {
        let name = definition.target_entity.trim();
        let entity = ddic
            .active_entity(name)
            .ok_or_else(|| format!("Unbekannte Zielentitaet '{name}'"))?;
        // Rollen und Organisation bestimmen die Rechte, die pflegt nur der Administrator.
        let system = [SYSTEM_USER, JSON_IMPORT, ORG_UNIT, USER_ROLE];
        if system.contains(&name) || is_value_list(ddic, entity) {
            return Err(format!("'{name}' ist als Zielentitaet nicht erlaubt"));
        }
        let schema = spec_schema::schema_from_ddic(ddic).map_err(|error| error.to_string())?;
        let target = Self {
            set: entity.setname(),
            primary_key: entity.primary_key().map(str::to_string),
            match_fields: match_fields::parse(&definition.match_fields)?,
            schema,
        };
        for MatchField { field, transform } in &target.match_fields {
            let column = target.column(field)?;
            // Bei Verweisen steht in der Datei der Name des Zielsatzes, also auch ein Text.
            let is_text = matches!(column.data_type, DataType::String { .. })
                || matches!(column.role, ColumnRole::ForeignKey { .. });
            if *transform != Transform::Exact && !is_text {
                return Err(format!(
                    "Abgleichfelder: lower und upper gibt es nur fuer Textfelder und Verweise, nicht fuer '{field}'"
                ));
            }
        }
        Ok(target)
    }

    fn entity_set(&self) -> &EntitySet {
        self.schema.set(&self.set).expect("Zielset im Schema")
    }

    /// Spalte, die ein Import setzen darf.
    fn column(&self, field: &str) -> Result<&Column, String> {
        let column = self
            .entity_set()
            .get_column(field)
            .ok()
            .filter(|column| !column.is_key())
            .ok_or_else(|| format!("Unbekanntes Feld '{field}'"))?;
        let audit = [system_user::CREATED_BY, system_user::CHANGED_BY]
            .iter()
            .any(|name| fk_column(name) == field)
            || is_read_only_audit_field(field);
        let computed = matches!(
            column.write_policy,
            WritePolicy::Computed | WritePolicy::ComputedOnCreate
        );
        if audit || computed {
            return Err(format!("Feld '{field}' ist schreibgeschuetzt"));
        }
        Ok(column)
    }

    /// Funktion, mit der `field` verglichen wird.
    fn transform(&self, field: &str) -> Transform {
        self.match_fields
            .iter()
            .find(|m| m.field == field)
            .map_or(Transform::Exact, |m| m.transform)
    }

    /// Vergleichstext eines Abgleichfelds. Leerraum an den Enden zaehlt nicht. Verweise sind
    /// hier schon aufgeloest, ihre Schluessel werden genau verglichen.
    fn match_text(&self, field: &MatchField, value: &Value) -> Option<String> {
        let column = self.entity_set().get_column(&field.field).ok()?;
        let transform = match column.role {
            ColumnRole::ForeignKey { .. } => Transform::Exact,
            _ => field.transform,
        };
        values::comparable(column, value)
            .map(|text| transform.apply(text.trim()))
            .filter(|text| !text.is_empty())
    }

    fn match_key(&self, value: impl Fn(&str) -> Value) -> MatchKey {
        self.match_fields
            .iter()
            .map(|field| self.match_text(field, &value(&field.field)))
            .collect()
    }
}

/// Festwertlisten gehoeren zum Modell und werden beim Start aus ihm befuellt.
fn is_value_list(ddic: &DataDictionary, entity: &EntitySpec) -> bool {
    ddic.value_lists()
        .iter()
        .any(|list| list.name() == entity.name())
}

async fn active_records(
    store: &dyn DraftDataStore,
    schema: &Schema,
    set: &str,
) -> Result<Vec<DataRecord>, StoreError> {
    let drafts = schema.set(set).is_ok_and(|set| set.draft_enabled);
    let query = if drafts {
        active_only()
    } else {
        ODataQuery::new()
    };
    store.get_collection(set, &query).await
}

/// Ohne diesen Filter verdeckt ein offener Entwurf den aktiven Satz.
pub(crate) fn active_only() -> ODataQuery {
    ODataQuery::new().filter(Expr::BinaryOp {
        op: BinOp::Eq,
        left: Box::new(Expr::Identifier("IsActiveEntity".into())),
        right: Box::new(Expr::Bool(true)),
    })
}

/// Prueft eine Definition vor dem Sichern: Ziel, Abgleichfelder und Skript.
pub async fn validate(
    ddic: &DataDictionary,
    sandbox: &Sandbox,
    definition: &Definition,
) -> Result<(), ImportError> {
    Target::new(ddic, definition).map_err(ImportError::Definition)?;
    if definition.script.trim().is_empty() {
        return Err(ImportError::Definition("JQ-Skript fehlt".into()));
    }
    Ok(sandbox.check(&definition.script).await?)
}

/// Fuehrt den Import ohne Rechtepruefung aus. `ddic` muss aktiviert sein, `store` der aeusserste
/// Store, damit die Hooks der Zielentitaet laufen.
pub async fn import(
    store: &dyn DraftDataStore,
    ddic: &DataDictionary,
    sandbox: &Sandbox,
    definition: &Definition,
    input: &[u8],
    mode: Mode,
) -> Result<Report, ImportError> {
    import_as(None, store, ddic, sandbox, definition, input, mode).await
}

/// Wie [`import`] mit den Rechten des Benutzers. Er muss alle Saetze der Zielentitaet lesen
/// duerfen, sonst wuerde der Abgleich vorhandene uebersehen und doppelt anlegen.
pub(crate) async fn import_as(
    rights: Option<&Rights>,
    store: &dyn DraftDataStore,
    ddic: &DataDictionary,
    sandbox: &Sandbox,
    definition: &Definition,
    input: &[u8],
    mode: Mode,
) -> Result<Report, ImportError> {
    let target = Target::new(ddic, definition).map_err(ImportError::Definition)?;
    if let Some(message) = unreadable(rights, ddic, &target.set) {
        return Err(ImportError::Forbidden(message));
    }
    let mut output = sandbox.run(&definition.script, input).await?;
    let rows = match (output.pop(), output.len()) {
        (Some(Value::Array(rows)), 0) => rows,
        (None, _) => return Err(ImportError::Result("keine Ausgabe".into())),
        (Some(_), 0) => return Err(ImportError::Result("die Ausgabe ist keine Liste".into())),
        (_, more) => {
            return Err(ImportError::Result(format!(
                "{} Ausgaben, fehlen die eckigen Klammern um das Skript?",
                more + 1
            )));
        }
    };

    let mut report = Report::new(mode);
    let writes = plan(rights, store, ddic, &target, &rows, &mut report).await?;
    for (row, write) in writes {
        let result = match (&write, mode) {
            (_, Mode::Check) => Ok(()),
            (Write::Create(body), Mode::Run) => {
                store.create_entity(&target.set, body).await.map(|_| ())
            }
            (Write::Patch(key, patch), Mode::Run) => store
                .patch_entity(&target.set, key, patch)
                .await
                .map(|_| ()),
        };
        match (result, write) {
            (Ok(()), Write::Create(_)) => report.created += 1,
            (Ok(()), Write::Patch(..)) => report.updated += 1,
            // Meldungen aus Skripten und Pruefungen ohne den technischen Zusatz.
            (Err(StoreError::Conflict(message) | StoreError::Forbidden(message)), _) => {
                report.fail(row, message)
            }
            (Err(error), _) => report.fail(row, error.to_string()),
        }
    }
    report.errors.sort_by_key(|error| error.row);
    Ok(report)
}

enum Write {
    Create(Value),
    Patch(EntityKey, Value),
}

/// Prueft alle Saetze und legt fest, was zu schreiben ist. Liefert die Schreibvorgaenge
/// mit der Position in der Datei.
async fn plan(
    rights: Option<&Rights>,
    store: &dyn DraftDataStore,
    ddic: &DataDictionary,
    target: &Target,
    rows: &[Value],
    report: &mut Report,
) -> Result<Vec<(usize, Write)>, StoreError> {
    let existing = active_records(store, &target.schema, &target.set).await?;
    let mut by_match: HashMap<MatchKey, Vec<&DataRecord>> = HashMap::new();
    for record in &existing {
        let key = target.match_key(|field| record.get(field).unwrap_or(Value::Null));
        by_match.entry(key).or_default().push(record);
    }
    let mut ids: HashSet<String> = existing.iter().map(|r| r.id().to_string()).collect();

    let mut references = References::new(rights, store, ddic, &target.schema);
    // Abgleich -> (Position, Inhalt) des ersten Satzes aus der Datei.
    let mut seen: HashMap<MatchKey, (usize, Content)> = HashMap::new();
    let mut writes = Vec::new();

    for (row, source) in rows.iter().enumerate().map(|(index, row)| (index + 1, row)) {
        let body = match read_row(target, &mut references, source).await? {
            Ok(body) => body,
            Err(message) => {
                report.fail(row, message);
                continue;
            }
        };
        let key = target.match_key(|field| body.get(field).cloned().unwrap_or(Value::Null));
        if key.iter().all(Option::is_none) {
            report.fail(row, "Abgleichfelder sind leer".into());
            continue;
        }
        let content = content(target, &body);
        if let Some((first, first_content)) = seen.get(&key) {
            if *first_content == content {
                report.duplicates += 1;
            } else {
                report.fail(
                    row,
                    format!("Gleiche Abgleichfelder wie Satz {first}, aber andere Werte"),
                );
            }
            continue;
        }
        seen.insert(key.clone(), (row, content));

        let matches = by_match.get(&key).map(Vec::as_slice).unwrap_or_default();
        let write = match matches {
            [] => match create(target, body, &mut ids) {
                Ok(body) => Write::Create(body),
                Err(message) => {
                    report.fail(row, message);
                    continue;
                }
            },
            [record] => match patch(target, record, body) {
                Ok(patch) if patch.is_empty() => {
                    report.unchanged += 1;
                    continue;
                }
                Ok(_) if record.has_draft_entity() => {
                    report.fail(row, "Der Datensatz hat einen offenen Entwurf".into());
                    continue;
                }
                Ok(patch) => Write::Patch(record.key(), Value::Object(patch)),
                Err(message) => {
                    report.fail(row, message);
                    continue;
                }
            },
            several => {
                report.fail(
                    row,
                    format!(
                        "Abgleich nicht eindeutig: {} vorhandene Saetze",
                        several.len()
                    ),
                );
                continue;
            }
        };
        if owner_has_draft(target, &mut references, &write, matches.first().copied()).await? {
            report.fail(
                row,
                "Der uebergeordnete Datensatz hat einen offenen Entwurf".into(),
            );
            continue;
        }
        if let Some(message) =
            denied(rights, ddic, target, &write, matches.first().copied()).await?
        {
            report.fail(row, message);
            continue;
        }
        writes.push((row, write));
    }
    Ok(writes)
}

/// Meldung, wenn der Benutzer nicht alle Saetze des Sets lesen darf.
fn unreadable(rights: Option<&Rights>, ddic: &DataDictionary, set: &str) -> Option<String> {
    let entity = ddic.active_entity_by_setname(set)?;
    let readable = rights.is_none_or(|rights| rights.reads_all(entity));
    (!readable).then(|| {
        format!(
            "Der Import braucht das Leserecht für alle Sätze von '{}'",
            entity.name()
        )
    })
}

/// Meldung, wenn der Benutzer diesen Satz nicht anlegen oder aendern darf.
async fn denied(
    rights: Option<&Rights>,
    ddic: &DataDictionary,
    target: &Target,
    write: &Write,
    record: Option<&DataRecord>,
) -> Result<Option<String>, StoreError> {
    let (Some(rights), Some(entity)) = (rights, ddic.active_entity_by_setname(&target.set)) else {
        return Ok(None);
    };
    let result = match (write, record) {
        (Write::Patch(_, patch), Some(record)) => {
            rights.check_patch_record(entity, record, patch).await
        }
        (Write::Create(body) | Write::Patch(_, body), _) => rights.check_create(entity, body).await,
    };
    match result {
        Ok(()) => Ok(None),
        Err(error) if error.status.is_server_error() => Err(StoreError::Metadata(error.message)),
        Err(error) => Ok(Some(error.message)),
    }
}

/// Felder pruefen, Werte umwandeln, Verweise aufloesen.
async fn read_row(
    target: &Target,
    references: &mut References<'_>,
    source: &Value,
) -> Result<Result<Map<String, Value>, String>, StoreError> {
    let Some(source) = source.as_object() else {
        return Ok(Err("Objekt mit Feldern erwartet".into()));
    };
    let mut body = Map::new();
    for (field, value) in source {
        let column = match target.column(field) {
            Ok(column) => column,
            Err(message) => return Ok(Err(message)),
        };
        let value = match &column.role {
            ColumnRole::ForeignKey { target_set } => {
                let transform = target.transform(field);
                references.resolve(target_set, value, transform).await?
            }
            _ => values::normalize(column, value),
        };
        match value {
            Ok(value) => body.insert(field.clone(), value),
            Err(message) => return Ok(Err(message)),
        };
    }
    Ok(Ok(body))
}

/// Vergleichbarer Inhalt eines Satzes; Abgleichfelder mit ihrer Funktion.
fn content(target: &Target, body: &Map<String, Value>) -> Content {
    body.iter()
        .map(|(field, value)| {
            let text = match target.match_fields.iter().find(|m| m.field == *field) {
                Some(match_field) => target.match_text(match_field, value),
                None => target
                    .entity_set()
                    .get_column(field)
                    .ok()
                    .and_then(|column| values::comparable(column, value)),
            };
            (field.clone(), text)
        })
        .collect()
}

fn create(
    target: &Target,
    mut body: Map<String, Value>,
    ids: &mut HashSet<String>,
) -> Result<Value, String> {
    // Fehlende Werte setzt der Store, `null` wuerde seine Vorgaben ueberschreiben.
    body.retain(|_, value| !value.is_null());
    if let Some(field) = &target.primary_key {
        let id = body
            .get(field)
            .cloned()
            .ok_or_else(|| format!("Schluessel '{field}' fehlt"))?;
        let text = id.as_str().map_or_else(|| id.to_string(), str::to_string);
        if !ids.insert(text.clone()) {
            return Err(format!("Schluessel '{text}' ist bereits vergeben"));
        }
        body.insert("ID".into(), json!(text));
    }
    body.insert("IsActiveEntity".into(), json!(true));
    Ok(Value::Object(body))
}

/// Nur die abweichenden Felder. Abgleichfelder mit `lower` oder `upper` unterscheiden sich
/// hoechstens in der Schreibweise, dann bleibt die gespeicherte.
fn patch(
    target: &Target,
    record: &DataRecord,
    body: Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let mut patch = Map::new();
    for (field, value) in body {
        let ignores_case = |m: &MatchField| m.field == field && m.transform != Transform::Exact;
        if target.match_fields.iter().any(ignores_case) {
            continue;
        }
        let column = target.column(&field)?;
        let current = record.get(&field).unwrap_or(Value::Null);
        if values::comparable(column, &current) == values::comparable(column, &value) {
            continue;
        }
        if column.write_policy == WritePolicy::WriteOnCreate
            || target.primary_key.as_ref() == Some(&field)
        {
            return Err(format!(
                "Feld '{field}' ist nach dem Anlegen nicht aenderbar"
            ));
        }
        patch.insert(field, value);
    }
    Ok(patch)
}

/// Gehoert der Satz zu einem anderen, dessen Entwurf offen ist? Beim Aktivieren wuerde der
/// Entwurf die importierten Werte ueberschreiben.
async fn owner_has_draft(
    target: &Target,
    references: &mut References<'_>,
    write: &Write,
    record: Option<&DataRecord>,
) -> Result<bool, StoreError> {
    let owners = target
        .entity_set()
        .associations()
        .filter(|association| association.is_composition_parent());
    let (Write::Create(body) | Write::Patch(_, body)) = write;
    for owner in owners {
        let column = owner.foreign_key.column();
        let current = record.and_then(|record| record.get(column));
        for id in [body.get(column), current.as_ref()].into_iter().flatten() {
            if !id.is_null() && references.has_draft(&owner.target_set, id).await? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
