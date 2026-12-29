use std::collections::HashMap;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::header,
    response::{Html, IntoResponse},
    routing::get,
};
use serde_json::{Value, json};
use spec::EntitySpec;
use spec::app::App;
use spec::data_dictionary::DataDictionary;
use tracing::{debug, info};

use crate::AppState;
use crate::access::Right;
use crate::srv::rights::Rights;
use crate::srv::ODataError;
use axum::{http::StatusCode, response::Response};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/init.js", get(init))
        .route("/site.json", get(site))
        .route("/me", get(me))
        .route("/version", get(version))
}

/// Serverversion, zur Build-Zeit aus `VERSION` und der Git-Commit-Anzahl gebildet (siehe `build.rs`).
pub const SERVER_VERSION: &str = env!("PJL_SERVER_VERSION");

async fn version() -> Json<Value> {
    Json(json!({ "version": SERVER_VERSION }))
}

/// Aktueller Benutzer aus dem Auth-Header (siehe `crate::auth`).
async fn me(State(state): State<AppState>) -> Result<Json<Value>, (StatusCode, String)> {
    let info = async {
        let mut info = crate::system_user::actor_info(state.store.as_ref()).await?;
        if state.config.roles {
            info["access"] = crate::access::current(&state).await?.info();
        }
        Ok(info)
    };
    info.await
        .map(Json)
        .map_err(|e| {
            let status = match &e {
                crate::hook::HookError::Store(data_store::StoreError::Forbidden(_)) => {
                    StatusCode::FORBIDDEN
                }
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, e.to_string())
        })
}

const DEFAULT_APP_ICON: &str = "sap-icon://settings";

fn subtitle_of(app: &App) -> &str {
    app.subtitle().map(String::as_str).unwrap_or_default()
}

fn icon_of(app: &App) -> &str {
    app.icon().map(String::as_str).unwrap_or(DEFAULT_APP_ICON)
}

/// Inbound einer App. `detail = false`: `<Entitaet>-List` (Kachel, Listeneinstieg).
/// `detail = true`: `<Entitaet>-Detail` (Sprungziel der Links, `ID` Pflicht, keine Kachel).
/// Unbekannte Parameter werden verworfen, damit keine Kontextdaten als Filter ankommen.
fn inbounds(app: &App, ddic: &DataDictionary, detail: bool) -> Value {
    let entity = app.main_entity(ddic).name().to_string();
    let (action, parameters) = if detail {
        (app.detail_action(), json!({"ID": {"required": true}}))
    } else {
        (app.action(), json!({}))
    };
    json!({
        format!("{}-{}", entity, action): {
            "action": action,
            "semanticObject": entity,
            "signature": {
                "additionalParameters": "ignored",
                "parameters": parameters
            }
        }
    })
}

/// Pfadsegment `<Entitaet>Detail` -> (`<Entitaet>`, true). Sonst unveraendert, false.
fn split_detail(app: &str) -> (&str, bool) {
    match app.strip_suffix("Detail") {
        Some(main) if !main.is_empty() => (main, true),
        _ => (app, false),
    }
}

/// Buttons der Erweiterungen, die der Benutzer ausloesen darf (siehe
/// [`crate::extension::REQUIRED_ACTION`]).
fn offered_buttons(buttons: &mut Value, rights: &Rights, entity: &EntitySpec) {
    let Some(buttons) = buttons.as_object_mut() else {
        return;
    };
    buttons.retain(|_, button| {
        let action = button
            .as_object_mut()
            .and_then(|button| button.remove(crate::extension::REQUIRED_ACTION));
        match action.as_ref().and_then(Value::as_str) {
            Some(action) => rights.offers(entity, Right::Action(action)),
            None => true,
        }
    });
}

