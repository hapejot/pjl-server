use spec::FieldSpec;
use spec::{EntitySpec, RowState, data_dictionary::DataDictionary};

use crate::srv::rights::Changes;

/// Code-Listen-Annotationen fuer Einheiten/Waehrungen (SAP CodeList.v1).
///
/// Die Runtime (UI5 `ODataMetaModel.requestCodeList`) laedt die Nachkommastellen nur,
/// wenn der Container `CodeList.v1.<term>` auf ein EntitySet zeigt und der Schluessel
/// ueber einen Alternativschluessel (`Core.AlternateKeys`) mit `Common.UnitSpecificScale`
/// und `Common.Text` erreichbar ist. Ohne diese Annotationen greift fuer `Scale="variable"`
/// der Standardwert, und alle Einheiten erscheinen mit gleicher Stellenzahl.
pub(crate) fn code_list_annotations(entity: &EntitySpec) -> Vec<String> {
    let Some((code, scale, term)) = entity.fields().find_map(|f| match f {
        FieldSpec::Atom {
            name,
            unit_scale_field: Some(scale),
            code_list: Some(term),
            ..
        } => Some((name.clone(), scale.clone(), term.clone())),
        _ => None,
    }) else {
        return vec![];
    };
    let entity_name = entity.name();
    let set = entity.setname();
    let key = entity.primary_key_name();
    // UI5 liest UnitSpecificScale am Primaerschluessel ($Key), nicht am
    // Alternativschluessel. Der Code selbst ist ueber AlternateKeys angebunden.
    vec![
        format!(
            r#"<Annotations Target="Service.{entity_name}/{key}"><Annotation Term="Common.UnitSpecificScale" Path="{scale}"/></Annotations>"#
        ),
        format!(
            r#"<Annotations Target="Service.{entity_name}"><Annotation Term="Org.OData.Core.V1.AlternateKeys"><Collection><Record><PropertyValue Property="Key"><Collection><Record><PropertyValue Property="Name" PropertyPath="{code}"/><PropertyValue Property="Alias" String="{code}"/></Record></Collection></PropertyValue></Record></Collection></Annotation></Annotations>"#
        ),
        format!(
            r#"<Annotations Target="Service.EntityContainer"><Annotation Term="CodeList.{term}"><Record><PropertyValue Property="CollectionPath" String="{set}"/><PropertyValue Property="Url" String="."/></Record></Annotation></Annotations>"#
        ),
    ]
}

/// Ohne diese Angabe gilt ein Set als durchsuchbar, und Fiori Elements zeigt das
/// Suchfeld. Annotiert wird daher nur, wenn `$search` abgelehnt wird.
pub(crate) fn search_restrictions(set_name: &str, entity: &EntitySpec) -> Option<String> {
    entity.searchable_fields().is_empty().then(|| {
        format!(
            r##"<Annotations Target="Service.EntityContainer/{set_name}"><Annotation Term="Org.OData.Capabilities.V1.SearchRestrictions"><Record><PropertyValue Property="Searchable" Bool="false"/></Record></Annotation></Annotations>"##
        )
    })
}

