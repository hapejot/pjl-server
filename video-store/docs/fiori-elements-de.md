# video-store: Von der Postgres-Datenbank zur Fiori-Elements-Oberfläche

Stand: aus dem Quellcode abgeleitet (`video-store/`, `spec/`, `spec-schema/`, `fiori-server/`).
Dieses Dokument beschreibt den **Ist-Zustand** und die **vorhandenen Erweiterungspunkte**.
Neue Erweiterungen werden später separat definiert.

---

## 1. Überblick

Die Video-Datenbank (Postgres) wird ohne handgeschriebene Modelle, ohne Code-Generierung
für die UI und ohne eigene UI-Anwendung in eine laufende Fiori-Elements-App überführt.
Die Oberfläche entsteht vollständig aus Metadaten:

```
Postgres-Katalog
   │  video-ddic  (NOTFALL: introspect + map::build_model, nicht im Image)
   ▼
ddic.json  ── Data Dictionary (Packages, Entities, Relationships, Apps, ui-Bloecke)
   │          wird von Hand gepflegt, Datenstruktur ist stabil
   │
   ├── video-import  (Zeilen -> RelationalStore / SQLite)
   │
   ▼
pjl-runtime --model-root <modellverzeichnis> --data-dir <dir>
   ├── /Service/$metadata     EDMX mit Annotationen (UI.*, Common.*, Capabilities)
   ├── /Service/<Set>         OData-V4-CRUD inkl. Drafts
   ├── /apps/Video/manifest.json   Fiori-Elements-Manifest (ListReport + ObjectPage)
   ├── /apps/Video/Component.js
   └── /flp/ , /              Launchpad (Shell-Start, Kachel "Videos")
```

Im Betrieb sind nur noch Datentransfer-Werkzeuge im Einsatz. `video-ddic` ist kein Teil des
Ablaufs mehr; `ddic.json` wird von Hand gepflegt.

| Phase                | Dienst    | Aufgabe                                                                                                       |
| -------------------- | --------- | ------------------------------------------------------------------------------------------------------------- |
| Datentransfer        | `migrate` | `video-import` schreibt die Zeilen aus der Quelldatenbank in den Store. Idempotent über `.migrated`-Marker.  |
| Laufzeit (dauerhaft) | `runtime` | `pjl-runtime` liest `ddic.json` und den Store, liefert OData und die Fiori-App.                               |

Hinweis: `video-store/docker/migrate.sh` ist im Repository nicht vorhanden. Der Dienst `migrate`
muss daher mit `video-import` direkt definiert werden, falls er nicht mehr in `compose.yaml` steht.

Die Quelldatenbank wird nur lesend benutzt.

---

## 2. Schritt 1: Katalog lesen (`video-store/src/introspect.rs`)

`video-ddic` (Notfall) liest über `tokio-postgres` den Katalog: Tabellen, Spalten (`udt`, `nullable`,
Länge, Precision/Scale), Primärschlüssel, Fremdschlüssel inklusive `ON DELETE`-Regel.
Ergebnis ist ein `PgCatalog`. Ein Neulauf verwirft alle `ui`-Blöcke in `ddic.json`.

Die Datei `video-store/ddic.json` ist das Modell; sie enthält aktuell
**34 Entitäten, 33 Relationships, 1 App** im Package `video`.

---

## 3. Schritt 2: Abbildung auf das Data Dictionary (`video-store/src/map.rs`)

`map::build_model` ist die **einzige Quelle der Wahrheit**. `ddic.json` und der Import
verwenden dieselben Regeln.

### 3.1 Tabelle -> Entität

| Regel | Beispiel |
|---|---|
| Entität = Singular in PascalCase (`singular()` + `pascal()`) | `videos` -> `Video` |
| Entity-Set = `{Entität}Set` | `VideoSet` |
| Paket = `video` (`PACKAGE`) | alle Entitäten |
| Singularisierung nur am letzten Segment | `label_categories` -> `LabelCategory`, `faces` -> `Face`, `emb_dinov2` bleibt |

### 3.2 Spalten -> Felder (Atoms)

Typabbildung in `atom_for()`:

| Postgres (`udt`) | EDM-Typ |
|---|---|
| `text`, `varchar`, `bpchar`, `name` | `Edm.String` (mit `MaxLength`) |
| `int2`, `int4` / `int8` | `Edm.Int32` / `Edm.Int64` |
| `float4`, `float8` | `Edm.Double` |
| `numeric` | `Edm.Decimal` (Precision/Scale) |
| `bool` | `Edm.Boolean` |
| `uuid` | `Edm.Guid` |
| `timestamp(tz)` | `Edm.DateTimeOffset` |
| `date` | `Edm.Date` |
| `bytea` | `Edm.Binary` (Quelle Hex-Text, Ablage Base64) |
| `jsonb`, `json`, Enums, `vector(n)` | `Edm.String` (Text, `TODO(pg-backend)`) |

### 3.3 Primärschlüssel -> `ID`

| `KeyMode` | Bedingung | Ergebnis |
|---|---|---|
| `Uuid` | einzelner `uuid`-PK | `ID` = Quell-ID unverändert |
| `Legacy` | einzelner Nicht-UUID-PK | `ID` = UUIDv5(Tabelle, Schlüssel), Original als Feld `legacy_id` |
| `Synth` | zusammengesetzt oder fehlend | `ID` = UUIDv5 über alle PK-Werte bzw. die ganze Zeile |

Die UUIDv5-Namespace-Konstante `KEY_NAMESPACE` macht den Import wiederholbar ohne Mapping-Tabelle.

### 3.4 Name-Feld (`name`)

Jede Entität bekommt ein Feld `name`:

1. vorhandene Spalte `name` hat Vorrang,
2. sonst Eintrag in `NAME_SOURCE`: `videos.file_name`, `scenes.title`,
3. sonst wird `name` aus den Schlüsselspalten (bzw. FK-Spalten) abgeleitet.

### 3.5 Fremdschlüssel -> Relationships und Navigation