async fn site(State(_state): State<AppState>) -> Result<Json<Value>, ODataError> {
    info!("site");
    let ddic = _state.ddic();
    let rights = Rights::of(&_state).await?;
    // Eine Kachel ohne Leserecht wuerde nur zu einer Fehlermeldung fuehren.
    let visible: Vec<&App> = ddic
        .apps()
        .filter(|app| rights.offers(&app.main_entity(&ddic), Right::Read))
        .collect();
    let mut apps: HashMap<String, Value> = HashMap::new();
    for app in &visible {
        let app_json = json!({
            "sap.app":{
                "crossNavigation":{
                    "inbounds": inbounds(app, &ddic, false)
                },
                "id":app.name(),
                "subTitle":subtitle_of(app),
                "title":app.title()},
            "sap.flp":{ "type":"application"},
            "sap.platform.runtime":{ "componentProperties": {"url": format!("./apps/{}/", app.main_entity(&ddic).name())}},                                            
            "sap.ui":{"deviceTypes":{"desktop":true,"phone":true,"tablet":true}, "technology":"UI5"},
            "sap.ui5":{"componentName":app.name()}});
        let mut detail_json = app_json.clone();
        detail_json["sap.app"]["crossNavigation"]["inbounds"] = inbounds(app, &ddic, true);
        detail_json["sap.app"]["id"] = json!(format!("{}.detail", app.name()));
        detail_json["sap.platform.runtime"]["componentProperties"]["url"] =
            json!(format!("./apps/{}Detail/", app.main_entity(&ddic).name()));
        detail_json["sap.ui5"]["componentName"] = json!(format!("{}.detail", app.name()));
        apps.insert(app.name().to_string(), app_json);
        apps.insert(format!("{}.detail", app.name()), detail_json);
    }

    let mut viz: HashMap<String, Value> = HashMap::new();
    let mut viz_refs: HashMap<String, Value> = HashMap::new();
    let mut viz_order: Vec<String> = Vec::new();
    for app in &visible {
        let viz_json = json!({
            "businessApp": app.name(),
            "target": {
                "action": app.action(),
                "semanticObject": app.main_entity(&ddic).name()
            },
            "vizConfig": {
                "sap.app": {
                    "info": "",
                    "subTitle": subtitle_of(app),
                    "title": app.title()
                },
                // Die Kachel liest das Icon aus `sap.ui.icons.icon` (CDM-Adapter), nicht aus `sap.app`.
                "sap.ui": {
                    "icons": { "icon": icon_of(app) }
                },
                "sap.flp": {
                    "target": {
                        "appId": app.name(),
                        "inboundId": format!("{}-{}", app.main_entity(&ddic).name(), app.action())
                    }
                }
            },
            "vizType": "sap.ushell.StaticAppLauncher"
        });
        let viz_name = format!("{}-{}-viz", app.main_entity(&ddic).name(), app.action());
        viz.insert(viz_name.clone(), viz_json);
        viz_refs.insert(
            viz_name.clone(),
            json!({
                "id": viz_name,
                "vizId": viz_name
            }),
        );
        viz_order.push(viz_name.clone());
    }

    Ok(Json(json!({
      "_version": "3.1.0",
      "applications": apps,
      "menus": {
        "main": {
          "payload": {
            "menuEntries": [
              {
                "id": "home-space-entry",
                "target": {
                  "action": "openFLPPage",
                  "parameters": [
                    {
                      "name": "spaceId",
                      "value": "home-space"
                    },
                    {
                      "name": "pageId",
                      "value": "home-page"
                    }
                  ],
                  "semanticObject": "Launchpad"
                },
                "title": "Home",
                "type": "IBN"
              }
            ]
          }
        }
      },
      "pages": {
        "home-page": {
          "identification": {
            "id": "home-page",
            "title": "Home"
          },
          "payload": {
            "layout": {
              "sectionOrder": [
                "apps-section"
              ]
            },
            "sections": {
              "apps-section": {
                "default": true,
                "id": "apps-section",
                "layout": {
                  "vizOrder": viz_order
                },
                "locked": false,
                "preset": true,
                "title": "Applications",
                "visible": true,
                "viz": viz_refs
              }
            }
          }
        }
      },
      "site": {
        "identification": {
          "id": "local-flp-site",
          "title": "Local Fiori Launchpad"
        },
        "payload": {}
      },
      "systemAliases": {},
      "visualizations": viz,
      "vizTypes": {}
    })))
}
async fn init() -> impl IntoResponse {
    info!("static init.js");
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("../static/flp/init.js"),
    )
}

