//! Facettensuchen aufloesen: aus den Navigationsnamen der `ddic.json` werden Entity Sets, Spalten
//! und OData-Bedingungen.

use std::collections::HashSet;

use serde::Serialize;
use serde_json::Value;

use super::DataDictionary;
use crate::entity_spec::{
    DisplayFormat, EntitySpec, FacetCondition, FacetOperator, FacetSearch, FieldSpec, ID_SUFFIX,
};

/// Aufgeloeste Facettensuche. Als JSON ist sie die Konfiguration des UI-Moduls.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FacetSearchPlan {
    /// Durchsuchte Entitaet.
    pub entity: String,
    /// Schluessel des Tabs.
    pub key: String,
    /// Beschriftung des Tabs.
    pub label: String,
    /// Entity Set der Treffer.
    pub set: String,
    /// Schluesselfeld der Treffer.
    pub id_field: String,
    /// Titelfeld der Treffer.
    pub title: String,
    /// Schluessel der Treffer ist Text und steht in Anfuehrungszeichen.
    pub id_text: bool,
    /// Treffer haben Entwuerfe.
    pub draft: bool,
    /// Sammelnavigation zur Zuordnung.
    pub via: String,
    /// Entity Set der Zuordnung.
    pub link_set: String,
    /// Zuordnungen haben Entwuerfe.
    pub link_draft: bool,
    /// Navigation der Zuordnung zurueck zum Treffer.
    pub back: String,
    /// Spalte der Zuordnung mit dem Schluessel des Treffers.
    pub back_id: String,
    /// Navigation der Zuordnung zum Suchmerkmal.
    pub to: String,
    /// Spalte der Zuordnung mit dem Schluessel des Suchmerkmals.
    pub to_id: String,
    /// Titelfeld des Suchmerkmals.
    pub to_title: String,
    /// Schluessel des Suchmerkmals ist Text.
    pub to_text: bool,
    /// Bedingungen an die Treffer, auf deren Entity Set.
    pub filter: Vec<String>,
    /// Bedingungen an Treffer und Suchmerkmale, auf dem Entity Set der Zuordnung.
    pub link_filter: Vec<String>,
    /// Weitere Felder je Treffer.
    pub fields: Vec<FacetField>,
    /// Bildadresse mit `{ID}`.
    pub image: Option<String>,
}

/// Zusaetzliches Feld eines Treffers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FacetField {
    /// Feldname.
    pub name: String,
    /// Anzeigeformat aus `ui.format`.
    pub format: Option<DisplayFormat>,
}

impl DataDictionary {
    /// Prueft alle Facettensuchen und loest sie auf.
    pub fn facet_searches(&self) -> Result<Vec<FacetSearchPlan>, String> {
        let searches = |entity: &EntitySpec| -> Vec<FacetSearch> {
            entity
                .ui()
                .map(|ui| ui.facet_search().to_vec())
                .unwrap_or_default()
        };
        if self.entities.iter().all(|e| searches(e).is_empty()) {
            return Ok(Vec::new());
        }
        // Die Navigationen entstehen erst beim Aktivieren.
        let mut active = self.clone();
        active.activate();
        let mut plans = Vec::new();
        for entity in &self.entities {
            let mut keys: HashSet<String> = entity
                .ui()
                .map(|ui| {
                    ui.list_templates()
                        .iter()
                        .map(|t| t.key().to_string())
                        .collect()
                })
                .unwrap_or_default();
            for search in searches(entity) {
                let at = format!("{}.facet_search '{}'", entity.name(), search.key);
                if !is_identifier(&search.key) {
                    return Err(format!(
                        "{at}: key darf nur Buchstaben, Ziffern und _ enthalten"
                    ));
                }
                if !keys.insert(search.key.clone()) {
                    return Err(format!("{at}: key ist doppelt"));
                }
                plans.push(
                    active
                        .plan(entity.name(), search)
                        .map_err(|e| format!("{at}: {e}"))?,
                );
            }
        }
        Ok(plans)
    }