Jede FK-Beziehung wird zu einer `Relationship` mit Namen `{kind}_{spalte}`, z. B.
`video_tags_video_id`. Daraus entstehen:

* auf der Kindseite: Navigation ohne `_`, Name aus `nav_name()`: `video_id` -> `video`
  (Feld `video_ID` als Speicherspalte),
* auf der Elternseite: Sammelnavigation `collection_nav()`: `_VideoTags`.

**Komposition vs. Assoziation** (`choose_compositions()`):

* Komposition, wenn die Constraint `ON DELETE CASCADE` ist **und** die Spalte `NOT NULL` ist.
  Pro Kind höchstens eine Komposition (das Schema erlaubt nur einen Elternteil).
* Sonst Assoziation.
* Overrides: `FORCE_COMPOSITION` (`video_jobs.agent_id`), `FORCE_ASSOCIATION` (`video_jobs.video_id`).

**Implizite FKs** ohne DB-Constraint stehen fest in `IMPLICIT_FKS` (z. B. `videos.scene_id -> scenes`,
`emb_images.video_id -> videos`, `actor_tag_map.tag_id -> actor_tags`).

### 3.6 Ergebnis-Beispiele aus `ddic.json`

| Relationship | Eltern -> Kind | Kind-Rolle |
|---|---|---|
| `videos_agent_id` | Agent -> Video | Komposition |
| `video_tags_video_id` | Video -> VideoTag | Komposition |
| `video_tags_tag_id` | Tag -> VideoTag | Assoziation |
| `video_jobs_video_id` | Video -> VideoJob | Assoziation (Override) |
| `videos_scene_id` | Scene -> Video | Assoziation (implizit) |

---

## 4. Schritt 3: App-Definition

In `build_model` wird genau eine App angelegt:

```rust
App::new("videos", "Videos", "Video", Some("List Videos"), None, Package::new("video"))
```

Die App ist an die Hauptentität `Video` gebunden. Der Name `videos` erscheint als
`sap.app.id`, der Titel als Kachel im Launchpad.

Die App wird in `fiori-server/src/flp.rs` über `ddic.apps()` gefunden. Das Manifest
wird **zur Laufzeit** pro Request erzeugt (`app_manifest_handler`), nicht gespeichert.

---

## 5. Schritt 4: Speicherschema und Import

* `Model::schema()` leitet über `spec-schema::schema_from_ddic` das Speicherschema ab.
  Schlägt das fehl, wird das Modell **nicht** erzeugt (`build_model` validiert am Ende).
* `video-import` legt einen **frischen** `RelationalStore` (`sqlite-relational-store`) an
  und schreibt die Zeilen Parent-vor-Kind (`import::records_for_table`).
* Der Zielordner muss leer sein; ein zweiter Lauf scheitert an den Primärschlüsseln.

Verlorene Informationen (nicht im DDIC abbildbar, laut `lib.rs`): `NOT NULL`, `UNIQUE`,
`CHECK`, Performance-Indizes, Views (`tag_stats`, `video_stats`, ...), `ON DELETE SET NULL`
als Kaskade, Eindeutigkeit bei zusammengesetzten Schlüsseln.

---

## 6. Schritt 5: Ableitung der Fiori-Elements-Oberfläche

Die Oberfläche besteht aus drei Schichten, die alle aus dem DDIC generiert werden.

### 6.1 OData-Service und Annotationen

`$metadata` wird als EDMX zusammengesetzt: `srv/metadata.rs` serialisiert Service und Annotationen; die Generatoren liegen unter `srv/annotations/`. Die konkreten Annotationen hängen von DDIC und Overlay ab. Wichtige Regeln:

| Annotation | Quelle / Inhalt |
|---|---|
| `UI.DataPoint` / `UI.HeaderFacets` | `data_points` im Runtime-Overlay; schreibgeschützte Werte im Object-Page-Kopf, Felder bleiben im Formular editierbar |
| `UI.LineItem` | Spalten aus `list_views`; ohne Ansichten eine Fallback-Spalte (bevorzugt `name`) |
| `UI.PresentationVariant` | je Listenansicht, verweist auf deren `UI.LineItem` |
| `UI.Facets` / `UI.FieldGroup` | Object-Page-Abschnitte und Feldgruppen aus DDIC und Overlay |
| `UI.SelectionFields` | nur, wenn `selection_fields` konfiguriert sind; Lookups werden auf ihre Fremdschlüssel-Property abgebildet |
| `Common.FilterDefaultValue` | für konfigurierte `filter_defaults` |
| `Common.Label` | i18n-Schlüssel pro Feld (`<Entität>.<Feld>`) |
| `Common.SemanticKey` | Primärschlüssel der Hauptentitäten von Apps |
| `Common.DraftRoot` / `Common.DraftNode` | abhängig vom Draft-Modus und der Kompositionsstruktur |
| `Org.OData.Core.V1.Computed` | für generierte bzw. berechnete Schlüssel- und Draft-Properties |
| `Org.OData.Capabilities.V1.*` | Insert/Update/Delete-Restriktionen und Navigationseinschränkungen |
| `Common.Text` + `UI.TextArrangement` | für einwertige Lookups mit Anzeigewert |
| `Org.OData.Measures.V1.ISOCurrency` / `.Unit` | für `FieldSpec::Measure` und das zugehörige Einheitenfeld |
| `Common.ValueList` | für konfigurierte Atom-Wertehilfen und einwertige Lookups; optionale Kontextfilter werden als `Common.ValueListParameterIn` ausgegeben |
| `Common.Messages` | wird nicht erzeugt: `DraftMessages` ist keine Property im OData-Metadatenmodell |

Die Draft-Handhabung (`draftActivate`, `draftEdit`, `draftPrepare`) und die Schema-Vokabulare
sind in `docs/draft-de.md` beschrieben.

### 6.2 Manifest und Routing (`fiori-server/src/flp.rs`, `app_manifest_handler`)

Das Manifest ist eine Fiori-Elements-V4-App mit Flexible Column Layout:

* `sap.fe.templates.ListReport` für `VideoList`, `entitySet: VideoSet`,
  `initialLoad: Enabled`, `variantManagement: Page`.
* `sap.fe.templates.ObjectPage` für `VideoObjectPage` (Mid-Column), `contextPath: /VideoSet`.
* Pro Sammelnavigation eine weitere ObjectPage (End-Column) mit eigener Route,
  z. B. `VideoVideoTagsObjectPage`, Pattern `VideoSet({key})/_VideoTags({key2})`.
* Routen: `:?query:` (Liste), `VideoSet({key}):?query:` (Objekt), darunter die Kind-Routen.
* `dataSources.mainService`: `/Service/`, OData 4.0, `autoExpandSelect`, `earlyRequests`.
* `sap.app.crossNavigation`: semantisches Objekt `Video`, Aktion `display`.
* `_version` 1.65.0, `minUI5Version` 1.139.0.

### 6.3 Launchpad und Startseite (`flp.rs`, `static/flp/init.js`, `templates/info.hbs`)

* `/` liefert die Startseite; `/flp/site.json` (`flp.rs:43`) beschreibt Kacheln und Inbounds.
* Die Kachel für `videos` verweist auf den Intent `Video-List`.
* `/apps/{app}/Component.js` liefert `sap.fe.core.AppComponent` mit `metadata.manifest: "json"`.
* Standard-Webressourcen sind im Server-Binary eingebettet. `WEB_ROOT` oder `FIORI_ROOT`
  kann zusätzliche Dateien bereitstellen und eingebettete Dateien gleichen Pfads überschreiben.
  `FIORI_ROOT` unterstützt Verzeichnisse und ZIP-Quellen.

---

### 6.4 Listenansichten (`ListView`)

Die Spalten der Liste sind explizit und benannt an der Entität definiert:

* `EntitySpec.list_views: Vec<ListView>` mit `name`, optional `role` (noch ohne Wirkung), geordneten `columns`.
* Jede Spalte ist ein `ListColumn` mit `field`, optional `width` und `priority`:
  * `field`: Atom (`file_size`) oder einwertige Navigation (`scene` -> Anzeige `scene/name`).
    Sammelnavigationen sind nicht zulässig.
  * `width`: CSS-Breite `120px`, `15rem`, `2.5em`, `20%` oder `auto`. Wird in die
    `controlConfiguration` geschrieben (`@UI.LineItem[#ansicht]` -> `columns` -> `<RecordTyp>::<Pfad>`), nicht als Annotation.
  * `priority`: `high`, `medium` oder `low`. Wird als `UI.Importance` (`UI.ImportanceType/High` usw.) am Datenfeld annotiert.
  * JSON-Kurzform: ein blosser String (`"file_size"`) ist eine Spalte ohne Breite und Priorität.
    Beispiel: `{"field": "name", "width": "20%", "priority": "high"}`.
* `default` ist die Standardansicht (unqualifiziertes `UI.LineItem`). Jede weitere Ansicht
  erzeugt `UI.LineItem#<name>` und `UI.PresentationVariant#<name>`.
* Mehr als eine Ansicht: ListReport zeigt eine View-Leiste (`options.settings.views.paths`).
* Ohne Ansichten wird `name` verwendet, sofern es darstellbar ist; andernfalls das erste darstellbare Atom- oder einwertige Lookup-Feld.
* Validierung: `DataDictionary::validate_list_views()`, beim Laden von `ddic.json` im
  Runtime-Server (nach Anwendung des Overlays).
* Pflege für den Video-Store im Overlay (Abschnitt 6.5), nicht in `map.rs`.

### 6.5 Overlay zur `ddic.json` (nur Runtime)

`ddic.json` wird bei jeder Migration neu erzeugt. Eigene Anpassungen liegen deshalb in einer
separaten Datei, die die Runtime optional einliest:

* Datei: `video-store/overlay/ddic.overlay.json`. Sie liegt im Modell-ZIP unter
  `overlay/ddic.overlay.json`; `DDIC_OVERLAY` (oder `--ddic-overlay`) gibt diesen
  Pfad relativ zu `MODEL_ROOT` an. Nach Änderungen muss das ZIP neu gepackt und
  die Runtime neu gestartet werden.
* Format: `{"entities": [{ "name": ... }]}`. Die Entität wird über `name` gefunden.
* Regeln (Merge in `fiori-server/src/overlay.rs`):
  * `package`, `type_name_plural`: überschreiben die Basis.
  * `list_views`: je Ansicht per `name`. Gleichnamige ersetzen die Basis, neue werden angehängt.
  * `facets`: Object-Page-Abschnitte, identifiziert über `facet`. Felder: `view`, `title`, `fields`.
    * `General`: Feldabschnitt `Main`. Mit `fields` nur diese Felder, sonst alle Felder. Erlaubt: `title`, `fields`.
    * `Default`: sammelt alle Felder, die in keiner Facette genannt sind. Erlaubt nur `title`.
    * Navigation (to-many, z. B. `_ActorSceneMap`): Listenabschnitt. Erlaubt: `view` (Listenansicht der Zielentität), `title`.
    * Eigener Schlüssel: eigener Feldabschnitt mit `fields` in der angegebenen Reihenfolge. Erlaubt: `title`, `fields`.
    * Multiline-Feld (`multiline: true`): `{ "facet": "<Feldname>", "title": "..." }` ohne `fields` und `view`. Damit werden Titel und Position konfiguriert, der eigene Langtext-Abschnitt mit seiner besonderen Darstellung bleibt erhalten. Das Feld nicht zusätzlich in `fields` einer anderen Facette aufführen.
    * Titel ohne Angabe ist der Schlüssel. Feldtitel kommen aus dem Modell (`Common.Label`).
    * Die Reihenfolge der Liste bestimmt die Reihenfolge der konfigurierten Abschnitte. `General` wird vorangestellt, falls es nicht explizit aufgeführt ist; nicht konfigurierte Navigationsfacetten und danach nicht konfigurierte Multiline-Facetten folgen am Ende.
    * Im Overlay ersetzen gleichnamige Facetten ihre Basis-Einträge an deren bestehender Position. Neue Facetten werden in Overlay-Reihenfolge angehängt.
  * Unbekannte Entitäten, Pakete, Felder in `facets` sowie unbekannte Schlüssel
    (z. B. Tippfehler) führen zum Startfehler.
  * `filter_defaults`: Feldname -> Standardwert für die Filterleiste (`Common.FilterDefaultValue`).
    Nur Atom-Felder, Werte als Text oder `true`/`false`. Zahlen und Datumswerte sind nicht
    unterstützt. Gleichnamige Felder ersetzen den bisherigen Wert.
  * `selection_fields`: geordnete Liste von Atom-Feldern oder einwertigen Navigationen für die Filterleiste (`UI.SelectionFields`). Navigationen filtern über den Fremdschlüssel (`agent` -> `agent_ID`).
    Felder brauchen keinen Standardwert. Bei mehreren Overlays werden neue Felder angehängt.
  * `fields` ist im Overlay nicht zulässig.