/// `sap.ui.loader.config`-Aufrufe fuer die UI5-Pfade der Erweiterungen.
/// Zusaetzliche Abhaengigkeiten fuer `sap.ui.define`, z. B. `, "video/ext/Format"`.
fn ui5_module_list(state: &AppState) -> String {
    crate::extension::ui5_modules(&state.extensions)
        .iter()
        .map(|m| {
            format!(
                ", {}",
                serde_json::to_string(m).expect("Modulname ist ein String")
            )
        })
        .collect()
}

fn ui5_path_config(state: &AppState) -> String {
    state
        .extensions
        .iter()
        .flat_map(|ext| ext.ui5_paths())
        .map(|(ns, url)| {
            format!(
                "sap.ui.loader.config({{ paths: {{ \"{}\": \"{}\" }} }});\n",
                ns.replace('.', "/"),
                url
            )
        })
        .collect()
}

pub async fn app_component_handler(
    Path(app): Path<String>,
    State(_state): State<AppState>,
) -> impl IntoResponse {
    debug!("Component.js for {}", app);

    let ddic = _state.ddic();
    let (main_key, detail) = split_detail(&app);
    let a = ddic
        .apps()
        .find(|x| x.main_entity(&ddic).name() == main_key)
        .unwrap();
    let cmp = if detail {
        format!("{}.detail", a.name())
    } else {
        a.name().to_string()
    };

    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        format!(
            r##"
// Namespace der App auf ihr Verzeichnis abbilden, damit UI5 Modul- und Preload-Pfade findet.
sap.ui.loader.config({{ paths: {{ "{cmp}": "/apps/{app}" }} }});
{ui5_paths}
sap.ui.define(["sap/fe/core/AppComponent"{modules}], function (AppComponent) {{
    "use strict";
	return AppComponent.extend("{cmp}.Component", {{ metadata: {{ manifest: "json" }} }});
}}); "##,
            cmp = cmp,
            app = app,
            ui5_paths = ui5_path_config(&_state),
            modules = ui5_module_list(&_state)
        ),
    )
}

/// LRep-Stub: UI5 fragt beim Start Aenderungs-Daten und Feature-Settings ab.
/// Ohne Antwort (404) oder mit falschem Content-Type meldet UI5 Fehler.
pub async fn lrep_settings() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        r#"{"isKeyUser":false,"isVariantSharingEnabled":false,"isAtoAvailable":false,"isAtoEnabled":false,"isProductiveSystem":true}"#,
    )
}

/// LRep-Stub fuer Flex-Aenderungen: keine Aenderungen vorhanden.
pub async fn lrep_flex_data() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        r#"{"changes":[],"contents":[]}"#,
    )
}

/// Kein Preload-Bundle vorhanden: leere Antwort statt 404, damit UI5 nicht
/// fehlschlaegt. Die Komponente laedt ihre Module einzeln.
pub async fn component_preload_handler() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        "// no preload bundle\n",
    )
}

