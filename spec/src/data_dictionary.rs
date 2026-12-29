mod facet_search;
mod field_path;
pub use facet_search::FacetSearchPlan;
pub use field_path::FieldPath;

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::entity_spec::{
    ActionCondition, ConstantFilter, DEFAULT_TITLE_FIELD, EntityUi, FacetSpec, FilterDefault,
    RowState, ValueListFilter,
};
use crate::role::Role;
use crate::value_list::{self, CODE_FIELD, LABEL_FIELD, SORT_FIELD, ValueList};
use crate::{
    AtomValueList, EntitySpec, FieldSpec, ListColumn, ListView, Relationship, app::App,
    package::Package,
};
use tracing::*;

/// Suffix der Fremdschluessel-Spalte auf Ziele mit eigenem Primaerschluessel.
pub const CODE_FK_SUFFIX: &str = "_code";

/// EDM-Typen, die als Primaerschluessel eines Atoms zulaessig sind.
pub const PRIMARY_KEY_TYPES: [&str; 4] = ["Edm.String", "Edm.Guid", "Edm.Int32", "Edm.Int64"];

#[derive(Debug, Clone, Serialize, Deserialize)]
/// Das Datenverzeichnis (DDIC): Pakete, Entitäten, Beziehungen, Apps, Komponenten
/// und Festwertlisten.
///
/// Die Serialisierung entspricht dem Format von `ddic.json`.
pub struct DataDictionary {
    packages: Vec<Package>,
    entities: Vec<EntitySpec>,
    relationships: Vec<Relationship>,
    apps: Vec<App>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    value_lists: Vec<ValueList>,
    /// Komponenten-Definitionen (z. B. Zeitraum).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    components: Vec<crate::component::ComponentSpec>,
    /// Verwendungen der Komponenten in Entitaeten. Werden beim Laden expandiert.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    component_uses: Vec<crate::component::ComponentUse>,
    /// Rollen, siehe [`crate::role`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    roles: Vec<Role>,
    #[serde(skip)]
    active: HashMap<String, EntitySpec>,
    /// Atome mit Festwertliste, die `apply_value_list_lookups` in Lookups umgewandelt hat.
    #[serde(skip)]
    converted_value_fields: Vec<ConvertedValueField>,
}

/// Aufgeloeste Bedingung einer Aktion (siehe [`DataDictionary::resolve_action_condition`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedCondition {
    /// Spalte des Datensatzes, bei einer Festwertliste der Fremdschluessel.
    pub column: String,
    /// Beschriftung des Feldes.
    pub label: String,
    /// Erlaubte Werte der Spalte mit ihrer Bezeichnung.
    pub values: Vec<(serde_json::Value, String)>,
}

/// Ein Atom mit Festwertliste, das im Speicher zu einem Lookup wurde.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertedValueField {
    /// Entitaet, zu der das Feld gehoert.
    pub(crate) entity: String,
    /// Feldname (bleibt gleich, die Fremdschluesselspalte heisst `{field}_ID`).
    pub(crate) field: String,
    /// Liste, auf die das Feld zeigt.
    pub(crate) list_id: String,
}

impl ConvertedValueField {
    /// Entitaet, zu der das Feld gehoert.
    pub fn entity(&self) -> &str {
        &self.entity
    }

    /// Feldname.
    pub fn field(&self) -> &str {
        &self.field
    }

    /// Festwertliste, auf die das Feld zeigt.
    pub fn list_id(&self) -> &str {
        &self.list_id
    }
}