```json
{
  "entities": [
    {
      "name": "Video",
      "list_views": [
        { "name": "default", "columns": ["name", "file_size", "scene", "agent"] }
      ],
      "facets": [
        { "facet": "General", "fields": ["name", "scene", "agent"] },
        { "facet": "description", "title": "Beschreibung" },
        { "facet": "Default", "title": "Weitere Angaben" }
      ]
    }
  ]
}
```

Im Beispiel muss `description` ein Feld der Entität mit `multiline: true` sein. Ohne `fields` bleibt es ein eigener Langtext-Abschnitt; die Position in der Liste und `title` steuern seine Reihenfolge und Überschrift.

Die Konstante `LIST_VIEWS` in `map.rs` existiert nicht mehr.

Beispiel mit Filterleiste und Filtervorgabe:

```json
{
  "entities": [
    {
      "name": "Video",
      "selection_fields": ["name", "file_size"],
      "filter_defaults": { "name": "2026" }
    }
  ]
}
```

## 7. Beobachtete Lücken im Ist-Zustand

Diese Punkte sind im Code belegt. Sie sind **keine Fehler in der Dokumentation**, sondern
Stellen, an denen die Erzeugung nicht so weit geht wie die Typdefinitionen vermuten lassen.

| # | Befund | Beleg |
|---|---|---|
| L1 | ~~Die Listenansicht zeigt nur die Spalte `name`.~~ **Behoben:** explizite Listenansichten (`EntitySpec.list_views`, Pflege im Overlay `ddic.overlay.json`). Ohne Ansicht greift ein Fallback auf `name` bzw. das erste darstellbare Feld. Siehe Abschnitte 6.4 und 6.5. | `spec/src/entity_spec.rs` `ListView`, `fiori-server/src/srv/annotations/list.rs` |
| L2 | ~~`PresentationOverrides` wurde nicht ausgewertet.~~ **Entfernt:** das Konstrukt `PresentationOverrides` samt Feld `presentation` an Atomen und Measures ist abgeschafft. Listenspalten werden über `EntitySpec.list_views` gesteuert (Abschnitt 6.4). | `spec/src/entity_spec.rs` |
| L3 | Labels sind die rohen Spaltennamen (`file_name`, `agent_id`), keine lesbaren Texte. | `map.rs` `atom_field()`: `label: atom.name` |
| L4 | `_`-Präfix soll laut Doku die TableFacet-Generierung unterdrücken. Der Code in `flp.rs` prüft das nicht; alle to-many Navigationen bekommen eine Kind-Route. | `spec/src/relationship.rs:9` vs. `flp.rs` ca. Zeile 303-308 |
| L5 | `FacetSectionSpec` und `TableFacetSpec` existieren als Typen, werden aber in `fiori-server` nicht verwendet. | `spec/src/entity_spec.rs:408-420` |
| L6 | Das Video-DDIC verwendet keine feldbasierten `AtomValueList`-Wertehilfen. Einwertige Lookups erzeugen dennoch automatisch `Common.ValueList`; weitere `EntityRef`- oder Festwertlisten können im DDIC konfiguriert werden. | `map.rs` `atom_field()`, `fiori-server/src/srv/annotations/entity.rs` |

Der Designer-Modus (`--designer`) schreibt Änderungen direkt in `ddic.json`; einen Publish-Schritt gibt es nicht mehr.

---

## 8. Erweiterungsmöglichkeiten

Die Erweiterungen sind nach Ebene geordnet. Jede Ebene hat einen klaren Ansatzpunkt.

### 8.1 Migrations-Ebene (`video-store/src/map.rs`)

Diese Konstanten sind die direkten Stellschrauben:

| Konstante / Funktion | Wirkung |
|---|---|
| `PACKAGE` | Paketname des gesamten Modells |
| `KEY_NAMESPACE` | UUID-Namensraum; **nicht ändern**, sonst ändern sich alle abgeleiteten IDs |
| `IMPLICIT_FKS` | Fehlende Fremdschlüssel ergänzen (Tripel Kind, Spalte, Eltern) |
| `FORCE_COMPOSITION` | Komposition erzwingen, obwohl die DB keine CASCADE-Regel hat |
| `FORCE_ASSOCIATION` | Komposition verbieten, obwohl die DB CASCADE hat |
| `NAME_SOURCE` | Quellspalte für das Feld `name` festlegen |
| `atom_for()` | Typabbildung Postgres -> EDM ändern oder erweitern |
| `singular()`, `entity_name()` | Benennung der Entitäten und Sets |
| `is_reserved()` | Feldnamen, die nicht verwendet werden dürfen |

Änderungen am Modell erfolgen direkt in `video-store/ddic.json`. Neue Tabellen im Store legt
`pjl-runtime` beim Start an (Schema-Migration aus dem Dictionary).

### 8.2 Modell-Ebene (`spec`, DDIC)

* **Entitäten und Felder**: `EntitySpec::new(...).field(...)`. Feldtypen über `FieldSpec::Atom`,
  `FieldSpec::Measure` (Währung/Einheit), `FieldSpec::Lookup`.