/// Handler fuer i18n-Textdateien. Liefert leere Inhalte, damit UI5 nicht fehlschlaegt.
pub async fn i18n_handler(
    Path((app, language)): Path<(String, String)>,
    State(_state): State<AppState>,
) -> impl IntoResponse {
    let s = _state.internationalization.store(Some("Whatever"));
    info!("i18n app:{app} language:{language}");
    (
        [(header::CONTENT_TYPE, "application/text; charset=utf-8")],
        s,
    )
}
pub async fn app_manifest_handler(
    Path(app): Path<String>,
    State(_state): State<AppState>,
) -> Result<Json<Value>, Response> {
    let rights = Rights::of(&_state)
        .await
        .map_err(IntoResponse::into_response)?;
    debug!("manifest.json for {}", app);

    let ddic = _state.ddic();
    let (main_key, detail) = split_detail(&app);
    let a = ddic
        .apps()
        .find(|x| x.main_entity(&ddic).name() == main_key)
        .unwrap();
    let main_entity = a.main_entity(&ddic);
    let main_name = main_entity.name().to_string();
    let main_set = main_entity.setname();
    let list_target = format!("{}List", main_name);
    let object_target = format!("{}ObjectPage", main_name);

    let mut routes: Vec<Value> = Vec::new();
    routes.push(json!(
    {
      "name": list_target.clone(),
      "pattern": ":?query:",
      "target": list_target.clone()
    }));
    routes.push(json!(
      {
        "name": object_target.clone(),
        "pattern": format!("{}({{key}}):?query:", main_set.clone()),
        "target": [
          list_target.clone(),
          object_target.clone()
        ]
      }
    ));

    let mut targets: serde_json::Map<String, Value> = serde_json::Map::new();
    targets.insert(
        list_target.clone(),
        json!({
          "type": "Component",
          "id": list_target.clone(),
          // Without an explicit contextPattern the target inherits the deepest
          // context of the route (i.e. the sub item), see ObjectPage below.
          "contextPattern": "",
          "controlAggregation": "beginColumnPages",
          "name": "sap.fe.templates.ListReport",
          "options": {
            "settings": {
              "entitySet": main_set.clone(),
              "contextPath": format!("/{}", &main_set),
              "initialLoad": "Enabled",
              "controlConfiguration": list_control_configuration_with_extensions(&_state, a.name(), &main_entity, &rights),
              "navigation": {
                main_set.clone(): {
                  "detail": {
                    "route": object_target.clone()
                  }
                }
              },
              "variantManagement": "Page"
            }
          },
        }),
    );
    // Listenansichten (View-Leiste) in die ListReport-Settings einhaengen.
    if let Some(settings) = targets
        .get_mut(&list_target)
        .and_then(|t| t.get_mut("options"))
        .and_then(|o| o.get_mut("settings"))
        .and_then(|s| s.as_object_mut())
    {
        settings.extend(list_views_settings(
            &main_entity,
            &crate::extension::list_views(&_state.extensions, &main_name),
        ));
    }

    let mut object_navigation: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut object_controls: serde_json::Map<String, Value> = serde_json::Map::new();

    // Child pages follow the main ObjectPage: begin/mid for detail entry,
    // mid/end when a ListReport occupies the begin column.
    for rel in ddic
        .relationships()
        .filter(|r| r.one_opt().is_some() && r.many_opt().is_some() && r.one() == main_name)
    {
        // Navigation property as it exists in the EDMX (e.g. `_Fields`), NOT the
        // technical relationship name.
        let nav = rel.one_property().to_string();
        let child_entity = rel.many().to_string();
        // Unique per navigation: two relationships may point to the same child
        // entity (e.g. Entity/_One and Entity/_Many -> Relation).
        let child_object_target = format!("{}{}ObjectPage", main_name, nav.trim_start_matches('_'));

        routes.push(json!({
          "name": child_object_target,
          "pattern": format!("{}({{key}})/{}({{key2}}):?query:", main_set, nav),
          "target": [
            list_target,
            object_target,
            child_object_target
          ]
        }));

        let mut child_settings = json!({ "contextPath": format!("/{}/{}", main_set, nav) });
        let child_controls = crate::srv::related_action_fields(&ddic, &child_entity);
        if !child_controls.is_empty() {
            child_settings["controlConfiguration"] = Value::Object(child_controls);
        }

        targets.insert(
            child_object_target.clone(),
            json!({
              "contextPattern": format!("/{}({{key}})/{}({{key2}})", main_set, nav),
              "controlAggregation": if detail { "midColumnPages" } else { "endColumnPages" },
              "id": child_object_target,
              "name": "sap.fe.templates.ObjectPage",
              "options": {
                "settings": child_settings
              },
              "type": "Component"
            }),
        );
        debug!(
            "{}: sub object page {} -> {} ({})",
            main_name, nav, child_object_target, child_entity
        );

        // Spaltenbreiten der Tabellen auf der Object Page, bisher nur im Designer.
        if _state.sticky.is_some() {
            let tables = crate::srv::related_column_widths(&ddic, &main_name, &nav, &child_entity);
            for (line_item, columns) in tables {
                object_controls.insert(format!("{nav}/{line_item}"), columns);
            }
        }

        object_navigation.insert(
            nav,
            json!({
              "detail": {
                "route": child_object_target
              }
            }),
        );
    }

    targets.insert(
        object_target.clone(),
        json!({
            "type": "Component",
            "controlAggregation": "midColumnPages",
            // Pin this page to the main entity context. Otherwise the three
            // target route (list, object, sub object) binds the mid column to
            // the sub item context as well and the page requests main entity
            // properties (e.g. `plural`) on the child entity.
            "contextPattern": format!("/{}({{key}})", main_set),
            "id": object_target.clone(),
            "name": "sap.fe.templates.ObjectPage",
            "options": {
              "settings": {
                "entitySet": main_set.clone(),
                "contextPath": format!("/{}", &main_set),
                "navigation": Value::Object(object_navigation),
              }
            },
        }),
    );

    merge_table_settings(
        &mut object_controls,
        crate::srv::related_action_fields(&ddic, &main_name),
    );
    if !object_controls.is_empty() {
        targets[&object_target]["options"]["settings"]["controlConfiguration"] =
            Value::Object(object_controls);
    }

    // Erweiterungen (Custom Sections, ausgeblendete Facets) in die Object Page.
    if let Some(mut content) =
        crate::extension::object_page_content(&_state.extensions, &main_name)
    {
        if let Some(buttons) = content.pointer_mut("/header/actions") {
            offered_buttons(buttons, &rights, &main_entity);
        }
        if let Some(settings) = targets
            .get_mut(&object_target)
            .and_then(|t| t.get_mut("options"))
            .and_then(|o| o.get_mut("settings"))
            .and_then(|s| s.as_object_mut())
        {
            settings.insert("content".into(), content);
        }
    }

    // Detail-Einstieg: keine Liste, die Haupt-Object-Page beginnt in der ersten Spalte.
    if detail {
        routes.retain(|r| r["name"] != json!(list_target));
        for r in routes.iter_mut() {
            if let Some(arr) = r.get_mut("target").and_then(Value::as_array_mut) {
                arr.retain(|t| t != &json!(list_target));
            }
        }
        targets.remove(&list_target);
        if let Some(t) = targets.get_mut(&object_target) {
            t["controlAggregation"] = json!("beginColumnPages");
        }
    }
    let sem_app_id = if detail {
        format!("{}.detail", a.name())
    } else {
        a.name().to_string()
    };

    let sap_app = json!({
      "applicationVersion": {
        "version": "1.0.0"
      },
      "crossNavigation": {
        "inbounds": inbounds(a, &ddic, detail)
      },
      "dataSources": {
        "mainService": {
          "settings": {
            "odataVersion": "4.0"
          },
          "type": "OData",
          "uri": "/Service/"
        }
      },
      "description": "Fiori Elements List Report + Object Page",
      "i18n": "i18n/i18n.properties",
      "id": sem_app_id,
      "subTitle": subtitle_of(a),
      "title": a.title(),
      "type": "application"
    });
    let r = json!(
    {
      "_version": "1.65.0",
      "sap.app": sap_app,
      "sap.ui5": {
        "dependencies": {
          "libs": {
            "sap.f": {},
            "sap.fe.templates": {},
            "sap.m": {},
            "sap.ui.core": {}
          },
          "minUI5Version": "1.139.0",
          "modules": crate::extension::ui5_modules(&_state.extensions)
        },
        "extends": crate::extension::controller_extensions_manifest(&_state.extensions),
        "flexEnabled": false,
        "commands": {
          "DeleteEntry::ContextMenu": {}
        },
        "models": {
          "": {
            "dataSource": "mainService",
            "settings": {
              "autoExpandSelect": true,
              "earlyRequests": true,
              "operationMode": "Server"
            }
          },
          "@i18n": {
            "type": "sap.ui.model.resource.ResourceModel",
            "uri": "i18n/i18n.properties"
          }
        },
        "rootView": {
          "id": "appRootView",
          "type": "XML",
          "viewName": "sap.fe.core.rootView.Fcl"
        },
        "routing": {
          "config": {
            "controlAggregation": "beginColumnPages",
            "controlId": "appContent",
            "flexibleColumnLayout": {
              "defaultThreeColumnLayoutType": "ThreeColumnsMidExpanded",
              "defaultTwoColumnLayoutType": "TwoColumnsMidExpanded"
            },
            "routerClass": "sap.f.routing.Router"
          },
          "routes": routes,
          "targets": targets
        }
      }
    });

    Ok(Json(r))
}