    fn plan(&self, entity: &str, search: FacetSearch) -> Result<FacetSearchPlan, String> {
        let find = |name: &str| {
            self.active_entity(name)
                .ok_or_else(|| format!("Entitaet '{name}' fehlt"))
        };
        let main = find(entity)?;
        let link = find(navigation(main, &search.via, true)?)?;
        let target = find(navigation(link, &search.to, false)?)?;
        // Der Name allein genuegt nicht: Zwischen zwei Entitaeten kann es mehrere Beziehungen geben.
        let back = self
            .relationships()
            .find(|r| {
                r.one_opt() == Some(entity)
                    && r.one_field_opt() == Some(search.via.as_str())
                    && r.many_opt() == Some(link.name())
            })
            .and_then(|r| r.many_property_opt())
            .ok_or_else(|| format!("'{}' ohne Navigation zurueck zu {entity}", search.via))?;
        let title = title_field(main)?;
        let to_title = title_field(target)?;

        let mut link_filter = conditions(main, &search.filter, &format!("{back}/"))?;
        link_filter.extend(conditions(
            target,
            &search.facet_filter,
            &format!("{}/", search.to),
        )?);
        let fields = search
            .fields
            .iter()
            .map(|name| match main.field_by_name(name) {
                Some(FieldSpec::Atom { name, ui, .. }) => Ok(FacetField {
                    name: name.clone(),
                    format: ui.as_ref().and_then(|ui| ui.format()),
                }),
                Some(FieldSpec::Measure { name, .. }) => Ok(FacetField {
                    name: name.clone(),
                    format: None,
                }),
                _ => Err(format!("fields: {entity} hat kein Feld '{name}'")),
            })
            .collect::<Result<_, _>>()?;
        if let Some(image) = &search.image {
            // Nur eigene Adressen: `//host` und `/\host` waeren fremde.
            if !image.starts_with('/') || image[1..].starts_with(['/', '\\']) {
                return Err("image muss eine Adresse auf diesem Server sein (/...)".into());
            }
            if !image.contains("{ID}") {
                return Err("image braucht den Platzhalter {ID}".into());
            }
        }
        Ok(FacetSearchPlan {
            entity: entity.to_string(),
            set: main.setname(),
            id_field: main.primary_key_name().to_string(),
            title,
            id_text: main.primary_key_type() == "Edm.String",
            draft: main.draft_enabled(),
            link_set: link.setname(),
            link_draft: link.draft_enabled(),
            back: back.to_string(),
            back_id: format!("{back}{ID_SUFFIX}"),
            to_id: format!("{}{ID_SUFFIX}", search.to),
            to_title,
            to_text: target.primary_key_type() == "Edm.String",
            filter: conditions(main, &search.filter, "")?,
            link_filter,
            fields,
            key: search.key,
            label: search.label,
            via: search.via,
            to: search.to,
            image: search.image,
        })
    }
}

fn is_identifier(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn navigation<'a>(owner: &'a EntitySpec, name: &str, many: bool) -> Result<&'a str, String> {
    match owner.field_by_name(name) {
        Some(FieldSpec::Lookup {
            entity, collection, ..
        }) if *collection == many => Ok(entity),
        _ => Err(format!(
            "{} hat keine {} '{name}'",
            owner.name(),
            if many {
                "Sammelnavigation"
            } else {
                "einwertige Navigation"
            }
        )),
    }
}

fn title_field(owner: &EntitySpec) -> Result<String, String> {
    owner
        .title_field()
        .map(str::to_string)
        .ok_or_else(|| format!("{} braucht title_field oder ein Feld 'name'", owner.name()))
}

/// OData-Ausdruecke der Bedingungen; `prefix` ist der Pfad zum Besitzer des Felds.
fn conditions(
    owner: &EntitySpec,
    conditions: &[FacetCondition],
    prefix: &str,
) -> Result<Vec<String>, String> {
    conditions
        .iter()
        .map(|condition| {
            let Some(FieldSpec::Atom { edm_type, .. }) = owner.field_by_name(&condition.field)
            else {
                return Err(format!(
                    "{} hat kein Feld '{}'",
                    owner.name(),
                    condition.field
                ));
            };
            let literal = match (&condition.value, edm_type.as_str()) {
                (Value::Null, _) => "null".to_string(),
                (Value::Bool(value), "Edm.Boolean") => value.to_string(),
                (Value::String(value), "Edm.String") => {
                    format!("'{}'", value.replace('\'', "''"))
                }
                (Value::Number(value), "Edm.Int32" | "Edm.Int64") if value.is_i64() => {
                    value.to_string()
                }
                (value, _) => {
                    return Err(format!(
                        "Wert {value} passt nicht zu {}.{} ({edm_type})",
                        owner.name(),
                        condition.field
                    ));
                }
            };
            let field = format!("{prefix}{}", condition.field);
            Ok(match condition.op {
                FacetOperator::Eq => format!("{field} eq {literal}"),
                FacetOperator::Ne if condition.value.is_null() => format!("{field} ne null"),
                // In SQL ist null weder gleich noch ungleich.
                FacetOperator::Ne => format!("({field} ne {literal} or {field} eq null)"),
            })
        })
        .collect()
}