* **Relationships**: `Relationship::new(...).with_one(...).with_many(...).owned()` steuert
  Komposition und damit die Kind-Routen im Manifest.
* **Apps**: `App::new(name, title, main_entity, subtitle, icon, package)`. Mehrere Apps sind
  möglich, `build_model` legt heute nur eine an.
* **Listenansichten** (`ListView`): Spalten und Reihenfolge je Ansicht, siehe 6.4.
  Suche, Sortierung und Gruppen sind noch nicht modelliert; künftige Metadaten
  gehören als eigene, explizite Konstrukte an die Entität, nicht als Feld-Overrides.
* **Wertehilfen** (`AtomValueList::EntityRef`, `FieldValueList`) erzeugen `Common.ValueList`.
  Einwertige `Lookup`-Felder erhalten ebenfalls eine Wertehilfe. Kontextfilter für Lookups
  werden über `Relationship.value_list_filters` konfiguriert und als `ValueListParameterIn`
  ausgegeben.

### 8.3 Annotations-Ebene (`fiori-server/src/srv/annotations/`)

Die Generatoren sind nach Annotationstypen aufgeteilt; `srv/metadata.rs` baut daraus das EDMX.
Bereits unterstützt sind unter anderem:

* `UI.LineItem` und `UI.PresentationVariant` aus `list_views`,
* `UI.SelectionFields` aus `selection_fields`,
* `UI.Facets` und `UI.FieldGroup` für die Object-Page-Struktur,
* Wertehilfen aus Lookups und `AtomValueList`, einschließlich Kontextfiltern,
* Measures mit Währungs- bzw. Einheitenannotation.

Mögliche Erweiterungen sind beispielsweise `UI.SortOrder`, `UI.Criticality` und zusätzliche
Darstellungen für Actions. Einstiegspunkte sind die passenden Generatoren unter
`srv/annotations/`; die EDMX-Zusammenstellung liegt in `srv/metadata.rs`.

### 8.4 Manifest-Ebene (`fiori-server/src/flp.rs`)

* `app_manifest_handler`: Routen, Targets, Modelleinstellungen (`autoExpandSelect`,
  `earlyRequests`, `operationMode`), `variantManagement`, `initialLoad`.
* `list_control_configuration`: Die Basis-Konfiguration ist leer. Spaltenbreiten aus
  `list_views` und Listenspalten aus Erweiterungen werden anschließend in die
  `controlConfiguration` eingemischt.
* `Component.js`: Komponenten-Erweiterungen. Die Datei wird serverseitig erzeugt.

### 8.5 Laufzeit- und Daten-Ebene (`fiori-server/src/hook.rs`)

* `Hook`-Trait: Vor- und Nachverarbeitung der Operationen `Create`, `Patch`, `Read`,
  `Delete`, `DraftEdit`, `DraftActivate`, `DraftPrepare`. Eingehängt über `Extender::new`.
* `EntityDefaultsHook` ist ein Beispiel (Designer-Modus, setzt Standardfelder).
  Für die Video-Runtime ist derzeit kein Hook eingehängt (`server.rs` ca. Zeile 130).
* Ein eigener `DataStore` kann den `RelationalStore` ersetzen (Trait `DraftDataStore`).

### 8.6 Konfiguration und Deployment (`compose.yaml`, `Dockerfile`)

* Umgebungsvariablen: `PORT`, `DATA_DIR`, `WEB_ROOT`, `MODEL_ROOT`, `RUST_LOG`,
  zusätzlich für die Video-Erweiterung `THUMBNAIL_BASE_URL` (Default `http://nuc:9000/proxy`).
* Authentifizierung: `AUTH_USER_HEADER` (Standard `X-Forwarded-User`) und `AUTH_REQUIRED`
  (Standard aus). Details in 10.12.
* Das Runtime-Image startet `/app/video-runtime` (nicht mehr `pjl-runtime`). `video-runtime`
  ist `pjl-runtime` plus die Video-Erweiterungen aus Abschnitt 10.
* `WEB_ROOT` für eigene statische Assets. Liegt dort eine App-Datei, wird sie über den
  Fallback-Dienst ausgeliefert; Standarddateien müssen nicht auf der Festplatte liegen.
* Migration erneut auslösen: `docker compose ... run --rm migrate --force`.

### 8.7 Zusätzliche Apps und Einstiegspunkte

* Weitere Apps: zusätzliches `App::new` in `build_model`. Jede App braucht eine Hauptentität;
  Routen und Kachel entstehen automatisch.
* Anderer Einstieg: `main_entity` bestimmt die Liste; eine Entität ohne `Sammelnavigation`
  zeigt keine Unterseiten.

### 8.8 Erweiterungen (Extension-Interface)

Ab hier ist die eigentliche Erweiterungsstelle das Trait `Extension` aus
`fiori-server/src/extension.rs`. Der fiori-server kennt keine konkrete Erweiterung;
Abhängigkeiten zeigen nur von der Erweiterung zum Server, nie umgekehrt.
Vollständiges Beispiel: Abschnitt 10.

---

## 9. Kurzreferenz: Dateien