/// Ansichten der ListReport-Seite aus den Listenansichten der Hauptentitaet.
///
/// Nur bei mehr als einer Ansicht: dann erscheint die Auswahl (View-Leiste) und
/// jede Ansicht zeigt ihr `UI.PresentationVariant#<name>` (bzw. unqualifiziert
/// fuer `default`). Mit einer oder keiner Ansicht bleibt die Seite unveraendert.
pub(crate) fn list_views_settings(
    entity: &EntitySpec,
    extra: &[Value],
) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    let views = entity.list_views();
    let mut ordered: Vec<&spec::ListView> = views.iter().filter(|v| v.is_default()).collect();
    ordered.extend(views.iter().filter(|v| !v.is_default()));
    let mut paths: Vec<Value> = ordered
        .iter()
        .map(|v| {
            let annotation_path = if v.is_default() {
                "com.sap.vocabularies.UI.v1.PresentationVariant".to_string()
            } else {
                format!(
                    "com.sap.vocabularies.UI.v1.PresentationVariant#{}",
                    v.name()
                )
            };
            json!({ "key": v.name(), "annotationPath": annotation_path })
        })
        .collect();
    paths.extend(extra.iter().cloned());
    if paths.len() <= 1 {
        return out;
    }
    out.insert("views".into(), json!({ "paths": paths }));
    out
}

