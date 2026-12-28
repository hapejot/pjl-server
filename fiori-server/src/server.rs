//! Aufbau und Start des HTTP-Servers.
//!
//! Beide Binaries laufen durch diese Funktion. Was sie unterscheidet, ist
//! ausschliesslich die Herkunft von Dictionary und Schema:
//!
//!
//! |            | Designer (`--designer`)     | Laufzeit                     |
//! | ---------- | --------------------------- | ---------------------------- |
//! | Dictionary | eincompiliertes Metamodell  | `--model-root`               |
//! | Store      | `DdicStore` auf `ddic.json` | SQLite / PostgreSQL          |

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context;
use axum::{Router, routing::get};
use data_store::{DraftDataStore, Schema, SchemaSource, StaticSchema};
use postgres_relational_store::PostgresStore;
use spec::data_dictionary::DataDictionary;
use spec_schema::DdicSchemaSource;
use sqlite_relational_store::RelationalStore;
use tracing::{debug, info};

use crate::config::ServerConfig;
use crate::ddic_store::DdicStore;
use crate::extension::Extension;
use crate::hook::Extender;
use crate::{AppState, batch, flp, srv};

/// Server ohne Erweiterungen starten.
pub async fn run(config: ServerConfig) -> anyhow::Result<()> {
    run_with(config, Vec::new()).await
}