| Datei | Verantwortung |
|---|---|
| `video-store/src/introspect.rs` | Postgres-Katalog lesen |
| `video-store/src/map.rs` | Abbildung auf DDIC, Regeln, Konstanten |
| `video-store/src/import.rs` | Zeilen in den Store schreiben |
| `video-store/src/bin/video-ddic.rs` | NOTFALL: erzeugt `ddic.json` neu (nicht im Image) |
| `video-store/src/bin/video-import.rs` | Importiert die Daten |
| `video-store/docker/migrate.sh` | Fehlt im Repository (siehe Hinweis in Abschnitt 1) |
| `video-store/compose.yaml`, `Dockerfile` | Zwei Dienste: `migrate` und `runtime` |
| `spec/src/entity_spec.rs` | Felder, Listenansichten, Wertehilfen |
| `spec/src/relationship.rs` | Beziehungen, Komposition |
| `spec/src/app.rs` | App-Definition |
| `spec-schema` | Speicherschema aus dem DDIC |
| `fiori-server/src/srv/metadata.rs` und `fiori-server/src/srv/annotations/` | EDMX-Zusammenstellung und Annotation-Generatoren |
| `fiori-server/src/flp.rs` | Manifest, Routen, Launchpad, Component |
| `fiori-server/src/hook.rs` | Hooks für Laufzeitlogik |
| `fiori-server/src/server.rs` | Routing und Start, `run_with(config, extensions)` |
| `fiori-server/src/extension.rs` | Trait `Extension`, Zusammenführen der Object-Page-Beiträge |
| `video-store/src/bin/video-runtime.rs` | Startet den Server mit den Video-Erweiterungen |
| `video-store/src/thumbnails.rs` | Video-Erweiterung: Proxy für die Vorschaubilder |
| `video-store/fragments/Thumbnails.fragment.xml` | Fragment der Custom Section |
| `video-store/i18n.properties` | Zusätzliche Texte (Abschnitte, Spalten), siehe 10.6 |
| `docs/draft-de.md` | Draft-Verhalten (Spezifikation) |

---

## 10. Erweiterungen selbst bauen (Anleitung)

Diese Anleitung beschreibt, wie du eine neue Erweiterung für die Video-Oberfläche baust,
ohne den fiori-server zu verändern. Alle Beispiele stammen aus dem Code, der heute im Repo liegt.

### 10.0 Grundregel

* `fiori-server` kennt **keine** Fachentität (kein `Video`, kein `Agent`). Erweiterungen hängen
  sich über das Trait `Extension` ein. Abhängigkeiten zeigen nur **von** der Erweiterung **zum** Server.
* Fachlogik (Entitätsnamen, Bildquellen, Fragmente, Sprachtexte) gehört in den `video-store`
  bzw. in ein eigenes Crate, das `fiori-server` als Bibliothek nutzt.

### 10.1 Was das Trait kann

Datei `fiori-server/src/extension.rs`:

```rust
pub trait Extension: Send + Sync {
    /// Zusätzliche HTTP-Routen. Bekommt den Server-Zustand (Store, Konfiguration).
    fn routes(&self, state: AppState) -> Router { Router::new() }

    /// UI5-Modulpfade als (Namespace, URL). Werden in Component.js registriert.
    /// ("video.ext", "/ext/video") bildet Module "video/ext/..." auf "/ext/video/..." ab.
    fn ui5_paths(&self) -> Vec<(String, String)> { Vec::new() }

    /// Beitrag zu content.body.sections der Object Page der Hauptentität `entity`.
    fn object_page_content(&self, entity: &str) -> Option<Value> { None }

    /// Zusätzliche Spalten der Listen-Tabelle der Hauptentität `entity`.
    fn list_columns(&self, entity: &str) -> Option<Value> { None }
}
```

Mehrere Erweiterungen werden kombiniert: Routen werden gemerged, Sections und Spalten
zusammengeführt. Bei gleichem Schlüssel gewinnt die später eingehängte Erweiterung.

### 10.2 Einhängen

`video-store/src/bin/video-runtime.rs`:

```rust
let extensions: fiori_server::extension::Extensions = vec![
    Arc::new(VideoThumbnails::from_env()),
    Arc::new(MeineErweiterung::new()),          // neu hinzufügen
];
server::run_with(config, extensions).await
```

Die Erweiterung braucht ein `pub mod` in `video-store/src/lib.rs`, damit das Binary sie sieht.

### 10.3 Rezept A: Eigene Route (z. B. Proxy oder Datenendpoint)

```rust
use std::sync::Arc;
use axum::{extract::{Path, State}, http::{header, StatusCode}, response::{IntoResponse, Response},
           routing::get, Router};
use data_store::EntityKey;
use fiori_server::{extension::Extension, AppState};
use odata::query::ODataQuery;

struct Meine { app: AppState }

impl Extension for Meine {
    fn routes(&self, app: AppState) -> Router {
        Router::new()
            .route("/ext/meine/hallo/{id}", get(hallo))
            .with_state(Arc::new(app))
    }
}

async fn hallo(State(app): State<Arc<AppState>>, Path(id): Path<String>)
    -> Result<Response, StatusCode>
{
    let uuid = uuid::Uuid::parse_str(&id).map_err(|_| StatusCode::BAD_REQUEST)?;
    // Aktive Version lesen (true), sonst Draft (false):
    let rec = app.store
        .read_entity("VideoSet", &EntityKey::new(uuid, true), &ODataQuery::default())
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let name = rec.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], name).into_response())
}
```

Die Methode `read_entity` steht im Trait `DataStore` (Supertrait von `DraftDataStore`).
Ein Lesen über `$expand` im Draft liefert unvollständige Daten (siehe 10.9). Deshalb direkt lesen.

### 10.4 Rezept B: Custom Section auf der Object Page

Ziel: eine neue Section, die eine Standard-Facet ersetzt.

1. **Section liefern** (`object_page_content`):

```rust
fn object_page_content(&self, entity: &str) -> Option<Value> {
    if entity != "Video" { return None; }
    Some(json!({ "body": { "sections": {
        "_VideoThumbnailsSection": { "visible": false },   // Standard-Facet ausblenden
        "VideoThumbnails": {
            "template": "video.ext.fragment.Thumbnails",
            "title": "{{thumbnailsTitle}}",
            "position": { "placement": "After", "anchor": "GeneralSection" }
        }
    }}}))
}
```

   * Der Schlüssel der Standard-Facet ist `<Navigation>Section` mit dem Navigationsnamen,
     z. B. `_VideoThumbnailsSection`. Die Referenz-Facetten werden in
     `srv/annotations/facets.rs` erzeugt.
   * `position.anchor` verweist auf die ID einer bestehenden Section, hier `GeneralSection`.

2. **Modulpfad registrieren** (`ui5_paths`):