/// Ergaenzt die Tabellen in `config` um die `tableSettings` aus `extra`.
fn merge_table_settings(
    config: &mut serde_json::Map<String, Value>,
    extra: serde_json::Map<String, Value>,
) {
    for (key, section) in extra {
        let target = config.entry(key).or_insert_with(|| json!({}));
        let Value::Object(settings) = &section["tableSettings"] else {
            continue;
        };
        for (name, value) in settings {
            target["tableSettings"][name] = value.clone();
        }
    }
}

/// Designer-Konfiguration plus Spalten und Buttons aus den Erweiterungen
/// (`Extension::list_columns`, `Extension::list_actions`).
fn list_control_configuration_with_extensions(
    state: &AppState,
    app_id: &str,
    spec: &EntitySpec,
    rights: &Rights,
) -> Value {
    let entity = spec.name();
    let mut config = list_control_configuration(state, app_id);
    if let Some(Value::Object(widths)) = crate::srv::list_column_widths(&state.ddic(), entity) {
        let root = config
            .as_object_mut()
            .expect("controlConfiguration ist ein Objekt");
        for (key, section) in widths {
            let target = root.entry(key).or_insert_with(|| json!({}));
            let Some(target) = target.as_object_mut() else {
                continue;
            };
            let Some(Value::Object(cols)) = section.get("columns") else {
                continue;
            };
            let existing = target.entry("columns").or_insert_with(|| json!({}));
            if let Some(existing) = existing.as_object_mut() {
                for (col, settings) in cols {
                    let slot = existing.entry(col.clone()).or_insert_with(|| json!({}));
                    if let (Some(slot), Some(settings)) =
                        (slot.as_object_mut(), settings.as_object())
                    {
                        slot.extend(settings.clone());
                    }
                }
            }
        }
    }
    merge_table_settings(
        config
            .as_object_mut()
            .expect("controlConfiguration ist ein Objekt"),
        crate::srv::list_action_fields(&state.ddic(), entity),
    );
    if let Some(columns) = crate::extension::list_columns(&state.extensions, entity) {
        let line_item = config
            .as_object_mut()
            .expect("controlConfiguration ist ein Objekt")
            .entry("@com.sap.vocabularies.UI.v1.LineItem")
            .or_insert_with(|| json!({}));
        if let Some(obj) = line_item.as_object_mut() {
            // Zusammenfuehren, falls Format-Overrides schon gesetzt sind.
            match (obj.get_mut("columns"), columns) {
                (Some(Value::Object(existing)), Value::Object(extra)) => existing.extend(extra),
                (_, columns) => {
                    obj.insert("columns".into(), columns);
                }
            }
        }
    }
    if let Some(mut actions) = crate::extension::list_actions(&state.extensions, entity) {
        offered_buttons(&mut actions, rights, spec);
        config["@com.sap.vocabularies.UI.v1.LineItem"]["actions"] = actions;
    }
    config
}