/// Server mit Erweiterungen (siehe `extension::Extension`) aufbauen und bis zum Abbruch bedienen.
pub async fn run_with(
    config: ServerConfig,
    mut extensions: crate::extension::Extensions,
) -> anyhow::Result<()> {
    let config = Arc::new(config);
    crate::status::hub().set_config(crate::status::config_json(&config));
    info!(
        "starting {} server{}",
        config.mode.label(),
        if config.designer { " (designer)" } else { "" }
    );

    // nur eine Prüfung für den Designer-Modus durchführen
    if config.designer {
        if let Some(uri) = &config.model_root {
            anyhow::ensure!(
                file_repo::file_path(uri).is_some(),
                "designer: MODEL_ROOT '{uri}' muss file:// sein (der Designer schreibt nur auf das Dateisystem)"
            );
        }
    }

    if config.roles {
        anyhow::ensure!(
            !config.admin_users.is_empty(),
            "ROLES braucht ADMIN_USERS, sonst kann niemand Rollen zuordnen"
        );
        if !config.auth_required {
            tracing::warn!(
                "ROLES ohne AUTH_REQUIRED: Anfragen ohne Benutzer-Header laufen als '{}'",
                spec::system_user::DEFAULT_USERNAME
            );
        }
    }

    let sources = crate::sources::resolve(&config).context("cannot resolve sources")?;
    let base = load_dictionary(&config, &sources)?;

    // Skripte zuletzt registriert: ihre Hooks liegen aussen und sehen jeden Request zuerst.
    if let Some(dir) = &sources.scripts {
        add_scripts(
            dir,
            &base,
            config.designer,
            &config.proxy_upstreams,
            &mut extensions,
        )?;
    }
    crate::extension::ensure_actions_bound(&base, &extensions)?;
    crate::proxy::ensure_scripts(&base, sources.scripts.as_ref().map(|dir| dir.repo.as_ref()))?;

    // Generische UI-Erweiterung aus den `ui`-Bloecken der ddic.json (Formate, ausgeblendete
    // Felder, App-Assets). Wird nach den Skripten eingetragen, damit sie nicht ueberschrieben werden.
    extensions.push(Arc::new(crate::ui_ext::UiExtension::new(
        &base,
        sources.ext.as_ref().map(|d| d.repo.clone()),
    )));
    if config.json_import {
        extensions.push(Arc::new(crate::json_import::service::JsonImportExtension::new(
            &base,
            jq_sandbox::Sandbox::current_exe(jq_sandbox::Limits::default())
                .context("cannot locate the server binary for JQ scripts")?,
        )));
    }
    if !config.designer {
        base.validate_roles(|entity, action| {
            crate::extension::find_action(&extensions, &entity.setname(), action).is_some()
        })
        .map_err(|e| anyhow::anyhow!("ungueltige Rolle: {e}"))?;
    }
    if config.roles {
        extensions.push(Arc::new(crate::access::RolesExtension::new(&base)));
    }
    let mut designer_store = None;
    let (inner, sqlite) = if config.designer {
        // Designer: Metamodell als Basis, Daten aus `ddic.json` (nur Dateisystem).
        let path = crate::sources::designer_path(&config)?;
        let store = DdicStore::open(&path)
            .with_context(|| format!("cannot open designer file '{}'", path.display()))?;
        info!("designer on '{}' (metamodel, file store)", path.display());
        let store = Arc::new(store);
        designer_store = Some(store.clone());
        (store as Arc<dyn DraftDataStore>, None)
    } else {
        let schema_source = schema_source(&config, &base)?;
        open_store(&config, schema_source).await?
    };
    // Benutzerverwaltung: Default User sicherstellen und den Akteur-Hook
    // innerhalb aller anderen Hooks legen (siehe `system_user`).
    let inner = if config.designer {
        inner
    } else {
        crate::system_user::ensure_default_user(inner.as_ref())
            .await
            .context("cannot prepare default user")?;
        let audited = base
            .entities()
            .iter()
            .filter(|e| e.is_audited())
            .map(|e| e.setname())
            .collect();
        Extender::new(
            inner,
            Arc::new(crate::system_user::SystemUserHook::new(audited)),
        )?
    };
    let store = wrap_store(inner, &extensions)?;

    if !config.designer {
        seed_value_lists(store.as_ref(), &base).await?;
        seed_entities(store.as_ref(), &base).await?;
        if config.roles {
            crate::access::warn_unknown_roles(store.as_ref(), &base).await?;
        }
    }
    let mut state = AppState::new(store, config.clone(), base).with_extensions(extensions);
    if let Some(store) = designer_store {
        state = state.with_sticky_sessions(store);
    }
    state.reload();
    crate::term3270::spawn(&config, &state);

    let app = router(state, &config, sources.fiori.clone());

    let addr = SocketAddr::from((config.bind, config.port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot bind {addr}"))?;
    info!("{} listening on http://{addr}", config.mode.label());
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    // Der SQLite-Store laeuft nur im Speicher. Nach dem Stopp der Anfragen
    // wird der Stand auf die Platte geschrieben, bevor der Prozess endet.
    // Postgres ist dauerhaft und braucht diesen Schritt nicht.
    if let Some(sqlite) = sqlite {
        sqlite
            .persist()
            .context("cannot persist store on shutdown")?;
        info!("store persisted to '{}'", config.data_dir.display());
    }
    Ok(())
}

/// Skripte beider Sprachen als Erweiterungen anhaengen, aus Verzeichnis oder ZIP.
fn add_scripts(
    dir: &crate::sources::DirRef,
    base: &DataDictionary,
    designer: bool,
    upstreams: &crate::proxy::Upstreams,
    extensions: &mut crate::extension::Extensions,
) -> anyhow::Result<()> {
    if has_scripts(dir, "", ".st")? {
        let hooks = match &dir.fs_dir {
            Some(path) => smalltalk_hooks::SmalltalkHooks::load(path),
            None => smalltalk_hooks::SmalltalkHooks::load_from(dir.repo.clone()),
        }
        .with_context(|| format!("cannot load Smalltalk scripts '{}'", dir.label))?;
        // Wie in `AppState::new`: Der Designer arbeitet ohne Entwuerfe.
        let mut script_ddic = base.clone();
        if designer {
            script_ddic.disable_drafts();
        }
        let smalltalk_extension =
            crate::smalltalk::SmalltalkExtension::new(hooks).with_actions(&script_ddic)?;
        for action in smalltalk_extension.actions() {
            anyhow::ensure!(
                crate::extension::find_action(extensions, &action.set, &action.name).is_none(),
                "{}: Aktion '{}' ist bereits registriert",
                action.set,
                action.name
            );
        }
        if let Some(proxies) = smalltalk_extension.proxies(upstreams)? {
            extensions.push(Arc::new(proxies));
        }
        extensions.push(Arc::new(smalltalk_extension));
    }
    if has_scripts(dir, "", ".rhai")? || has_scripts(dir, "components", ".rhai")? {
        let hooks = match &dir.fs_dir {
            Some(path) => script_hooks::ScriptHooks::load(path),
            None => script_hooks::ScriptHooks::load_from(dir.repo.clone(), dir.label.clone()),
        }
        .with_context(|| format!("cannot load scripts '{}'", dir.label))?;
        crate::script::bind_components(&hooks, base)
            .with_context(|| format!("components in '{}'", dir.label))?;
        let script_extension = crate::script::ScriptExtension::new(hooks).with_actions(base)?;
        for action in script_extension.actions() {
            anyhow::ensure!(
                crate::extension::find_action(extensions, &action.set, &action.name).is_none(),
                "{}: Aktion '{}' ist bereits registriert",
                action.set,
                action.name
            );
        }
        extensions.push(Arc::new(script_extension));
    }
    Ok(())
}

/// Gibt es im Skriptverzeichnis (oder in `sub`) Dateien mit dieser Endung?
fn has_scripts(dir: &crate::sources::DirRef, sub: &str, suffix: &str) -> anyhow::Result<bool> {
    if !dir.repo.exists(sub) {
        return Ok(false);
    }
    let names = dir
        .repo
        .list(sub)
        .with_context(|| format!("cannot list scripts '{}'", dir.label))?;
    Ok(names.iter().any(|name| name.ends_with(suffix)))
}

/// Wartet auf SIGINT (Ctrl+C) oder SIGTERM (z. B. `docker stop`).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => info!("shutdown: SIGINT"),
        _ = terminate => info!("shutdown: SIGTERM"),
    }
}