```rust
fn ui5_paths(&self) -> Vec<(String, String)> {
    vec![("video.ext".into(), "/ext/video".into())]
}
```

3. **Fragment ausliefern** (Datei `video-store/fragments/Thumbnails.fragment.xml`, per
   `include_str!` eingebettet, Route in `routes()`):

```rust
const FRAGMENT: &str = include_str!("../fragments/Thumbnails.fragment.xml");

// in routes():
.route("/ext/video/fragment/Thumbnails.fragment.xml", get(fragment))

async fn fragment() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/xml; charset=utf-8")], FRAGMENT)
}
```

   Der Pfad ergibt sich aus dem Template: `video.ext.fragment.Thumbnails` wird zu
   `/ext/video/fragment/Thumbnails.fragment.xml`. Ein Abweichen führt zu einem 404 im Browser.

4. **Fragment schreiben** (Vorlage, siehe `fragments/Thumbnails.fragment.xml`):

```xml
<core:FragmentDefinition xmlns="sap.m" xmlns:core="sap.ui.core">
  <FlexBox wrap="Wrap" items="{ path: '_VideoThumbnails',
                               parameters: { $orderby: 'thumbnail_index' },
                               templateShareable: false }">
    <Image src="{= '/ext/video/thumbnail/' + ${video_ID} + '/' + ${thumbnail_index} }"
           width="200px" densityAware="false" class="sapUiTinyMargin" />
  </FlexBox>
</core:FragmentDefinition>
```

   * Das Fragment ist an das Video gebunden. Relative Pfade wie `_VideoThumbnails` funktionieren.
   * Fremdschlüssel direkt lesen (`video_ID`), nicht über `video/...` mit `$expand` (10.9).
   * Das Template hat **keinen** eigenen Controller. Für Logik in JavaScript bräuchte es eine
     eigene Datei unter dem Namespace; bisher nicht nötig.

### 10.5 Rezept C: Zusätzliche Listenspalte

`list_columns("Video")` liefert die Spalte, `template` zeigt auf ein Zellen-Fragment:

```rust
fn list_columns(&self, entity: &str) -> Option<Value> {
    if entity != "Video" { return None; }
    Some(json!({
        "VideoPreview": {
            "header": "{{previewColumnTitle}}",
            "width": "120px",
            "horizontalAlign": "Begin",
            "position": { "placement": "Before", "anchor": "name" },
            "template": "video.ext.fragment.PreviewColumn"
        }
    }))
}
```

Zellen-Fragment `fragments/PreviewColumn.fragment.xml`:

```xml
<core:FragmentDefinition xmlns="sap.m" xmlns:core="sap.ui.core">
  <Image src="{= '/ext/video/thumbnail/' + ${ID} + '/0' }" width="96px"
         densityAware="false" class="sapUiTinyMarginTopBottom" />
</core:FragmentDefinition>
```

* `${ID}` ist die Video-ID der Zeile. Eine zusätzliche Navigation ist nicht nötig.
* Der fiori-server führt die Spalten über `list_control_configuration_with_extensions` in
  `@com.sap.vocabularies.UI.v1.LineItem.columns` ein.
* `anchor` verweist auf den Schlüssel einer bestehenden Spalte (hier `name`).

### 10.6 Texte (i18n)

* Eigene Texte stehen in `<MODEL_ROOT>/i18n.properties`, hier `video-store/i18n.properties`. Der
  fiori-server mischt sie mit den Bezeichnungen aus der `ddic.json` und liefert sie für alle Apps aus.
* Keine eigenen Routen unter `/apps/<App>/i18n/` anlegen: Sie ersetzen die Datei des Servers, und
  die Oberfläche zeigt dann `Video.name` statt „Name“.
* Es gibt eine Datei für alle Sprachen.
* Verwendung in Manifest-Werten als `{{schluessel}}` (Section-Titel, Spalten-Header).

### 10.7 Entwicklungszyklus

1. Rust-Code und Fragmente ändern (Fragmente werden per `include_str!` eingebettet).
2. Tests: `cargo test -p video-store` und `cargo check --workspace`.
3. Image bauen und Runtime neu starten:

   ```
   docker compose -f video-store/compose.yaml up --build -d runtime
   ```

4. Im Browser hart neu laden (Strg+F5). UI5 cacht Module und Preload-Dateien.
5. Browser-Konsole prüfen: 404 auf Fragment- oder i18n-Pfade bedeuten, dass Namespace-Mapping
   oder Route nicht zusammenpassen.
6. Bei Datenproblemen Migration neu laufen lassen: `migrate --force` (siehe Abschnitt 8.6).

### 10.8 Checkliste für eine neue Erweiterung

- [ ] Ziel klar: Route, Section, Spalte, Sprachtext oder Kombination
- [ ] Datei im `video-store` (nicht im `fiori-server`)
- [ ] Trait-Methoden implementiert, die tatsächlich gebraucht werden
- [ ] In `video-runtime.rs` eingehängt
- [ ] Fragment-Route entspricht dem Template-Namen (Punkte werden zu Schrägstrichen)
- [ ] Alle i18n-Schlüssel in `i18n.properties`
- [ ] Facet-Schlüssel mit `visible: false` ausgeblendet, falls Standard-Facet ersetzt wird
- [ ] Bilder/Daten nur same-origin über eigene Route laden (siehe 10.10)
- [ ] `cargo test` und `cargo check --workspace` grün
- [ ] Image neu gebaut, Browser hart neu geladen, Konsole geprüft

### 10.9 Fallstricke aus der Praxis