/// Zusatzkonfiguration der ListReport-Tabelle. Der Designer schreibt jede
/// Aenderung sofort in `ddic.json`; ein Veroeffentlichungs-Button entfaellt.
fn list_control_configuration(_state: &AppState, _app_id: &str) -> Value {
    json!({})
}

pub async fn app_handler(
    Path((app, path)): Path<(String, String)>,
    State(_state): State<AppState>,
) -> impl IntoResponse {
    debug!("{} {}", app, path);

    let ddic = _state.ddic();
    let a = ddic.apps().find(|x| x.main_entity(&ddic).name() == app);
    debug!("{:?}", a);

    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        "",
    )
}

pub async fn index() -> impl IntoResponse {
    info!("fetch static index");
    let out_format = r##"
        <!doctype html>
<html>
<head>
    <meta http-equiv="X-UA-Compatible" content="IE=edge" />
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>Local Fiori Launchpad</title>
    <link rel="icon" type="image/svg+xml" href="/favicon.svg"/>

    <script type="text/javascript">
        window["sap-ushell-config"] = {
            defaultRenderer: "fiori2",
            ushell: {
                spaces: {
                    enabled: true,
                    myHome: {
                        enabled: false
                    }
                },
                shell: {
                    enablePersonalization: false
                }
            },
            renderers: {
                fiori2: {
                    componentData: {
                        config: {
                            enableSearch: false,
                            rootIntent: "Shell-home"
                        }
                    }
                }
            },
            services: {
                CommonDataModel: {
                    adapter: {
                        config: {
                            siteDataUrl: "/flp/site.json"
                        }
                    }
                },
                // CDM platform has no UserInfoAdapter — use the local one
                UserInfo: {
                    adapter: {
                        module: "sap.ushell.adapters.local.UserInfoAdapter",
                        config: {}
                    }
                },
                Container: {
                    adapter: {
                        config: {
                            storageResourceRoot: "/"
                        }
                    }
                },
                // Use local Personalization adapter (localStorage-based)
                Personalization: {
                    adapter: {
                        module: "sap.ushell.adapters.local.PersonalizationAdapter",
                        config: {
                            storageResourceRoot: "/"
                        }
                    }
                },
                PersonalizationV2: {
                    adapter: {
                        module: "sap.ushell.adapters.local.PersonalizationAdapter",
                        config: {
                            storageResourceRoot: "/"
                        }
                    }
                }
            },
            ushellProperties: {
                "/core/companyLogo/url": "/logo.svg"
            }
        };
    </script>

    <script src="flp/init.js"></script>

    <script
        id="sap-ui-bootstrap"
        src="https://ui5.sap.com/1.153.0/resources/sap-ui-core.js"
        data-sap-ui-libs="sap.m, sap.ushell, sap.fe.templates, sap.f"
        data-sap-ui-async="true"
        data-sap-ui-preload="async"
        data-sap-ui-theme="sap_horizon"
        data-sap-ui-compatVersion="edge"
        data-sap-ui-language="de"
        data-sap-ui-bindingSyntax="complex"
        data-sap-ui-resourceroots='{
            "products.demo": "./"
        }'
        data-sap-ui-frameOptions="allow"
    ></script>

    <script>
        sap.ui.getCore().attachInit(function () {
            sap.ushell.Container.createRenderer("fiori2", true).then(function (oRenderer) {
                oRenderer.placeAt("content");
            });
        });
    </script>
</head>
<body class="sapUiBody" id="content"></body>
</html>
    "##;
    (
        // UI5 (ResizeHandler) registriert einen unload-Listener; ohne diese
        // Freigabe meldet der Browser eine Permissions-Policy-Verletzung.
        [(
            header::HeaderName::from_static("permissions-policy"),
            "unload=(self)",
        )],
        Html(out_format.to_string()),
    )
}