pub(crate) fn capability_annotations_for_entity(
    ddic: &DataDictionary,
    entity: &EntitySpec,
    changes: Changes,
) -> Vec<String> {
    let entity_name = entity.name();
    let set_name = entity.setname();
    let Changes {
        create,
        update,
        edit,
        delete,
    } = changes;
    // `Updatable` wertet Fiori Elements fuer den Button "Bearbeiten" der obersten Seite nicht aus.
    let edit = if edit {
        ""
    } else {
        r#"<Annotation Term="UI.UpdateHidden" Bool="true"/>"#
    };
    if !entity.draft_enabled() {
        let generated_id = if entity.primary_key().is_none() {
            "<PropertyPath>ID</PropertyPath>"
        } else {
            ""
        };
        let deletable = match entity.own_rows() {
            Some(flag) if delete => format!(r#"Path="{flag}""#),
            _ => format!(r#"Bool="{delete}""#),
        };
        let mut annotations = vec![format!(
            r##"<Annotations Target="Service.EntityContainer/{set_name}"><Annotation Term="Capabilities.UpdateRestrictions"><Record><PropertyValue Property="Updatable" Bool="{update}"/></Record></Annotation><Annotation Term="Capabilities.DeleteRestrictions"><Record><PropertyValue Property="Deletable" {deletable}/></Record></Annotation><Annotation Term="Capabilities.InsertRestrictions"><Record><PropertyValue Property="Insertable" Bool="{create}"/><PropertyValue Property="NonInsertableProperties"><Collection>{generated_id}</Collection></PropertyValue></Record></Annotation>{edit}{}</Annotations>"##,
            navigation_restrictions(ddic, entity, update)
        )];
        if entity.primary_key().is_none() {
            annotations.push(format!(
                r##"<Annotations Target="Service.{entity_name}/ID"><Annotation Term="Core.Computed" Bool="true"/></Annotations>"##
            ));
        }
        for state in entity.row_states() {
            let (field, term, by) = match state {
                RowState::Control { field, by } => (field, "Common.FieldControl", by),
                RowState::HiddenField { field, by } => (field, "UI.Hidden", by),
                // Steht am Abschnitt, siehe `object_page_sections`.
                RowState::HiddenFacet { .. } => continue,
            };
            annotations.push(format!(
                r##"<Annotations Target="Service.{entity_name}/{field}"><Annotation Term="{term}" Path="{by}"/></Annotations>"##
            ));
        }
        return annotations;
    }
    let generated_id = if entity.primary_key().is_none() {
        "<PropertyPath>ID</PropertyPath>"
    } else {
        ""
    };
    // Ein Kind einer Composition ist DraftNode, alles andere ein eigenstaendiger DraftRoot.
    let draft_role = match ddic.owning_relationship(entity_name) {
        Some(_) => r##"<Annotation Term="Common.DraftNode"><Record Type="Common.DraftNodeType"><PropertyValue Property="PreparationAction" String="Service.draftPrepare"/></Record></Annotation>"##.to_string(),
        None => r##"<Annotation Term="Common.DraftRoot"><Record Type="Common.DraftRootType"><PropertyValue Property="ActivationAction" String="Service.draftActivate"/><PropertyValue Property="EditAction" String="Service.draftEdit"/><PropertyValue Property="PreparationAction" String="Service.draftPrepare"/></Record></Annotation>"##.to_string(),
    };

    let result = vec![
        format!(
            r##"<Annotations Target="Service.EntityContainer/{set_name}"><Annotation Term="Org.OData.Capabilities.V1.UpdateRestrictions"><Record><PropertyValue Property="Updatable" Bool="{update}"/></Record></Annotation><Annotation Term="Org.OData.Capabilities.V1.DeleteRestrictions"><Record><PropertyValue Property="Deletable" Bool="{delete}"/></Record></Annotation><Annotation Term="Org.OData.Capabilities.V1.InsertRestrictions"><Record Type="Capabilities.InsertRestrictionsType"><PropertyValue Property="Insertable" Bool="{create}"/><PropertyValue Property="NonInsertableProperties"><Collection>{generated_id}<PropertyPath>IsActiveEntity</PropertyPath><PropertyPath>HasActiveEntity</PropertyPath><PropertyPath>HasDraftEntity</PropertyPath></Collection></PropertyValue></Record></Annotation>{edit}{draft_role}{navigation_restrictions}</Annotations>"##,
            generated_id = generated_id,
            navigation_restrictions = navigation_restrictions(ddic, entity, update),
        ),
        format!(
            r##"<Annotations Target="Service.{entity_name}/IsActiveEntity"><Annotation Term="Org.OData.Core.V1.Computed" Bool="true"/></Annotations>"##,
        ),
        format!(
            r##"<Annotations Target="Service.{entity_name}/HasActiveEntity"><Annotation Term="Org.OData.Core.V1.Computed" Bool="true"/></Annotations>"##,
        ),
        format!(
            r##"<Annotations Target="Service.{entity_name}/HasDraftEntity"><Annotation Term="Org.OData.Core.V1.Computed" Bool="true"/></Annotations>"##,
        ),
    ];

    result
}

/// Ohne explizite `NavigationRestrictions` bietet Fiori Elements in einer
/// Object-Page-Tabelle kein Anlegen an. Untergeordnete Saetze aendert, wer den Satz aendern darf.
fn navigation_restrictions(ddic: &DataDictionary, entity: &EntitySpec, update: bool) -> String {
    let restricted: String = ddic
        .owned_children(entity.name())
        .map(|relationship| {
            // Haengt das Loeschen vom Satz ab, gilt die Angabe am EntitySet des Ziels.
            let deletable = if ddic
                .active_entity(relationship.many())
                .is_some_and(|many| many.own_rows().is_some())
            {
                String::new()
            } else {
                format!(
                    r#"<PropertyValue Property="DeleteRestrictions"><Record><PropertyValue Property="Deletable" Bool="{update}"/></Record></PropertyValue>"#
                )
            };
            format!(
                r##"<Record><PropertyValue Property="NavigationProperty" NavigationPropertyPath="{nav}"/><PropertyValue Property="InsertRestrictions"><Record><PropertyValue Property="Insertable" Bool="{update}"/></Record></PropertyValue>{deletable}</Record>"##,
                nav = relationship.one_property()
            )
        })
        .collect();
    if restricted.is_empty() {
        return String::new();
    }
    format!(
        r##"<Annotation Term="Org.OData.Capabilities.V1.NavigationRestrictions"><Record><PropertyValue Property="RestrictedProperties"><Collection>{restricted}</Collection></PropertyValue></Record></Annotation>"##
    )
}