| Symptom                                                         | Ursache                                              | Lösung                                            |
| --------------------------------------------------------------- | ---------------------------------------------------- | ------------------------------------------------- |
| Section erscheint nicht, kein Fehler                            | Template-Name falsch oder Fragment-Route fehlt       | Namen und Route abgleichen (10.4 Schritt 3)       |
| 404 auf `.../Component-preload.js` oder `.../i18n_*.properties` | Namespace nicht gemappt oder Datei fehlt             | Mapping über `ui5_paths` |
| Bild-URL mit `null` (`/thumbnail/null/...`)                     | `$expand` im Draft liefert kein `video`              | Fremdschlüssel direkt lesen (`video_ID`, `${ID}`) |
| `FormatException` bei Datum                                     | Mikrosekunden oder leerer String                     | Normalisierung im Import (`datetime_offset`)      |
| CORS/Private-Network-Fehler im Browser                          | Seite lädt Bild direkt von fremdem Host (`nuc:9000`) | Proxy same-origin über eigene Route               |
| Änderung an Fragment wirkt nicht                                | Eingebettet per `include_str!`, altes Image läuft    | Image neu bauen                                   |
| Alte Oberfläche trotz neuem Image                               | Browser-Cache                                        | Strg+F5                                           |
| Schlüssel statt Text in der Oberfläche                          | Schlüssel fehlt oder eigene i18n-Route               | `i18n.properties` ergänzen, Route entfernen (10.6) |

### 10.10 Regeln für Bilder und Fremddienste

* Die Oberfläche lädt nur von der eigenen Origin. Externe Dienste über eine eigene Route
  (Proxy) anbinden, die serverseitig abruft.
* Der Proxy holt Daten mit einem HTTP-Client. Im `video-store` ist `reqwest` (rustls) eingebunden.
* Upstream-Adresse über Umgebungsvariable konfigurieren (`THUMBNAIL_BASE_URL`), nicht fest
  im Code.

### 10.12 Authentifizierung (Auth-Proxy)

* Die Runtime prüft keine Anmeldung selbst. Ein vorgeschalteter Reverse Proxy (Caddy mit
  oauth2-proxy) authentifiziert den Benutzer und setzt einen Header mit dem Benutzernamen.
* Der fiori-server liest den Header (`AUTH_USER_HEADER`, Standard `X-Forwarded-User`) und
  legt ihn als `CurrentUser` in die Request-Extensions (`fiori-server/src/auth.rs`).
* In einer Erweiterung: `user: Option<axum::Extension<fiori_server::auth::CurrentUser>>`
  als Handler-Parameter. `user.0 .0` ist der Benutzername.
* `AUTH_REQUIRED=true` lehnt Anfragen ohne Header mit `401` ab. Für Produktion setzen.
* **Pflicht im Proxy**: Der Header muss von eingehenden Anfragen entfernt und neu gesetzt werden,
  sonst kann ein Client die Identität selbst vorgeben. Die Runtime darf außerdem nur über den
  Proxy erreichbar sein (kein direkter Port nach außen).

### 10.13 Tag-Facetten (Index)

* `video-store/src/tag_index.rs`: In-Memory-Index. Pro Tag eine sortierte Video-Liste, pro Video
  eine sortierte Tag-Liste. Die Auswahl ist UND-verknüpft. Facetten sind nur Tags mit mindestens
  einem Treffer zur Auswahl, absteigend nach Trefferzahl.
* `video-store/src/tags.rs`: Endpunkt `GET /ext/video/tags/facets?selected=<id>,<id>&top=20`.
  Antwort `{ "matches": n, "tags": [{ "id", "name", "count" }] }`. `503` solange der Index lädt,
  `400` bei unbekannter Tag-ID.
* Tags mit `visible = false` werden beim Aufbau ausgeschlossen, samt ihren Zuordnungen. Sie
  erscheinen nicht als Facette und sind nicht wählbar (`400`). Fehlt das Feld, gilt der Tag als sichtbar.
* Der Index wird beim Start im Hintergrund aus `VideoTagSet` und `TagSet` aufgebaut. Änderungen
  an Tag-Zuordnungen wirken erst nach Neustart.
* Lasttest (100.000 Videos, 1,5 Mio Zuordnungen, Release): Aufbau ca. 2 s; Facetten ohne Auswahl
  aus der vorberechneten Rangliste unter 1 ms; eine Auswahl ca. 10 ms; zwei Auswahl unter 1 ms.
  Ausführen mit `cargo test -p video-store --release benchmark_production_scale -- --ignored --nocapture`.

### 10.14 Tag-Suche (eigene Seite)

* Seite: `/ext/video/tagsearch/` (`video-store/tagsearch/index.html`, `App.js`). Eigenständige
  UI5-Anwendung mit sap.m, lädt UI5 vom CDN (`1.139.0`).
* Tag-Auswahl (MultiComboBox) mit den Top-20-Facetten. Gewählte Tags bleiben sichtbar.
  Die Auswahl ist UND-verknüpft. Jede Änderung lädt Facetten und Trefferliste neu.
* Trefferliste über `GET /ext/video/tags/videos?selected=<ids>&skip=0&top=100`. Sortiert nach Name,
  seitenweise (Button "Weitere Videos laden"). Vorschau je Zeile über `/ext/video/thumbnail/<ID>/0`.
* **OData-Filter**: Der frühere Befund (über 120 s mit 2 Tags) gilt nicht mehr, seit der Store Indizes
  auf den Fremdschlüsseln anlegt. Messung mit 100.000 Videos und 1,5 Mio Zuordnungen (PostgreSQL 17,
  Debug-Build): `VideoSet` mit `_VideoTags/any(...)` 0,02 s bis 1,6 s, die eigene Route 0,02 s bis
  0,8 s. Für die Trefferliste käme damit auch der Standard infrage, für die Facetten nicht.
* Konsistenz: Trefferzahl der Liste und `matches` der Facetten kommen aus derselben Berechnung.
* Die Seite ist vorerst nicht im Launchpad. Verlinkung ist ein offener Punkt.

### 10.11 Grenzen

* Fragmente und Routen sind zur Compile-Zeit eingebettet. Änderungen erfordern einen Rebuild.
* Der Designer-Modus kennt keine Erweiterungen; nur `video-runtime` und eigene Binaries mit
  `run_with`.
* `thumbnail_index 0` ist Konvention für das "erste" Bild. Videos ohne diesen Index zeigen ein
  leeres Bild.
* Schlüssel von Facets und Spalten müssen eindeutig sein. Gleiche Schlüssel überschreiben einander.

---