/// Stammdaten-Startzeilen (`EntitySpec.seed`) einspielen.
///
/// Nur wenn das EntitySet leer ist: vorhandene Daten bleiben unangetastet. Die Zeilen
/// werden direkt aktiv angelegt, Kompositions-Eltern vor ihren Kindern.
async fn seed_entities(store: &dyn DraftDataStore, ddic: &DataDictionary) -> anyhow::Result<()> {
    use odata::query::ODataQuery;

    let mut pending: Vec<_> = ddic
        .entities()
        .into_iter()
        .filter(|entity| !entity.seed().is_empty())
        .collect();
    while !pending.is_empty() {
        let next = pending
            .iter()
            .position(|entity| {
                !ddic.relationships().any(|relationship| {
                    relationship.is_owned()
                        && relationship.many_opt() == Some(entity.name())
                        && pending
                            .iter()
                            .any(|parent| relationship.one_opt() == Some(parent.name()))
                })
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "cannot seed cyclic composition dependencies: {}",
                    pending
                        .iter()
                        .map(|entity| entity.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        let entity = pending.remove(next);
        let set = entity.setname();
        let existing = store
            .get_collection(&set, &ODataQuery::new())
            .await
            .map_err(|e| anyhow::anyhow!("cannot read {set}: {e}"))?;
        if !existing.is_empty() {
            continue;
        }
        for (index, row) in entity.seed().iter().enumerate() {
            let mut data = serde_json::to_value(row)?;
            data["IsActiveEntity"] = serde_json::Value::Bool(true);
            store
                .create_entity(&set, &data)
                .await
                .map_err(|e| anyhow::anyhow!("cannot seed {set} row {}: {e}", index + 1))?;
        }
        info!("{} seed rows loaded into {set}", entity.seed().len());
    }
    Ok(())
}

/// Festwerte aus `ddic.json` in die Listen-Entitäten schreiben (je Liste ein Set
/// `{Liste}Set`). IDs sind deterministisch (`value_list::entry_id`), Verweise aus
/// Fremdschluesseln bleiben also ueber Neustarts gueltig. Vorhandene Eintraege
/// werden aktualisiert statt geloescht; geloescht wird nur, was nicht mehr in der
/// Liste steht.
pub async fn seed_value_lists(
    store: &dyn DraftDataStore,
    ddic: &DataDictionary,
) -> anyhow::Result<()> {
    use data_store::EntityKey;
    use odata::query::ODataQuery;
    use serde_json::json;
    use spec::value_list::{CODE_FIELD, LABEL_FIELD, SORT_FIELD};
    use std::collections::{HashMap, HashSet};

    if ddic.value_lists().is_empty() {
        return Ok(());
    }
    ddic.validate_value_lists()
        .map_err(|e| anyhow::anyhow!("value lists: {e}"))?;
    let mut count = 0;
    for list in ddic.value_lists() {
        let set = format!("{}Set", list.name());
        let existing = store
            .get_collection(&set, &ODataQuery::new())
            .await
            .map_err(|e| anyhow::anyhow!("cannot read {set}: {e}"))?;
        let wanted: HashSet<data_store::key::KeyValue> = list
            .values()
            .iter()
            .map(|v| value_entry_key(list, v.code()))
            .collect();
        // Alle Saetze je ID (aktiv und Entwurf).
        let mut by_id: HashMap<data_store::key::KeyValue, Vec<_>> = HashMap::new();
        for r in existing {
            by_id.entry(r.id()).or_default().push(r);
        }
        for (id, rows) in &by_id {
            if wanted.contains(id) {
                continue;
            }
            for r in rows {
                store
                    .delete_entity(&set, &EntityKey::new(r.id(), r.is_active_entity()))
                    .await
                    .map_err(|e| anyhow::anyhow!("cannot remove stale entry in {set}: {e}"))?;
            }
        }
        for v in list.values() {
            let id = value_entry_key(list, v.code());
            let rows = by_id.get(&id).map(Vec::as_slice).unwrap_or(&[]);
            let active = rows.iter().find(|r| r.is_active_entity());
            let wanted_data =
                json!({LABEL_FIELD: v.label(), CODE_FIELD: v.code(), SORT_FIELD: v.sort()});
            match active {
                Some(record) => {
                    let unchanged = record.get(LABEL_FIELD) == Some(json!(v.label()))
                        && record.get(CODE_FIELD) == Some(json!(v.code()))
                        && record.get(SORT_FIELD) == Some(json!(v.sort()));
                    if !unchanged {
                        store
                            .patch_entity(&set, &EntityKey::new(id, true), &wanted_data)
                            .await
                            .map_err(|e| anyhow::anyhow!("cannot update {set}: {e}"))?;
                    }
                    // Entwuerfe aus frueheren Starts verwerfen.
                    for r in rows.iter().filter(|r| !r.is_active_entity()) {
                        store
                            .delete_entity(&set, &EntityKey::new(r.id(), false))
                            .await
                            .map_err(|e| anyhow::anyhow!("cannot remove draft in {set}: {e}"))?;
                    }
                }
                None => {
                    let mut data = wanted_data;
                    data["ID"] = json!(id.to_string());
                    let created = store
                        .create_entity(&set, &data)
                        .await
                        .map_err(|e| anyhow::anyhow!("cannot seed {set}: {e}"))?;
                    // Listen mit eigenem Code-Schluessel haben keine Entwuerfe (Validierung in
                    // spec); alle anderen werden wie bisher als Entwurf angelegt und aktiviert.
                    if !list.code_key() {
                        store
                            .draft_activate(&set, &EntityKey::new(created.id(), false))
                            .await
                            .map_err(|e| anyhow::anyhow!("cannot activate {set}: {e}"))?;
                    }
                }
            }
            count += 1;
        }
    }
    info!("{count} value list entries loaded");
    Ok(())
}

/// Schluessel eines Festwerts: der Code bei Code-Listen, sonst die stabile UUID.
pub(crate) fn value_entry_key(list: &spec::ValueList, code: &str) -> data_store::key::KeyValue {
    if list.code_key() {
        data_store::key::KeyValue::Text(code.to_string())
    } else {
        data_store::key::KeyValue::Uuid(spec::value_list::entry_id(&list.id(), code))
    }
}

/// Ausgangs-Dictionary bestimmen.
///
/// Der Designer kennt sein Modell selbst. Die Laufzeit hat ohne Exportdatei
/// nichts zu tun und bricht deshalb mit einem Hinweis ab, statt mit einem
/// leeren Launchpad zu starten.
fn load_dictionary(
    config: &ServerConfig,
    sources: &crate::sources::Sources,
) -> anyhow::Result<DataDictionary> {
    if config.designer {
        // Der Designer zeigt sein eincompiliertes Metamodell; die Daten liegen im Store.
        let mut ddic = DataDictionary::new();
        ddic.disable_drafts();
        return Ok(ddic);
    }
    let file = &sources.ddic;
    info!("loading ddic from {}", file.label);
    debug!("file: {:?}", file.fs_path);
    let value = match &file.fs_path {
        Some(path) => crate::ddic_file::load_files(path)?.0,
        None => crate::ddic_packages::load(file.repo.as_ref(), &file.rel)?.0,
    };
    let mut ddic: DataDictionary = serde_json::from_value(value)
        .with_context(|| format!("'{}' is not a valid data dictionary", file.label))?;
    // Vor der Benutzerverwaltung, damit auch diese Entitaet Audit-Felder bekommt.
    if config.json_import {
        ddic.inject_json_import()
            .map_err(|e| anyhow::anyhow!("'{}': {e}", file.label))?;
    }
    // Nach dem Import, damit die neuen Entitaeten dort keine moeglichen Ziele sind.
    if config.roles {
        ddic.inject_organization()
            .map_err(|e| anyhow::anyhow!("'{}': {e}", file.label))?;
    }
    // Benutzerverwaltung direkt nach dem Einlesen (nur im Speicher).
    ddic.inject_system_user();
    let mut ddic = match &sources.overlay {
        Some(overlay_file) => {
            info!("applying ddic overlay {}", overlay_file.label);
            let overlay = crate::overlay::load(overlay_file)?;
            crate::overlay::apply(ddic, &overlay)
                .with_context(|| format!("ddic overlay '{}'", overlay_file.label))?
        }
        None => ddic,
    };

    ddic.validate_relationships()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltige Beziehung: {e}", file.label))?;
    // Komponenten (z. B. Zeitraum) expandieren: Felder, Nebenwirkungen, Ausblendung.
    ddic.expand_components()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltige Komponente: {e}", file.label))?;
    // Festwertlisten: Listen-Entitäten erzeugen und Atome im Speicher zu Lookups
    // machen (vor dem Schema, damit die Spalten dort stehen).
    ddic.apply_value_list_lookups()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltige Festwertliste: {e}", file.label))?;
    // Erst jetzt: ein Feld mit Festwertliste ist kein Textfeld mehr.
    ddic.validate_search_fields()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltige Suchfelder: {e}", file.label))?;
    ddic.validate_title_fields()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltiges Titelfeld: {e}", file.label))?;
    ddic.validate_filter_defaults()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltige Filtervorbelegung: {e}", file.label))?;
    ddic.validate_action_conditions()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltige Aktion: {e}", file.label))?;
    ddic.facet_searches()
        .map_err(|e| anyhow::anyhow!("'{}': ungueltige Facettensuche: {e}", file.label))?;
    info!(
        "dictionary '{}': {} entities, {} apps",
        file.label,
        ddic.entities().len(),
        ddic.apps().count()
    );
    {
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("cannot create data dir '{}'", config.data_dir.display()))?;
        let path = config.data_dir.join("active-ddic.json");
        let f = std::fs::File::create(&path)
            .with_context(|| format!("cannot create active dictionary '{}'", path.display()))?;
        serde_json::to_writer_pretty(f, &ddic)
            .with_context(|| format!("cannot write active dictionary '{}'", path.display()))?;
    }
    Ok(ddic)
}

/// Schema entweder aus der Datei nehmen oder aus dem Dictionary ableiten.
///
/// Das Ableiten ist der Normalfall und der Grund, warum modellierte
/// Entitäten in der Laufzeit ueberhaupt Tabellen bekommen: der
/// `RelationalStore` legt beim Start alles an, was im Schema steht und in der
/// Datenbank fehlt.
fn schema_source(
    config: &ServerConfig,
    base: &DataDictionary,
) -> anyhow::Result<Arc<dyn SchemaSource>> {
    if let Some(path) = &config.schema {
        let schema = Schema::load(path)
            .with_context(|| format!("cannot read schema '{}'", path.display()))?;
        for entity in base.entities() {
            let set = schema.set(&entity.setname())?;
            anyhow::ensure!(
                set.draft_enabled == entity.draft_enabled(),
                "{}: Draft-Modus in Dictionary und Speicher-Schema stimmt nicht ueberein",
                entity.name()
            );
            let keys: Vec<&str> = set
                .key_columns()
                .iter()
                .map(|column| column.name.as_str())
                .collect();
            anyhow::ensure!(
                keys == entity.key_names(),
                "{}: Schluessel in Dictionary und Speicher-Schema stimmen nicht ueberein",
                entity.name()
            );
        }
        info!(
            "schema '{}': {} sets",
            path.display(),
            schema.sets().count()
        );
        return Ok(Arc::new(StaticSchema::new(schema)));
    }
    let mut activated = base.clone();
    activated.activate();
    let source = DdicSchemaSource::new(&activated)
        .context("the data dictionary does not yield a valid storage schema")?;
    info!("schema derived from the dictionary");
    Ok(Arc::new(source))
}

/// Oeffnet den Store. Ist `STORE_PG_URL` gesetzt, laeuft er in PostgreSQL;
/// sonst im SQLite-Speicher unter `DATA_DIR`.
///
/// Der zweite Rueckgabewert ist nur beim SQLite-Store gesetzt, weil nur der
/// den Stand beim Beenden auf die Platte schreiben muss.
async fn open_store(
    config: &ServerConfig,
    schema: Arc<dyn SchemaSource>,
) -> anyhow::Result<(Arc<dyn DraftDataStore>, Option<Arc<RelationalStore>>)> {
    if let Some(url) = &config.store_pg_url {
        let store = PostgresStore::connect(url, schema)
            .await
            .context("cannot open postgres store (STORE_PG_URL)")?;
        info!("store in PostgreSQL (persistent, no local file)");
        return Ok((Arc::new(store), None));
    }
    std::fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("cannot create data dir '{}'", config.data_dir.display()))?;
    let store = RelationalStore::open(config.data_dir.clone(), schema)
        .await
        .with_context(|| format!("cannot open store '{}'", config.data_dir.display()))?;
    info!(
        "store at '{}' (in-memory, persisted on shutdown)",
        config.data_dir.display()
    );
    let store = Arc::new(store);
    Ok((store.clone(), Some(store)))
}

/// Haengt die Erweiterungs-Hooks um den Store.
pub(crate) fn wrap_store(
    store: Arc<dyn DraftDataStore>,
    extensions: &crate::extension::Extensions,
) -> anyhow::Result<Arc<dyn DraftDataStore>> {
    // Erweiterungs-Hooks: der zuletzt umhuellende Hook sieht den Request zuerst.
    // Damit `before` in Registrierungsreihenfolge laeuft, wird rueckwaerts gewickelt.
    let hooks: Vec<_> = extensions.iter().flat_map(|ext| ext.hooks()).collect();
    Ok(Extender::chain(store, hooks.into_iter().rev()))
}

pub(crate) fn router(
    state: AppState,
    config: &ServerConfig,
    fiori: Arc<dyn file_repo::FileRepository>,
) -> Router {
    let identity_config = std::sync::Arc::new(config.clone());
    let mut app = Router::new()
        .nest("/Service/", batch::router(srv::router(), state.clone()))
        .nest("/flp/", flp::router())
        .route("/apps/{app}/Component.js", get(flp::app_component_handler))
        .route("/apps/{app}/manifest.json", get(flp::app_manifest_handler))
        .route("/ddic/diagram", get(crate::ddic_diagram::index))
        .route("/ddic/diagram.js", get(crate::ddic_diagram::script))
        .route("/ddic/diagram.json", get(crate::ddic_diagram::model))
        .route(
            "/apps/{app}/Component-preload.js",
            get(flp::component_preload_handler),
        )
        .route("/apps/{app}/i18n/{language}", get(flp::i18n_handler))
        .route("/", get(flp::index))
        .merge(crate::status::router())
        .route("/sap/bc/lrep/flex/settings", get(flp::lrep_settings))
        .route("/sap/bc/lrep/flex/data/{*rest}", get(flp::lrep_flex_data))
        .with_state(state.clone());
    for ext in state.extensions.iter() {
        app = app.merge(ext.routes(state.clone()));
    }
    if config.roles {
        // Vor dem Fallback: Statische Dateien darf jeder laden.
        app = app.layer(axum::middleware::from_fn_with_state(
            crate::access::routes::Gate::new(state),
            crate::access::routes::check,
        ));
    }
    app.fallback(crate::repo_serve::fallback(fiori))
        .layer(axum::middleware::from_fn_with_state(
            identity_config,
            crate::auth::identity,
        ))
        .layer(axum::middleware::from_fn(crate::status::count_requests))
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_store::{DataStore, EntityKey};
    use std::io::Write;

    #[test]
    fn scripts_of_both_languages_load_from_zip() {
        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut buffer);
        for (name, text) in [
            ("scripts/A.st", "PjlEntity subclass: A [ action_go: ctx [ ^ctx ] ]"),
            ("scripts/B.rhai", "fn action_go(ctx) { ctx }"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let repo: Arc<dyn file_repo::FileRepository> = Arc::new(
            file_repo::ZipRepository::from_bytes(buffer.into_inner().into(), &Default::default())
                .unwrap(),
        );
        let dir = crate::sources::DirRef {
            repo: file_repo::scoped(repo, "scripts").unwrap(),
            fs_dir: None,
            label: "zip".into(),
        };
        let entity = |name: &str| {
            json!({"name": name, "package": "test", "type_name_plural": name, "fields": [],
                "actions": [{"name": "go", "label": "Go"}]})
        };
        let base: DataDictionary = serde_json::from_value(json!({
            "packages": [{"name": "test"}], "entities": [entity("A"), entity("B")],
            "relationships": [], "apps": []
        }))
        .unwrap();

        let mut extensions = Vec::new();
        add_scripts(&dir, &base, false, &Default::default(), &mut extensions).unwrap();

        crate::extension::ensure_actions_bound(&base, &extensions).unwrap();
        assert_eq!(extensions.len(), 2);
    }
    use serde_json::json;

    #[tokio::test]
    async fn seed_entities_loads_active_compositions_in_dependency_order() {
        let order_id = "10000000-0000-4000-8000-000000000001";
        let operation_id = "20000000-0000-4000-8000-000000000001";
        let confirmation_id = "30000000-0000-4000-8000-000000000001";
        let model = json!({
            "packages": [{"name": "test"}],
            "entities": [
                {
                    "name": "Order", "package": "test", "type_name_plural": "Orders",
                    "fields": [{"Atom": {"name": "name", "label": "Name", "edm_type": "Edm.String"}}],
                    "seed": [{"ID": order_id, "name": "Original", "IsActiveEntity": false}]
                },
                {
                    "name": "Operation", "package": "test", "type_name_plural": "Operations",
                    "fields": [],
                    "seed": [{"ID": operation_id, "order_ID": order_id}]
                },
                {
                    "name": "Confirmation", "package": "test", "type_name_plural": "Confirmations",
                    "fields": [],
                    "seed": [{"ID": confirmation_id, "operation_ID": operation_id}]
                },
                {
                    "name": "Catalog", "package": "test", "type_name_plural": "Catalogs",
                    "draft_enabled": false, "fields": [], "seed": [{}]
                }
            ],
            "relationships": [
                {"name": "order_operations", "package": "test", "one": "Order",
                    "one_field": "_Operations", "many": "Operation", "many_property": "order", "owned": true},
                {"name": "operation_confirmations", "package": "test", "one": "Operation",
                    "one_field": "_Confirmations", "many": "Confirmation", "many_property": "operation", "owned": true}
            ],
            "apps": []
        });

        for reverse in [false, true] {
            let mut model = model.clone();
            if reverse {
                model["entities"].as_array_mut().unwrap().reverse();
            }
            let ddic: DataDictionary = serde_json::from_value(model).unwrap();
            let mut active = ddic.clone();
            active.activate();
            let schema = spec_schema::schema_from_ddic(&active).unwrap();
            let store = RelationalStore::open_in_memory(Arc::new(StaticSchema::new(schema)))
                .await
                .unwrap();

            seed_entities(&store, &ddic).await.unwrap();

            for set in ["OrderSet", "OperationSet", "ConfirmationSet", "CatalogSet"] {
                let rows = store
                    .get_collection(set, &odata::query::ODataQuery::new())
                    .await
                    .unwrap();
                assert_eq!(rows.len(), 1, "{set}, reverse={reverse}");
                assert!(rows[0].is_active_entity(), "{set}");
                assert!(rows[0].draft_admin_data().is_none(), "{set}");
            }
            let key = EntityKey::new_active(order_id);
            store
                .patch_entity("OrderSet", &key, &json!({"name": "Changed"}))
                .await
                .unwrap();
            seed_entities(&store, &ddic).await.unwrap();
            let order = store
                .read_entity("OrderSet", &key, &odata::query::ODataQuery::new())
                .await
                .unwrap();
            assert_eq!(order.get("name"), Some(json!("Changed")));
        }
    }

    #[test]
    fn active_dictionary_is_written_to_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ServerConfig::defaults(crate::config::ServerMode::Runtime);
        config.model_root = Some(dir.path().to_string_lossy().into_owned());
        config.data_dir = dir.path().join("data");
        std::fs::write(
            dir.path().join("ddic.json"),
            r#"{"packages":[],"entities":[],"relationships":[],"apps":[]}"#,
        )
        .unwrap();
        let sources = crate::sources::resolve(&config).unwrap();

        let ddic = load_dictionary(&config, &sources).unwrap();

        let exported: serde_json::Value = serde_json::from_slice(
            &std::fs::read(config.data_dir.join("active-ddic.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(exported, serde_json::to_value(ddic).unwrap());
    }
}