impl DataDictionary {
    /// Standard-Datenwoerterbuch mit dem Paket `core` und den eingebauten Entitaeten (z. B. `Entity`).
    /// Fuer ein leeres Dictionary siehe [`DataDictionary::empty`].
    pub fn new() -> Self {
        debug!("using default ddic");
        let _core = Package::new("core");
        let core = Package::new("core");
        let fixed_value_field = |name, label, set| {
            FieldSpec::atom(name, label, "Edm.String").with_value_list(
                crate::entity_spec::AtomValueList::entity_ref(set, "value", Some("name")),
            )
        };

        // Feldnamen werden ausgewaehlt statt getippt. `usage` siehe `EntityMember` unten,
        // `owner` ist die Property mit der ID der Entitaet, deren Felder angeboten werden.
        let member_field = |name: &str, label: &str, usage: &str, owner: &str| {
            FieldSpec::atom(name, label, "Edm.String").with_value_list(AtomValueList::EntityRef {
                entity_set: "EntityMemberSet".into(),
                key_property: "name".into(),
                display_property: Some("label".into()),
                filters: vec![ValueListFilter::new(owner, "entity_ID")],
                constant_filters: vec![ConstantFilter {
                    target_property: "usage".into(),
                    value: usage.into(),
                }],
                prefer_dialog: false,
            })
        };
        // Wie `member_field`, aber mit Freitext: hier sind auch andere Angaben zulaessig.
        // Der Dialog zeigt seine Filter an, daher ist `owner` hier der Name der Entitaet.
        let open_member_field = |name: &str, label: &str, usage: &str, owner: &str| {
            let mut field = member_field(name, label, usage, owner);
            if let FieldSpec::Atom {
                value_list:
                    Some(AtomValueList::EntityRef {
                        prefer_dialog,
                        filters,
                        ..
                    }),
                ..
            } = &mut field
            {
                *filters = vec![ValueListFilter::new(owner, "entity")];
                *prefer_dialog = true;
            }
            field
        };
        // Vom Designer-Store berechnete ID einer Entitaet, nur fuer die Wertehilfen.
        let derived_id = |name: &str| FieldSpec::atom(name, name, "Edm.Guid").computed();
        let derived_name = |name: &str| FieldSpec::atom(name, name, "Edm.String").computed();
        let hide = |entity: EntitySpec, fields: &[&str]| EntitySpec {
            ui: Some(EntityUi {
                hidden_fields: fields.iter().map(|f| f.to_string()).collect(),
                ..Default::default()
            }),
            ..entity
        };
        // Abgeleitet, nicht gespeichert: Namen, die an einer Entitaet je Verwendung waehlbar sind.
        let mut member_ent = EntitySpec::new("EntityMember", core.name(), "Entity Members")
            .field(FieldSpec::atom("name", "Name", "Edm.String").computed())
            .field(FieldSpec::atom("label", "Label", "Edm.String").computed())
            .field(FieldSpec::atom("usage", "Usage", "Edm.String").computed())
            .field(derived_id("entity_ID"))
            .field(FieldSpec::atom("entity", "Entity", "Edm.String").computed())
            .without_audit();
        // Ueberschrift der Spalte `name` in der Wertehilfe.
        member_ent.set_type_name(Some("Name".into()));

        let mut entity_ent = EntitySpec::new("Entity", core.name(), "Entities")
            .field(FieldSpec::atom("name", "Name", "Edm.String"))
            .field(FieldSpec::bool_field("draft_enabled", "Draft Enabled"))
            .field(FieldSpec::atom("plural", "Plural", "Edm.String"))
            .field(FieldSpec::atom("type_name", "Singular Label", "Edm.String"))
            .field(member_field("title_field", "Title Field", "text", "ID"))
            .field(FieldSpec::bool_field("audited", "Audited"));
        for (facet, title) in [
            ("_Fields", "Fields"),
            ("_ListFields", "List"),
            ("_ViewColumns", "Additional List Views"),
        ] {
            entity_ent.add_facet(FacetSpec::new(facet, None, Some(title.into()), vec![]));
        }

        for source in ["_Fields", "_Many"] {
            entity_ent
                .table_side_effects
                .push((source.into(), "_ListFields".into()));
        }

        // Nach Aenderung des Felds die Tabelle `table` der Entitaet neu laden.
        let reloading = |mut field: FieldSpec, table: &str| {
            if let FieldSpec::Atom { side_effects, .. } = &mut field {
                side_effects.push(format!("entity/{table}"));
            }
            field
        };
        // Art, Bezug und Position leitet der Designer-Store aus den gespeicherten Angaben ab und
        // schreibt Eingaben dorthin zurueck (`ddic_store/fields.rs`).
        let field_table = |field| reloading(reloading(field, "_Fields"), "_ListFields");
        let hidden_by = |fields: &[&str], by: &str| -> Vec<RowState> {
            fields
                .iter()
                .map(|field| RowState::HiddenField {
                    field: field.to_string(),
                    by: by.into(),
                })
                .collect()
        };
        let mut field_ent = EntitySpec::new("Field", core.name(), "Fields")
            .field(reloading(
                FieldSpec::atom("position", "Position", "Edm.Int32"),
                "_Fields",
            ))
            .field(reloading(
                FieldSpec::atom("name", "Name", "Edm.String"),
                "_ListFields",
            ))
            .field(reloading(
                FieldSpec::atom("label", "Label", "Edm.String"),
                "_ListFields",
            ))
            .field(field_table(fixed_value_field(
                "category",
                "Kind",
                "FieldCategorySet",
            )))
            .field(field_table(open_member_field(
                "reference",
                "Reference",
                "reference",
                "reference_scope",
            )))
            .field(reloading(
                fixed_value_field("type", "Technical Type", "EdmTypeSet"),
                "_Fields",
            ))
            .field(FieldSpec::atom("max_length", "Length", "Edm.Int64"))
            .field(FieldSpec::atom("precision", "Precision", "Edm.Int64"))
            .field(FieldSpec::atom("scale", "Decimal Places", "Edm.Int64"))
            .field(fixed_value_field(
                "display_format",
                "Display Format",
                "DisplayFormatSet",
            ))
            .field(open_member_field(
                "key_property",
                "Key Property",
                "property",
                "target_entity",
            ))
            .field(open_member_field(
                "display_property",
                "Display Property",
                "property",
                "target_entity",
            ))
            .field(FieldSpec::bool_field("prefer_dialog", "Prefer Dialog"))
            .field(FieldSpec::atom("computed", "Computed", "Edm.Boolean"))
            .field(FieldSpec::atom("immutable", "Immutable", "Edm.Boolean"))
            // Gespeicherte Angaben hinter `category` und `reference`.
            .field(FieldSpec::atom("kind", "Field Kind", "Edm.String"))
            .field(FieldSpec::atom("multiline", "Multiline", "Edm.Boolean"))
            .field(FieldSpec::atom("link", "Link", "Edm.Boolean"))
            .field(FieldSpec::atom(
                "value_help_type",
                "Value Help Type",
                "Edm.String",
            ))
            .field(FieldSpec::atom(
                "entity_set",
                "Target Entity Set",
                "Edm.String",
            ))
            .field(FieldSpec::atom("unit_field", "Unit Field", "Edm.String"))
            .field(FieldSpec::atom(
                "measure_kind",
                "Measure Kind",
                "Edm.String",
            ))
            .field(derived_name("target_entity"))
            .field(derived_name("reference_scope"))
            .field(
                FieldSpec::atom("reference_control", "reference_control", "Edm.Byte").computed(),
            );
        for flag in [
            "hide_type",
            "hide_length",
            "hide_precision",
            "hide_format",
            "hide_lookup",
            "hide_help",
        ] {
            field_ent = field_ent.field(FieldSpec::atom(flag, flag, "Edm.Boolean").computed());
        }
        for (facet, title, fields) in [
            (
                "General",
                "General",
                &["position", "name", "label", "category", "reference"][..],
            ),
            (
                "Format",
                "Format",
                &["type", "max_length", "precision", "scale", "display_format"][..],
            ),
            ("Behavior", "Behavior", &["computed", "immutable"][..]),
            (
                "ValueHelp",
                "Value Help",
                &["key_property", "display_property", "prefer_dialog"][..],
            ),
            ("_ValueHelpFilters", "Value Help Filters", &[][..]),
            ("_SideEffects", "Side Effects", &[][..]),
        ] {
            let fields = fields.iter().map(|field| field.to_string()).collect();
            field_ent.add_facet(FacetSpec::new(facet, None, Some(title.into()), fields));
        }
        let mut states = vec![RowState::Control {
            field: "reference".into(),
            by: "reference_control".into(),
        }];
        states.extend(hidden_by(&["type"], "hide_type"));
        states.extend(hidden_by(&["max_length"], "hide_length"));
        states.extend(hidden_by(&["precision", "scale"], "hide_precision"));
        states.extend(hidden_by(&["display_format"], "hide_format"));
        states.extend(hidden_by(
            &["key_property", "display_property"],
            "hide_lookup",
        ));
        states.extend(hidden_by(&["prefer_dialog"], "hide_help"));
        // Betraege und Mengen kennen kein `computed` und `immutable`.
        for (facet, by) in [
            ("Behavior", "hide_type"),
            ("ValueHelp", "hide_help"),
            ("_ValueHelpFilters", "hide_lookup"),
        ] {
            states.push(RowState::HiddenFacet {
                facet: facet.into(),
                by: by.into(),
            });
        }
        let field_ent = field_ent.with_row_states(states);

        let fixed_value_entities = [
            ("FieldCategory", "Field Kinds"),
            ("DisplayFormat", "Display Formats"),
            ("EdmType", "EDM Types"),
            ("Priority", "Priorities"),
            ("Placement", "Placements"),
            ("ComponentKind", "Component Kinds"),
            ("TimeUnit", "Time Units"),
            ("SeedValueType", "Seed Value Types"),
        ]
        .into_iter()
        .map(|(name, label)| {
            EntitySpec::new(name, core.name(), label)
                .without_drafts()
                .field(FieldSpec::atom("name", "Name", "Edm.String"))
                .field(FieldSpec::atom("value", "Value", "Edm.String"))
        })
        .collect::<Vec<_>>();

        let mut relation_ent = EntitySpec::new("Relation", core.name(), "Relations")
            .field(FieldSpec::atom("name", "Name", "Edm.String"))
            .field(FieldSpec::bool_field("owned", "Owned"))
            .field(FieldSpec::atom(
                "source_field",
                "List Reference",
                "Edm.String",
            ))
            .field(FieldSpec::atom(
                "target_field",
                "Single Field",
                "Edm.String",
            ))
            .field(FieldSpec::atom("package", "Package", "Edm.String"))
            .field(FieldSpec::atom(
                "one_label",
                "Collection Label",
                "Edm.String",
            ))
            .field(FieldSpec::atom("many_label", "Single Label", "Edm.String"));
        // Die beiden Entitaeten zuerst: als Navigationen stuenden sie sonst am Ende.
        relation_ent.add_facet(FacetSpec::new(
            "General",
            None,
            None,
            [
                "one",
                "many",
                "name",
                "owned",
                "source_field",
                "target_field",
                "package",
                "one_label",
                "many_label",
            ]
            .map(String::from)
            .to_vec(),
        ));

        // `name` ist Titel und Listenspalte (Annotationen verweisen darauf); es traegt den Code.
        let value_ent = EntitySpec::new("Value", core.name(), "Values")
            .field(FieldSpec::atom("name", "Name", "Edm.String"))
            .field(FieldSpec::atom("value", "Value", "Edm.String"))
            .field(FieldSpec::atom("label", "Label", "Edm.String"))
            .field(FieldSpec::atom("sort", "Sort", "Edm.Int64"))
            .field(FieldSpec::atom("list_name", "Value List", "Edm.String").computed())
            .without_audit();
        let package_field = || {
            FieldSpec::atom("package", "Package", "Edm.String").with_value_list(
                crate::entity_spec::AtomValueList::entity_ref("PackageSet", "name", Some("name")),
            )
        };
        let value_list_ent = EntitySpec::new("ValueList", core.name(), "Value Lists")
            .field(FieldSpec::atom("name", "Name", "Edm.String"))
            .field(package_field())
            .without_audit();

        let package_ent = EntitySpec::new("Package", core.name(), "Packages")
            .field(FieldSpec::atom("name", "Name", "Edm.String"))
            .field(FieldSpec::atom("title", "Title", "Edm.String"))
            .field(FieldSpec::atom("description", "Description", "Edm.String"));

        let app_ent = EntitySpec::new("App", core.name(), "Apps")
            .field(FieldSpec::atom("name", "Name", "Edm.String"))
            .field(FieldSpec::atom("title", "Title", "Edm.String"))
            .field(FieldSpec::atom("subtitle", "Subtitle", "Edm.String"))
            .field(FieldSpec::atom("icon", "Icon", "Edm.String"));

        let component_ent = EntitySpec::new("Component", core.name(), "Components")
            .field(FieldSpec::atom("name", "Name", "Edm.String"))
            .field(package_field())
            .field(fixed_value_field("kind", "Kind", "ComponentKindSet"))
            .field(FieldSpec::atom("script", "Script", "Edm.String"))
            .field(fixed_value_field("unit", "Unit", "TimeUnitSet"))
            .field(FieldSpec::atom("step_minutes", "Step Minutes", "Edm.Int64"));

        let component_use_ent = EntitySpec::new("ComponentUse", core.name(), "Component Uses")
            .field(FieldSpec::atom("instance", "Instance", "Edm.String"))
            .field(FieldSpec::atom("step_minutes", "Step Minutes", "Edm.Int64"))
            .field(FieldSpec::atom(
                "section_title",
                "Section Title",
                "Edm.String",
            ));

        // Mit Standardbreiten passten die Spalten nicht nebeneinander.
        let wide_view = |columns: &[(&str, &str)]| {
            let columns = columns
                .iter()
                .map(|(field, width)| ListColumn::new(*field).with_width(*width))
                .collect();
            ListView::with_columns(ListView::DEFAULT, columns)
        };
        // Je Feld der Entitaet eine Zeile mit allem, was die Liste betrifft. Diese Zeilen legt der
        // Designer-Store an, der Benutzer ergaenzt Zeilen fuer Pfade (`account/city`).
        // Eine leere Position heisst: nicht angezeigt.
        // Die Wertehilfe zeigt nur die Festwerte des Felds. Dessen Liste traegt der Store in
        // `value_list` ein; gefiltert wird ueber den Namen, denn der Dialog zeigt ihn an.
        let mut default_values =
            AtomValueList::entity_ref("ValueSet", "value", Some("label")).dialog();
        if let AtomValueList::EntityRef { filters, .. } = &mut default_values {
            filters.push(ValueListFilter {
                local_property: "value_list".into(),
                target_property: "list_name".into(),
            });
        }
        let mut list_field_ent = EntitySpec::new("EntityListField", core.name(), "List")
            .field(reloading(
                open_member_field("field", "Field", "path", "owner"),
                "_ListFields",
            ))
            .field(FieldSpec::atom("label", "Label", "Edm.String").computed())
            .field(reloading(
                FieldSpec::atom("column_pos", "Column", "Edm.Int32"),
                "_ListFields",
            ))
            .field(FieldSpec::atom("width", "Width", "Edm.String"))
            .field(fixed_value_field("priority", "Priority", "PrioritySet"))
            .field(reloading(
                FieldSpec::atom("filter_pos", "Filter", "Edm.Int32"),
                "_ListFields",
            ))
            .field(
                FieldSpec::atom("filter_default", "Filter Default", "Edm.String")
                    .with_value_list(default_values),
            )
            .field(FieldSpec::atom("value_list", "Value List", "Edm.String").computed())
            .list_view(wide_view(&[
                ("field", "11em"),
                ("label", "11em"),
                ("column_pos", "6em"),
                ("width", "7em"),
                ("priority", "8em"),
                ("filter_pos", "6em"),
                ("filter_default", "12em"),
            ]))
            .field(derived_name("owner"))
            .field(derived_name("path_ids"))
            .field(FieldSpec::atom("own_row", "own_row", "Edm.Boolean").computed())
            .field(FieldSpec::atom("field_control", "field_control", "Edm.Byte").computed())
            .with_own_rows("own_row")
            .with_row_states(vec![RowState::Control {
                field: "field".into(),
                by: "field_control".into(),
            }])
            .without_audit();
        list_field_ent.title_field = Some("field".into());
        let view_column_ent =
            EntitySpec::new("EntityViewColumn", core.name(), "Additional List Views")
                .field(FieldSpec::atom("view", "View", "Edm.String"))
                .field(open_member_field("field", "Field", "view_column", "owner"))
                .field(derived_name("owner"))
                .field(derived_name("path_ids"))
                .field(reloading(
                    FieldSpec::atom("order", "Column", "Edm.Int32"),
                    "_ViewColumns",
                ))
                .field(FieldSpec::atom("width", "Width", "Edm.String"))
                .field(fixed_value_field("priority", "Priority", "PrioritySet"))
                .list_view(wide_view(&[
                    ("view", "11em"),
                    ("field", "14em"),
                    ("order", "6em"),
                    ("width", "7em"),
                    ("priority", "8em"),
                ]))
                .without_audit();
        let facet_ent = EntitySpec::new("EntityFacet", core.name(), "Facets")
            .field(open_member_field("facet", "Facet", "facet", "owner"))
            .field(derived_name("owner"))
            .field(FieldSpec::atom("view", "List View", "Edm.String"))
            .field(FieldSpec::atom("title", "Title", "Edm.String"))
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .without_audit();
        let facet_field_ent = EntitySpec::new("EntityFacetField", core.name(), "Facet Fields")
            .field(member_field("field", "Field", "field", "owner_ID"))
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .field(derived_id("owner_ID"))
            .without_audit();
        let hidden_field_ent = EntitySpec::new("EntityHiddenField", core.name(), "Hidden Fields")
            .field(member_field("field", "Field", "field", "entity_ID"))
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .without_audit();
        let hidden_facet_ent = EntitySpec::new("EntityHiddenFacet", core.name(), "Hidden Facets")
            .field(FieldSpec::atom("facet", "Facet", "Edm.String"))
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .without_audit();
        let ui_section_ent = EntitySpec::new("EntityUiSection", core.name(), "Custom Sections")
            .field(FieldSpec::atom("key", "Key", "Edm.String"))
            .field(FieldSpec::atom("title", "Title", "Edm.String"))
            .field(FieldSpec::atom("fragment", "Fragment", "Edm.String"))
            .field(FieldSpec::atom("anchor", "Anchor", "Edm.String"))
            .field(fixed_value_field("placement", "Placement", "PlacementSet"))
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .without_audit();
        let ui_column_ent =
            EntitySpec::new("EntityUiListColumn", core.name(), "Custom List Columns")
                .field(FieldSpec::atom("key", "Key", "Edm.String"))
                .field(FieldSpec::atom("header", "Header", "Edm.String"))
                .field(FieldSpec::atom("fragment", "Fragment", "Edm.String"))
                .field(open_member_field("anchor", "Anchor", "column", "owner"))
                .field(derived_name("owner"))
                .field(fixed_value_field("placement", "Placement", "PlacementSet"))
                .field(FieldSpec::atom("width", "Width", "Edm.String"))
                .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
                .without_audit();
        let ui_template_ent =
            EntitySpec::new("EntityUiListTemplate", core.name(), "List Templates")
                .field(FieldSpec::atom("key", "Key", "Edm.String"))
                .field(FieldSpec::atom("label", "Label", "Edm.String"))
                .field(FieldSpec::atom("fragment", "Fragment", "Edm.String"))
                .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
                .without_audit();
        let field_side_effect_ent = EntitySpec::new("FieldSideEffect", core.name(), "Side Effects")
            .field(open_member_field(
                "target",
                "Target Field",
                "property",
                "owner",
            ))
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .field(derived_name("owner"))
            .without_audit();
        let value_help_filter_ent =
            EntitySpec::new("ValueHelpFilter", core.name(), "Value Help Filters")
                .field(open_member_field(
                    "local_property",
                    "Local Field",
                    "property",
                    "owner",
                ))
                .field(open_member_field(
                    "target_property",
                    "Target Field",
                    "property",
                    "target_entity",
                ))
                .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
                .field(derived_name("owner"))
                .field(derived_name("target_entity"))
                .without_audit();
        let app_module_ent = EntitySpec::new("AppModule", core.name(), "App Modules")
            .field(FieldSpec::atom("module", "Module", "Edm.String"))
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .without_audit();
        let app_extension_ent = EntitySpec::new(
            "AppControllerExtension",
            core.name(),
            "Controller Extensions",
        )
        .field(FieldSpec::atom("target", "Target Controller", "Edm.String"))
        .field(FieldSpec::atom(
            "controller",
            "Extension Controller",
            "Edm.String",
        ))
        .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
        .without_audit();
        let component_role_ent =
            EntitySpec::new("ComponentUseRole", core.name(), "Component Roles")
                .field(FieldSpec::atom("role", "Role", "Edm.String"))
                .field(FieldSpec::atom("field", "Field", "Edm.String"))
                .field(FieldSpec::atom("label", "Label", "Edm.String"))
                .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
                .without_audit();

        let seed_ent = EntitySpec::new("EntitySeed", core.name(), "Seeds")
            .field(FieldSpec::atom("name", "Name", "Edm.String").computed())
            .field(FieldSpec::atom("order", "Position", "Edm.Int64"))
            .without_audit();
        let seed_value_ent = EntitySpec::new("EntitySeedValue", core.name(), "Seed Values")
            .field(open_member_field("field", "Field", "property", "owner"))
            .field(FieldSpec::atom("value", "Value", "Edm.String"))
            .field(fixed_value_field(
                "value_type",
                "Value Type",
                "SeedValueTypeSet",
            ))
            .field(derived_name("owner"))
            .without_audit();

        let rel = Relationship::new("entity_fields", core.name())
            .with_one("Entity", "_Fields")
            .with_many("Field", "entity")
            .owned();
        let r2 = Relationship::new("entity_package", core.name())
            .with_many("Entity", "package")
            .with_one("Package", "_Entities");
        let r3 = Relationship::new("many_entity", core.name())
            .with_one("Entity", "_Many")
            .with_many("Relation", "many");
        let r4 = Relationship::new("one_entity", core.name())
            .with_one("Entity", "_One")
            .with_many("Relation", "one");
        let r5 = Relationship::new("field_package", core.name())
            .with_many("Field", "package")
            .with_one("Package", "_Fields");
        let r6 = Relationship::new("app_entity", core.name())
            .with_one("Entity", "_Apps")
            .with_many("App", "main_entity");
        let r8 = Relationship::new("value_list_values", core.name())
            .with_one("ValueList", "_Values")
            .with_many("Value", "list");
        let r9 = Relationship::new("value_list_fields", core.name())
            .with_one("ValueList", "_Fields")
            .with_many("Field", "value_list");
        let config_relationships = [
            ("entity_seeds", "Entity", "_Seeds", "EntitySeed", "entity"),
            (
                "seed_values",
                "EntitySeed",
                "_Values",
                "EntitySeedValue",
                "seed",
            ),
            (
                "entity_list_fields",
                "Entity",
                "_ListFields",
                "EntityListField",
                "entity",
            ),
            (
                "entity_view_columns",
                "Entity",
                "_ViewColumns",
                "EntityViewColumn",
                "entity",
            ),
            (
                "entity_facets",
                "Entity",
                "_Facets",
                "EntityFacet",
                "entity",
            ),
            (
                "facet_fields",
                "EntityFacet",
                "_Fields",
                "EntityFacetField",
                "facet",
            ),
            (
                "entity_hidden_fields",
                "Entity",
                "_HiddenFields",
                "EntityHiddenField",
                "entity",
            ),
            (
                "entity_hidden_facets",
                "Entity",
                "_HiddenFacets",
                "EntityHiddenFacet",
                "entity",
            ),
            (
                "entity_ui_sections",
                "Entity",
                "_UiSections",
                "EntityUiSection",
                "entity",
            ),
            (
                "entity_ui_columns",
                "Entity",
                "_UiColumns",
                "EntityUiListColumn",
                "entity",
            ),
            (
                "entity_ui_templates",
                "Entity",
                "_UiTemplates",
                "EntityUiListTemplate",
                "entity",
            ),
            (
                "field_side_effects",
                "Field",
                "_SideEffects",
                "FieldSideEffect",
                "field",
            ),
            (
                "value_help_filters",
                "Field",
                "_ValueHelpFilters",
                "ValueHelpFilter",
                "field",
            ),
            ("app_modules", "App", "_Modules", "AppModule", "app"),
            (
                "app_controller_extensions",
                "App",
                "_ControllerExtensions",
                "AppControllerExtension",
                "app",
            ),
            (
                "entity_component_uses",
                "Entity",
                "_ComponentUses",
                "ComponentUse",
                "entity",
            ),
            (
                "component_uses_component",
                "Component",
                "_Uses",
                "ComponentUse",
                "component",
            ),
            (
                "component_use_roles",
                "ComponentUse",
                "_Roles",
                "ComponentUseRole",
                "component_use",
            ),
        ]
        .into_iter()
        .map(|(name, one, one_field, many, many_property)| {
            Relationship::new(name, core.name())
                .with_one(one, one_field)
                .with_many(many, many_property)
                .owned()
        })
        .collect::<Vec<_>>();
        let r7 = Relationship::new("app_package", core.name())
            .with_one("Package", "_Apps")
            .with_many("App", "package");
        let relations_app = App::new(
            "relations".into(),
            "Relations".into(),
            "Relation".into(),
            Some("Maintain Relations".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );
        let values_app = App::new(
            "values".into(),
            "Values".into(),
            "Value".into(),
            Some("Maintain Values".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );
        let entities_app = App::new(
            "entities".into(),
            "Entities".into(),
            "Entity".into(),
            Some("Maintain Entities".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );
        let packages_app = App::new(
            "packages".into(),
            "Packages".into(),
            "Package".into(),
            Some("Maintain Packages".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );
        let value_lists_app = App::new(
            "valuelists".into(),
            "Value Lists".into(),
            "ValueList".into(),
            Some("Maintain Value Lists".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );
        let apps_app = App::new(
            "apps".into(),
            "Apps".into(),
            "App".into(),
            Some("Maintain Apps".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );
        let components_app = App::new(
            "components".into(),
            "Components".into(),
            "Component".into(),
            Some("Maintain Components".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );
        let component_use_app = App::new(
            "componentuses".into(),
            "Component Uses".into(),
            "ComponentUse".into(),
            Some("Maintain Component Uses".into()),
            Some("sap-icon://world".into()),
            core.clone(),
        );

        Self {
            packages: vec![core],
            entities: vec![
                entity_ent,
                relation_ent,
                hide(
                    field_ent.list_view(wide_view(&[
                        ("position", "6em"),
                        ("name", "12em"),
                        ("label", "14em"),
                        ("category", "9em"),
                        ("max_length", "6em"),
                        ("reference", "13em"),
                    ])),
                    &[
                        "kind",
                        "multiline",
                        "link",
                        "value_help_type",
                        "entity_set",
                        "unit_field",
                        "measure_kind",
                        "target_entity",
                        "reference_scope",
                        "reference_control",
                        "hide_type",
                        "hide_length",
                        "hide_precision",
                        "hide_format",
                        "hide_lookup",
                        "hide_help",
                        "value_list",
                    ],
                ),
                hide(value_ent, &["list_name"]),
                package_ent,
                app_ent,
                value_list_ent,
                component_ent,
                component_use_ent,
                hide(
                    list_field_ent,
                    &[
                        "value_list",
                        "owner",
                        "path_ids",
                        "own_row",
                        "field_control",
                    ],
                ),
                view_column_ent,
                hide(facet_ent, &["owner"]),
                hide(facet_field_ent, &["owner_ID"]),
                hidden_field_ent,
                hidden_facet_ent,
                ui_section_ent,
                hide(ui_column_ent, &["owner"]),
                ui_template_ent,
                hide(field_side_effect_ent, &["owner"]),
                hide(value_help_filter_ent, &["owner", "target_entity"]),
                app_module_ent,
                app_extension_ent,
                component_role_ent,
                seed_ent,
                hide(seed_value_ent, &["owner"]),
                member_ent,
            ]
            .into_iter()
            .chain(fixed_value_entities)
            .collect(),
            relationships: vec![rel, r2, r3, r4, r5, r6, r7, r8, r9]
                .into_iter()
                .chain(config_relationships)
                .collect(),
            apps: vec![
                packages_app,
                entities_app,
                apps_app,
                relations_app,
                values_app,
                value_lists_app,
                components_app,
                component_use_app,
            ],
            value_lists: Vec::new(),
            components: Vec::new(),
            component_uses: Vec::new(),
            roles: Vec::new(),
            active: HashMap::new(),
            converted_value_fields: Vec::new(),
        }
    }

    /// Ein leeres Dictionary - Basis fuer gefilterte Kopien (z.B. beim Export,
    /// wo das Metamodell selbst nicht mit in den Laufzeitserver soll).
    ///
    /// `new()` liefert dagegen immer das eincompilierte Metamodell.
    pub fn empty() -> Self {
        Self {
            packages: Vec::new(),
            entities: Vec::new(),
            relationships: Vec::new(),
            apps: Vec::new(),
            value_lists: Vec::new(),
            components: Vec::new(),
            component_uses: Vec::new(),
            roles: Vec::new(),
            active: HashMap::new(),
            converted_value_fields: Vec::new(),
        }
    }

    /// Alle Apps.
    pub fn apps(&self) -> impl Iterator<Item = &App> {
        self.apps.iter()
    }

    /// Alle Pakete.
    pub fn packages(&self) -> impl Iterator<Item = &Package> {
        self.packages.iter()
    }

    /// Alle Komponenten-Definitionen.
    pub fn components(&self) -> &[crate::component::ComponentSpec] {
        &self.components
    }

    /// Alle Verwendungen von Komponenten in Entitaeten (vor der Expansion).
    pub fn component_uses(&self) -> &[crate::component::ComponentUse] {
        &self.component_uses
    }

    /// Alle Rollen des Modells, ohne die eingebaute Rolle `admin`.
    pub fn roles(&self) -> &[Role] {
        &self.roles
    }

    /// Prueft die Rollen, siehe [`crate::role::validate`].
    pub fn validate_roles(
        &self,
        has_action: impl Fn(&EntitySpec, &str) -> bool,
    ) -> Result<(), String> {
        crate::role::validate(self, has_action)
    }

    /// Erzeugt aus den Komponenten-Verwendungen Felder, Nebenwirkungen und ausgeblendete
    /// Felder. Muss vor [`DataDictionary::apply_value_list_lookups`] und vor dem Ableiten
    /// des Schemas laufen. Idempotent.
    pub fn expand_components(&mut self) -> Result<(), String> {
        crate::component::expand(&mut self.entities, &self.components, &self.component_uses)
    }

    /// Alle Festwertlisten.
    pub fn value_lists(&self) -> &[ValueList] {
        &self.value_lists
    }

    /// Primaerschluessel pruefen: genau ein Atom des Entitaet, nicht berechnet, ohne
    /// Wertehilfe, mit einem Typ aus [`PRIMARY_KEY_TYPES`]. Ohne Drafts, da sonst
    /// `IsActiveEntity` in den Schluessel gehoeren wuerde.
    pub fn validate_primary_keys(&self) -> Result<(), String> {
        for entity in &self.entities {
            let Some(key) = entity.primary_key.as_deref() else {
                continue;
            };
            let ctx = format!("{}.primary_key '{}'", entity.name(), key);
            if entity.draft_enabled {
                return Err(format!("{ctx}: eigener Schluessel nur ohne Drafts"));
            }
            let field = entity
                .fields()
                .find(|f| f.name() == key)
                .ok_or_else(|| format!("{ctx}: Feld existiert nicht"))?;
            match field {
                FieldSpec::Atom {
                    computed,
                    value_list,
                    edm_type,
                    ..
                } => {
                    if *computed {
                        return Err(format!("{ctx}: berechnetes Feld kann kein Schluessel sein"));
                    }
                    if value_list.is_some() {
                        return Err(format!("{ctx}: Schluessel darf keine Wertehilfe haben"));
                    }
                    if !PRIMARY_KEY_TYPES.contains(&edm_type.as_str()) {
                        return Err(format!(
                            "{ctx}: Typ '{edm_type}' nicht als Schluessel zulaessig"
                        ));
                    }
                }
                _ => return Err(format!("{ctx}: Schluessel muss ein Atom sein")),
            }
        }
        Ok(())
    }

    /// Titelfeld der aktiven Entitaet `entity`. Fuer unbekannte Entitaeten gilt der Standard.
    pub fn title_field_of(&self, entity: &str) -> Option<&str> {
        match self.active_entity(entity) {
            Some(entity) => entity.title_field(),
            None => Some(DEFAULT_TITLE_FIELD),
        }
    }

    /// Pfad zur Bezeichnung hinter der einwertigen Navigation `field` auf `target`.
    /// `None`, wenn das Ziel kein Titelfeld hat.
    pub fn title_path(&self, target: &str, field: &str) -> Option<String> {
        self.title_field_of(target)
            .map(|title| format!("{field}/{title}"))
    }

    /// Beziehungen pruefen: beide Entitaeten und beide Navigationsnamen muessen gesetzt sein.
    /// Die uebrigen Methoden setzen das voraus.
    pub fn validate_relationships(&self) -> Result<(), String> {
        for relationship in &self.relationships {
            let missing: Vec<&str> = [
                ("one", relationship.one_opt()),
                (
                    "one_field (Designer: List Reference)",
                    relationship.one_field_opt(),
                ),
                ("many", relationship.many_opt()),
                (
                    "many_property (Designer: Single Field)",
                    relationship.many_property_opt(),
                ),
            ]
            .into_iter()
            .filter(|(_, value)| value.is_none_or(|value| value.trim().is_empty()))
            .map(|(key, _)| key)
            .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "Beziehung '{}': Angabe fehlt: {}",
                    relationship.name(),
                    missing.join(", ")
                ));
            }
        }
        Ok(())
    }

    /// Filtervorbelegung aufloesen: gefilterte Spalte und deren Wert. Bei Feldern mit
    /// Festwertliste steht in `ddic.json` der Code; gefiltert wird ueber den Fremdschluessel.
    pub fn resolve_filter_default(
        &self,
        entity: &EntitySpec,
        field: &str,
        value: &FilterDefault,
    ) -> Result<(String, FilterDefault), String> {
        let ctx = format!("{}.filter_defaults '{field}'", entity.name());
        let target = match entity.field_by_name(field) {
            None => return Err(format!("{ctx}: Feld existiert nicht")),
            Some(FieldSpec::Atom { .. } | FieldSpec::Measure { .. }) => {
                return Ok((field.to_string(), value.clone()));
            }
            Some(FieldSpec::Lookup { entity, .. }) => entity,
        };
        let list = self
            .value_lists
            .iter()
            .find(|list| list.name() == target)
            .ok_or_else(|| format!("{ctx}: Verknuepfungen lassen sich nicht vorbelegen"))?;
        let entry = match value {
            FilterDefault::Text(code) => list.values().iter().find(|v| v.code() == code),
            FilterDefault::Flag(_) => None,
        }
        .ok_or_else(|| {
            let codes: Vec<&str> = list.values().iter().map(|v| v.code()).collect();
            format!(
                "{ctx}: Wert nicht in Festwertliste '{}', erlaubt: {}",
                list.name(),
                codes.join(", ")
            )
        })?;
        let key = if list.code_key() {
            entry.code().to_string()
        } else {
            value_list::entry_id(list.id(), entry.code()).to_string()
        };
        Ok((self.fk_column(target, field), FilterDefault::Text(key)))
    }

    /// `filter_defaults` pruefen. Setzt [`Self::apply_value_list_lookups`] voraus.
    pub fn validate_filter_defaults(&self) -> Result<(), String> {
        for entity in &self.entities {
            for (field, value) in &entity.filter_defaults {
                self.resolve_filter_default(entity, field, value)?;
                let Some(FieldSpec::Atom { edm_type, .. }) = entity.field_by_name(field) else {
                    continue;
                };
                let expected = match (edm_type == "Edm.Boolean", value) {
                    (true, FilterDefault::Text(_)) => "true oder false (ohne Anfuehrungszeichen)",
                    (false, FilterDefault::Flag(_)) => "Text",
                    _ => continue,
                };
                return Err(format!(
                    "{}.filter_defaults '{field}': erwartet {expected}",
                    entity.name()
                ));
            }
        }
        Ok(())
    }

    /// `title_field` pruefen: nur eigene Felder vom Typ `Edm.String`. Lookup-Ziele ohne
    /// Titelfeld sind zulaessig, die Oberflaeche zeigt dann den Schluessel; sie werden protokolliert.
    pub fn validate_title_fields(&self) -> Result<(), String> {
        for entity in &self.entities {
            let Some(name) = entity.title_field.as_deref() else {
                continue;
            };
            if !entity
                .field_by_name(name)
                .is_some_and(FieldSpec::is_text_atom)
            {
                return Err(format!(
                    "{}.title_field: '{name}' ist kein Feld vom Typ Edm.String",
                    entity.name()
                ));
            }
        }
        for name in self.lookup_targets_without_title() {
            warn!(
                "{name}: Lookup-Ziel ohne title_field und ohne Feld 'name', angezeigt wird der Schluessel"
            );
        }
        Ok(())
    }

    /// Ziele einwertiger Navigationen, die kein Titelfeld haben.
    fn lookup_targets_without_title(&self) -> BTreeSet<&str> {
        self.relationships()
            .filter(|r| r.many_property_opt().is_some())
            .filter_map(|r| r.one_opt())
            .filter(|one| {
                self.entities
                    .iter()
                    .any(|e| e.name() == *one && e.title_field().is_none())
            })
            .collect()
    }

    /// `search_fields` pruefen: nur eigene Felder vom Typ `Edm.String`.
    pub fn validate_search_fields(&self) -> Result<(), String> {
        for entity in &self.entities {
            for name in entity.search_fields.iter().flatten() {
                if !entity
                    .field_by_name(name)
                    .is_some_and(FieldSpec::is_text_atom)
                {
                    return Err(format!(
                        "{}.search_fields: '{name}' ist kein Feld vom Typ Edm.String",
                        entity.name()
                    ));
                }
            }
        }
        Ok(())
    }

    /// Prueft die Bedingungen der Aktionen. Setzt [`Self::apply_value_list_lookups`] voraus.
    pub fn validate_action_conditions(&self) -> Result<(), String> {
        for entity in &self.entities {
            for action in &entity.actions {
                if let Some(condition) = &action.available_if {
                    self.resolve_action_condition(entity, condition)
                        .map_err(|e| format!("{}.{}: {e}", entity.name(), action.name))?;
                }
            }
        }
        Ok(())
    }

    /// Loest die Bedingung einer Aktion auf: Spalte und erlaubte Werte, wie sie im Datensatz
    /// stehen. Bei einem Feld mit Festwertliste stehen in `ddic.json` die Codes, im Datensatz
    /// der Verweis auf den Eintrag.
    pub fn resolve_action_condition(
        &self,
        entity: &EntitySpec,
        condition: &ActionCondition,
    ) -> Result<ResolvedCondition, String> {
        let name = &condition.field;
        let values = match (&condition.equals, &condition.any_of) {
            (Some(value), None) => std::slice::from_ref(value),
            (None, Some(values)) if !values.is_empty() => values.as_slice(),
            _ => return Err("available_if braucht entweder 'equals' oder 'in' mit Werten".into()),
        };
        let field = entity.field_by_name(name);
        let list = match field {
            Some(FieldSpec::Lookup { .. }) => self
                .converted_value_fields
                .iter()
                .find(|c| c.entity == entity.name && c.field == *name)
                .and_then(|c| self.value_lists.iter().find(|l| l.id == c.list_id)),
            _ => None,
        };
        let usable = match field {
            Some(FieldSpec::Atom { edm_type, .. }) => {
                matches!(edm_type.as_str(), "Edm.Boolean" | "Edm.String")
            }
            _ => list.is_some(),
        };
        if !usable {
            return Err(format!(
                "available_if braucht ein eigenes Feld vom Typ Edm.Boolean oder Edm.String ('{name}')"
            ));
        }
        let mut resolved = ResolvedCondition {
            column: name.clone(),
            label: field.map_or(name.as_str(), FieldSpec::label).to_string(),
            values: Vec::new(),
        };
        if let Some(list) = list {
            let suffix = if list.code_key { CODE_FK_SUFFIX } else { "_ID" };
            resolved.column = format!("{name}{suffix}");
        }
        for value in values {
            if value.is_null() {
                resolved.values.push((value.clone(), "leer".into()));
                continue;
            }
            let entry = match (field, list) {
                (_, Some(list)) => {
                    let entry = list
                        .values
                        .iter()
                        .find(|v| value.as_str() == Some(v.code()))
                        .ok_or_else(|| {
                            let codes: Vec<&str> = list.values.iter().map(|v| v.code()).collect();
                            format!(
                                "available_if '{name}': {value} steht nicht in Festwertliste '{}', erlaubt: {}",
                                list.name,
                                codes.join(", ")
                            )
                        })?;
                    let key = if list.code_key {
                        entry.code.clone()
                    } else {
                        value_list::entry_id(&list.id, &entry.code).to_string()
                    };
                    Some((key.into(), entry.label.clone()))
                }
                (Some(FieldSpec::Atom { edm_type, .. }), None) => match edm_type.as_str() {
                    "Edm.Boolean" => value
                        .as_bool()
                        .map(|flag| (value.clone(), if flag { "ja" } else { "nein" }.into())),
                    "Edm.String" => value.as_str().map(|text| (value.clone(), text.into())),
                    _ => None,
                },
                _ => None,
            };
            resolved.values.push(entry.ok_or_else(|| {
                format!("available_if '{name}': {value} passt nicht zum Typ des Feldes")
            })?);
        }
        Ok(resolved)
    }

    /// Festwertlisten pruefen (siehe [`value_list::validate`]).
    pub fn validate_value_lists(&self) -> Result<(), String> {
        value_list::validate(&self.value_lists)
    }

    /// Je Festwertliste eine generierte Entitaet, benannt nach der Liste. Ohne
    /// Listen entsteht keine.
    fn generated_entities(&self) -> Vec<EntitySpec> {
        self.value_lists
            .iter()
            .map(|list| {
                let code = if list.code_key {
                    FieldSpec::string(CODE_FIELD, "Wert", 50)
                } else {
                    FieldSpec::atom(CODE_FIELD, "Wert", "Edm.String")
                };
                let entity = EntitySpec::new(&list.name, "core", &list.name)
                    .field(FieldSpec::atom(LABEL_FIELD, "Bezeichnung", "Edm.String"))
                    .field(code)
                    .field(FieldSpec::atom(SORT_FIELD, "Sortierung", "Edm.Int64"))
                    .without_audit();
                if list.code_key {
                    entity.without_drafts().with_primary_key(CODE_FIELD)
                } else {
                    entity
                }
            })
            .collect()
    }

    /// Name der Fremdschluessel-Spalte fuer eine einwertige Navigation `field` auf
    /// `target`. Hat das Ziel einen eigenen Primaerschluessel, heisst sie `{field}_code`
    /// (der Wert ist der Schluessel); sonst `{field}_ID` (GUID).
    ///
    /// Der Name darf nicht dem Feld selbst entsprechen: OData verlangt, dass Navigationen
    /// und Properties eines Typs verschiedene Namen haben.
    pub fn fk_column(&self, target: &str, field: &str) -> String {
        let own_key = self
            .resolve_entity_any(target)
            .is_some_and(|e| e.primary_key.is_some());
        if own_key {
            format!("{field}{CODE_FK_SUFFIX}")
        } else {
            format!("{field}_ID")
        }
    }

    /// Entitaet nach Name, aktiv falls vorhanden, sonst im Entwurfsstand.
    fn resolve_entity_any(&self, name: &str) -> Option<&EntitySpec> {
        self.active
            .get(name)
            .or_else(|| self.entities.iter().find(|e| e.name() == name))
    }

    /// Wandelt Atome mit Festwertliste im Speicher in Lookups auf die Listen-Entitaet
    /// um. `ddic.json` bleibt unveraendert. Die Umwandlung merkt sich die Felder, damit
    /// die Migration der alten Textspalten (Code -> ID) geplant werden kann.
    ///
    /// Muss vor dem Ableiten des Schemas laufen. Idempotent: bereits umgewandelte
    /// Felder sind keine Atome mehr.
    pub fn apply_value_list_lookups(&mut self) -> Result<(), String> {
        self.validate_value_lists()?;
        for list in &self.value_lists {
            if !value_list::is_valid_entity_name(&list.name) {
                return Err(format!(
                    "value list '{}': Name ist kein gueltiger Entitaetsname",
                    list.name
                ));
            }
            if self.entities.iter().any(|e| e.name == list.name) {
                return Err(format!(
                    "value list '{}': Name kollidiert mit einer Entitaet",
                    list.name
                ));
            }
        }

        let lists = self.value_lists.clone();
        let mut converted = Vec::new();
        for entity in self.entities.iter_mut() {
            for field in entity.fields.iter_mut() {
                let FieldSpec::Atom {
                    name,
                    label,
                    value_list: Some(AtomValueList::FieldValueList { list_id, .. }),
                    ..
                } = field
                else {
                    continue;
                };
                let list = lists
                    .iter()
                    .find(|l| l.id.eq_ignore_ascii_case(list_id))
                    .ok_or_else(|| {
                        format!(
                            "{}.{}: unbekannte Festwertliste '{}'",
                            entity.name, name, list_id
                        )
                    })?;
                converted.push(ConvertedValueField {
                    entity: entity.name.clone(),
                    field: name.clone(),
                    list_id: list.id.clone(),
                });
                *field = FieldSpec::Lookup {
                    name: name.clone(),
                    entity: list.name.clone(),
                    collection: false,
                    owned: false,
                    label: Some(label.clone()),
                };
            }
        }
        self.converted_value_fields = converted;
        Ok(())
    }

    /// Felder, die bei `apply_value_list_lookups` von Atom zu Lookup wurden.
    pub fn converted_value_fields(&self) -> &[ConvertedValueField] {
        &self.converted_value_fields
    }

    /// Ergaenzt das Dictionary um die Importdefinitionen: Entitaet `JsonImport`, ihre App
    /// und die Festwertliste `JsonImportTarget` mit den Entitaeten des Modells. Muss vor
    /// [`Self::inject_system_user`] laufen. Nur im Speicher.
    ///
    /// Anders als `SystemUser` darf das Modell diese Namen nicht selbst verwenden.
    pub fn inject_json_import(&mut self) -> Result<(), String> {
        use crate::json_import as ji;

        for name in [ji::JSON_IMPORT, ji::JSON_IMPORT_TARGET] {
            if self.entities.iter().any(|e| e.name == name)
                || self.value_lists.iter().any(|l| l.name == name)
            {
                return Err(format!(
                    "Der Name '{name}' ist fuer den JSON-Import reserviert"
                ));
            }
        }
        let targets = self
            .entities
            .iter()
            .filter(|e| e.name != crate::system_user::SYSTEM_USER)
            .map(|e| (e.name.clone(), e.type_name_plural.clone()))
            .collect();
        self.value_lists.push(ji::targets(targets));
        let package = crate::system_user::PACKAGE;
        self.add_package(Package::new(package));
        self.entities.push(ji::entity(package));
        self.apps.push(App::new(
            "jsonimports".into(),
            "Json Imports".into(),
            ji::JSON_IMPORT.into(),
            Some("Import Json Data".into()),
            Some("sap-icon://upload".into()),
            Package::new(package),
        ));
        Ok(())
    }

    /// Ergaenzt das Dictionary um Organisation und Rollenzuordnung, siehe
    /// [`crate::organization`]. Muss vor [`Self::inject_system_user`] laufen. Nur im Speicher.
    pub fn inject_organization(&mut self) -> Result<(), String> {
        use crate::organization as org;

        for name in [org::ORG_UNIT, org::USER_ROLE, org::ROLE_LIST] {
            if self.entities.iter().any(|e| e.name == name)
                || self.value_lists.iter().any(|l| l.name == name)
            {
                return Err(format!("Der Name '{name}' ist fuer die Rollen reserviert"));
            }
        }
        let package = crate::system_user::PACKAGE;
        self.add_package(Package::new(package));
        self.value_lists.push(org::role_list(&self.roles));
        self.entities.extend(org::entities(package));
        self.relationships.extend(org::relationships(package));
        self.apps.push(App::new(
            "systemorgunits".into(),
            "Organization".into(),
            org::ORG_UNIT.into(),
            Some("Maintain Organizational Units".into()),
            Some("sap-icon://org-chart".into()),
            Package::new(package),
        ));
        Ok(())
    }

    /// Ergaenzt das Dictionary um die Benutzerverwaltung: Entitaet `SystemUser`,
    /// Audit-Felder (`Owner`, `CreatedBy`, `ChangedBy`, `CreatedAt`, `ChangedAt`)
    /// auf jeder Entitaet und die App fuer `SystemUser`.
    ///
    /// Idempotent. Eine in der Datei deklarierte `SystemUser` wird ergaenzt;
    /// gleichnamige Felder werden durch die Vorgabe ersetzt. Nur im Speicher.
    pub fn inject_system_user(&mut self) {
        use crate::system_user as su;

        self.add_package(Package::new(su::PACKAGE));

        let user_fields = [
            FieldSpec::string(su::USERNAME, "Name", 255),
            FieldSpec::string(su::NAME, "Full Name", 255),
            FieldSpec::bool_field(su::ACTIVE, "Active"),
            FieldSpec::string(su::EMAIL, "E-Mail", 255),
            FieldSpec::string(su::THEME, "Theme", 64),
            FieldSpec::string(su::CONTENT_DENSITY, "Content Density", 16),
            FieldSpec::bool_field(su::ACCESSIBILITY, "Accessibility Mode"),
            FieldSpec::bool_field(su::DETECT_DARK_MODE, "Detect Dark Mode"),
            FieldSpec::string(su::LANGUAGE, "Language", 16),
            FieldSpec::string(su::TIME_ZONE, "Time Zone", 64),
            FieldSpec::string(su::CALENDAR_WEEK_NUMBERING, "Calendar Week Numbering", 32),
            FieldSpec::bool_field(su::TRACK_USER_ACTIVITIES, "Track User Activities"),
            FieldSpec::bool_field(su::SHOW_MY_HOME, "Show My Home"),
            FieldSpec::bool_field(su::IMPORT_BOOKMARKS, "Import Bookmarks"),
            FieldSpec::bool_field(su::IMAGE_CONSENT, "Image Consent"),
            FieldSpec::bool_field(su::TRACK_USAGE_ANALYTICS, "Track Usage Analytics"),
        ];
        match self.entities.iter_mut().find(|e| e.name == su::SYSTEM_USER) {
            Some(entity) => {
                for field in user_fields {
                    replace_field(&mut entity.fields, field);
                }
            }
            None => {
                let mut entity = EntitySpec::new(su::SYSTEM_USER, su::PACKAGE, "System Users");
                for field in user_fields {
                    entity = entity.field(field);
                }
                self.entities.push(entity);
            }
        }

        for entity in self.entities.iter_mut().filter(|e| e.is_audited()) {
            for field in su::audit_fields() {
                replace_field(&mut entity.fields, field);
            }
        }

        if !self.apps.iter().any(|a| a.name() == "systemusers") {
            self.apps.push(App::new(
                "systemusers".into(),
                "System Users".into(),
                su::SYSTEM_USER.into(),
                Some("Maintain System Users".into()),
                Some("sap-icon://person-placeholder".into()),
                Package::new(su::PACKAGE),
            ));
        }
    }

    /// Alle Entitaeten inklusive generierter (z. B. aus Festwertlisten), mit den aus
    /// Beziehungen ergaenzten Feldern.
    pub fn entities(&self) -> Vec<EntitySpec> {
        let mut entities = self.entities.clone();
        entities.extend(self.generated_entities());
        for relation in self.relationships.iter() {
            let Relationship {
                one,
                one_field,
                many,
                many_property,
                ..
            } = relation;
            if let Some(e) = entities
                .iter_mut()
                .find(|x| &x.name == one.as_ref().unwrap())
            {
                trace!("adding one {}", relation.name);
                e.fields.push(FieldSpec::Lookup {
                    name: one_field.clone().unwrap(),
                    entity: many.clone().unwrap(),
                    collection: true,
                    owned: false,
                    label: relation.one_label.clone(),
                });
            }

            if let Some(e) = entities
                .iter_mut()
                .find(|x| &x.name == many.as_ref().unwrap())
            {
                trace!("adding many {}", relation.name);
                e.fields.push(FieldSpec::Lookup {
                    name: many_property.clone().unwrap(),
                    entity: one.clone().unwrap(),
                    collection: false,
                    owned: false,
                    label: relation.many_label.clone(),
                });
            }
        }
        entities
    }

    /// Der dateibasierte Designer hat keinen Entwurfszustand.
    pub fn disable_drafts(&mut self) {
        for entity in &mut self.entities {
            entity.draft_enabled = false;
        }
    }

    /// Alle Beziehungen.
    pub fn relationships(&self) -> impl Iterator<Item = &Relationship> {
        self.relationships.iter()
    }

    /// Composition in der `entity` die abhaengige (N-)Seite ist.
    pub fn owning_relationship(&self, entity: &str) -> Option<&Relationship> {
        self.relationships
            .iter()
            .find(|r| r.is_owned() && r.many.as_deref() == Some(entity))
    }

    /// Compositions, deren Kinder an `entity` haengen.
    pub fn owned_children(&self, entity: &str) -> impl Iterator<Item = &Relationship> {
        self.relationships
            .iter()
            .filter(move |r| r.is_owned() && r.one.as_deref() == Some(entity))
    }

    /// Register a package unless one with the same name already exists.
    /// Festwertliste registrieren (ersetzt eine Liste gleicher ID).
    pub fn add_value_list(&mut self, list: ValueList) {
        self.value_lists
            .retain(|l| !l.id.eq_ignore_ascii_case(&list.id));
        self.value_lists.push(list);
    }

    /// Fuegt ein Paket hinzu. Gibt `false` zurueck, wenn der Name bereits existiert.
    pub fn add_package(&mut self, package: Package) -> bool {
        if self.packages.iter().any(|p| p.name() == package.name()) {
            return false;
        }
        self.packages.push(package);
        true
    }

    /// Registriert eine Entitaet, es sei denn, es existiert bereits eine mit dem gleichen Namen.
    pub fn add_entity(&mut self, entity: EntitySpec) -> bool {
        if self.entities.iter().any(|e| e.name() == entity.name()) {
            return false;
        }
        self.entities.push(entity);
        true
    }

    /// Registrier eine Beziehunge, falls keine mit gleichem Namen existiert.
    pub fn add_relationship(&mut self, relationship: Relationship) -> bool {
        if self
            .relationships
            .iter()
            .any(|r| r.name() == relationship.name())
        {
            return false;
        }
        self.relationships.push(relationship);
        true
    }

    /// Register an app unless one with the same name already exists.
    pub fn add_app(&mut self, app: App) -> bool {
        if self.apps.iter().any(|a| a.name() == app.name()) {
            return false;
        }
        self.apps.push(app);
        true
    }

    /// Append a field to an already registered entity.
    ///
    /// Lookups are never added here - they are derived from the relationships.
    pub fn add_field(&mut self, entity: &str, field: FieldSpec) -> bool {
        if matches!(field, FieldSpec::Lookup { .. }) {
            return false;
        }
        match self.entities.iter_mut().find(|e| e.name() == entity) {
            Some(e) => {
                debug!("add field: {}", field.name());
                e.fields.push(field);
                true
            }
            None => false,
        }
    }

    /// Names of all registered entities, including the ones loaded at runtime.
    pub fn entity_names(&self) -> impl Iterator<Item = &str> {
        self.entities.iter().map(|e| e.name())
    }

    /// Resolve the foreign-key field on the target side of a `FieldSpec::Lookup`.
    ///
    /// For a scalar lookup (`collection == false`) this is just the lookup's own
    /// name. For a collection lookup we look up the matching `Relationship` (or
    /// fall back to a reverse scalar lookup on the target entity).
    pub fn foreign_key_field(&self, source: &EntitySpec, lookup: &FieldSpec) -> Option<String> {
        let FieldSpec::Lookup {
            name,
            entity: target,
            collection,
            owned: _,
            label: _,
        } = lookup
        else {
            return None;
        };

        if !collection {
            return Some(name.clone());
        }

        self.relationships()
            .find(|relationship| {
                relationship.one() == source.name()
                    && relationship.many() == target
                    && relationship.one_property() == name
            })
            .map(|relationship| relationship.many_property().to_string())
            .or_else(|| {
                let target_entity = self.resolve_entity(target)?;
                target_entity.fields().find_map(|field| match field {
                    FieldSpec::Lookup {
                        name: rev_name,
                        entity: rev_entity,
                        collection: false,
                        owned,
                        ..
                    } if rev_entity == source.name() => Some(rev_name.clone()),
                    _ => None,
                })
            })
    }

    fn resolve_entity(&self, name: &str) -> Option<EntitySpec> {
        if self.active.is_empty() {
            self.entities().into_iter().find(|e| e.name() == name)
        } else {
            self.active.get(name).cloned()
        }
    }

    /// Aktive Entitaet (nach `activate`) mit dem gegebenen Namen.
    pub fn active_entity(&self, name: &str) -> Option<&EntitySpec> {
        self.active.get(name)
    }

    /// Alle aktiven Entitaeten.
    pub fn active_entities(&self) -> impl Iterator<Item = &EntitySpec> {
        self.active.values()
    }

    /// Aktive Entitaet mit dem gegebenen EntitySet-Namen.
    pub fn active_entity_by_setname(&self, set_name: &str) -> Option<&EntitySpec> {
        self.active
            .values()
            .find(|entity| entity.setname() == set_name)
    }

    /// Baut die aktive Sicht (`active`) auf. Beziehungen werden als Lookup-Felder in die
    /// Entitaeten eingetragen; generierte Entitaeten (z. B. aus Festwertlisten) sind enthalten.
    pub fn activate(&mut self) {
        for entitiy in self.entities.iter().chain(self.generated_entities().iter()) {
            let mut active = entitiy.clone();

            for r in self.relationships() {
                if let Relationship {
                    one: Some(one),
                    one_field: Some(one_field),
                    many: Some(many),
                    many_property: Some(many_property),
                    ..
                } = &r
                {
                    if one == &active.name {
                        if !active.fields.iter().any(|x| x.name() == one_field) {
                            debug!("add one field {}", one_field);
                            active.fields.push(FieldSpec::Lookup {
                                name: one_field.clone(),
                                entity: many.clone(),
                                collection: true,
                                owned: false,
                                label: r.one_label.clone(),
                            });
                        }
                    }
                    if many == &active.name {
                        if !active.fields.iter().any(|x| x.name() == many_property) {
                            debug!("add many field {}", many_property);
                            active.fields.push(FieldSpec::Lookup {
                                name: many_property.clone(),
                                entity: one.clone(),
                                collection: false,
                                owned: false,
                                label: r.many_label.clone(),
                            });
                        }
                    }
                }
            }
            self.active.insert(active.name.clone(), active);
        }
    }
    /// Prueft die Listenansichten aller Entitaeten gegen den aktivierten Stand.
    ///
    /// Regeln: Ansichtsnamen eindeutig pro Entitaet, ohne `#` und Leerzeichen;
    /// mindestens eine Spalte; keine doppelten Spalten; jede Spalte ist ein
    /// Atom oder eine einwertige Navigation, deren Ziel ein Titelfeld hat,
    /// oder ein Pfad dorthin (`account/city`). Eine Sammelnavigation selbst ist als Spalte
    /// nicht zulaessig, ein Pfad darf ueber sie fuehren.
    pub fn validate_list_views(&self) -> Result<(), String> {
        info!("validiere ListViews");
        let mut active = self.clone();
        active.activate();

        for entity in &self.entities {
            let mut seen_names: HashSet<&str> = HashSet::new();
            for view in entity.list_views() {
                let ctx = format!("{}.list_views['{}']", entity.name(), view.name);
                info!("validiere ListView {}", ctx);
                if view.name.trim().is_empty()
                    || view.name.contains('#')
                    || view.name.chars().any(char::is_whitespace)
                {
                    return Err(format!("{ctx}: ungueltiger Ansichtsname"));
                }
                if seen_names.contains(&view.name.as_str()) {
                    return Err(format!("{ctx}: Ansichtsname doppelt"));
                }
                seen_names.insert(&view.name);
                if view.columns.is_empty() {
                    return Err(format!("{ctx}: keine Spalten"));
                }

                let mut seen_cols: HashSet<&str> = HashSet::new();
                for column in &view.columns {
                    let col = column.field.as_str();
                    if seen_cols.contains(&col) {
                        return Err(format!("{ctx}: Spalte '{col}' doppelt"));
                    }
                    seen_cols.insert(col);
                    check_list_column(&active, entity.name(), col)
                        .map_err(|e| format!("{ctx}: {e}"))?;
                    if let Some(width) = &column.width {
                        if !is_valid_css_width(width) {
                            return Err(format!(
                                "{ctx}: Breite '{width}' von Spalte '{col}' ungueltig (erwartet z. B. 120px, 15rem, 20% oder auto)"
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Gibt eine Zusammenfassung des Dictionarys auf der Standardausgabe aus (Diagnose).
    pub fn dump(&self) {
        println!("==== Apps ===================================");
        for app in self.apps.iter() {
            println!("{:}", app.name());
        }
        println!("==== Packages ===============================");
        for package in self.packages() {
            println!("{:?}", package.name());
        }
        println!("==== Entities ===============================");
        for (_, entity) in self.active.iter() {
            println!("{}", entity.name);
            for prop in entity.fields.iter() {
                println!("    {}", prop.name());
            }
        }
    }
}

impl Default for DataDictionary {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;

/// Ersetzt ein gleichnamiges Feld oder haengt es an.
fn replace_field(fields: &mut Vec<FieldSpec>, field: FieldSpec) {
    fields.retain(|f| f.name() != field.name());
    fields.push(field);
}

/// Prueft eine Listenspalte `col` (Feld oder Pfad) der Entitaet `entity` (aktivierter Stand).
fn check_list_column(active: &DataDictionary, entity: &str, col: &str) -> Result<(), String> {
    match active.resolve_path(entity, col)?.field {
        FieldSpec::Atom { .. } | FieldSpec::Measure { .. } => Ok(()),
        FieldSpec::Lookup {
            entity: target,
            collection: false,
            ..
        } => {
            let has_title = active
                .active_entity(target)
                .is_some_and(|t| t.title_field().is_some());
            if has_title {
                Ok(())
            } else {
                Err(format!(
                    "Ziel '{target}' von '{col}' hat weder title_field noch ein Feld 'name'"
                ))
            }
        }
        FieldSpec::Lookup { .. } => Err(format!(
            "'{col}' ist eine Sammelnavigation und kann keine Listenspalte sein"
        )),
    }
}

/// Zulaessige Spaltenbreite: `auto` oder eine positive Zahl mit Einheit `px`, `rem`, `em` oder `%`.
pub fn is_valid_css_width(width: &str) -> bool {
    if width == "auto" {
        return true;
    }
    let units = ["px", "rem", "em", "%"];
    units.iter().any(|unit| {
        width.strip_suffix(unit).is_some_and(|num| {
            !num.is_empty()
                && num.chars().all(|c| c.is_ascii_digit() || c == '.')
                && num.chars().any(|c| c.is_ascii_digit())
                && num.matches('.').count() <= 1
        })
    })
}

#[cfg(test)]
mod list_view_tests;

#[cfg(test)]
mod value_list_tests;

#[cfg(test)]
mod filter_default_tests;
#[cfg(test)]
mod primary_key_tests;
#[cfg(test)]
mod relationship_tests;

#[cfg(test)]
mod code_key_tests;

#[cfg(test)]
mod action_condition_tests;

#[cfg(test)]
mod facet_search_tests;
