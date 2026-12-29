---
title: Fiori Lighhouse
subtitle: Konfiguration und Erweiterung
author: Peter Jaeckel
papersize: a4
pagestyle: headings
margin-top:     20mm
margin-bottom:  20mm
margin-left:    20mm
margin-right:   20mm
---

# Customizing: Möglichkeiten und Howto

Die Oberfläche einer App wird über drei Ebenen angepasst. Die erste Ebene ist deklarativ und
der Normalfall. Die zweite Ebene sind Assets (Fragmente, JS, Controller). Die dritte Ebene ist Logik
in Rhai oder Rust.

| Ebene | Wo | Wann | Neustart nötig |
|---|---|---|---|
| Deklarativ | `ddic.json` (Blöcke `ui`, `side_effects`, `link`, `components`, `component_uses` ...) | Formate, Ausblenden, Abschnitte, Spalten, Tabs, wiederverwendbare Bausteine | ja |
| Assets | `<MODEL_ROOT>/ext/<app>/` | eigene Fragmente, Module, Controller | ja (Browser-Cache beachten) |
| Logik | Rhai-Skripte (`<MODEL_ROOT>/scripts/`), Rust-Extensions | Hooks, Routen, Actions | Rhai: bei Dateisystemquellen nein (Reload). Rust: ja, Neubau |

Die Vorgaben stammen aus `fiori-server/src/ui_ext.rs`, `spec/src/entity_spec.rs` und `spec/src/app.rs`.
Die Beispiele beziehen sich auf den Video-Store (`video-store/`).

Die Spaltenzuordnung folgt dem Einstieg: Aus dem List Report stehen Haupt- und
Unter-Object-Page in der mittleren und rechten Spalte. Beim direkten
Detail-Einstieg ohne Liste stehen sie in der ersten und mittleren Spalte.

---

## 1. Anzeige-Formate für Felder

Atom-Felder bekommen einen `ui`-Block mit `format`. Erlaubt sind `duration`, `bytes`, `bitrate`,
`date`, `datetime`. Unbekannte Formate brechen das Laden ab.

```json
{ "Atom": { "name": "duration_seconds", "label": "Dauer", "edm_type": "Edm.Double",
            "ui": { "format": "duration" } } }
```

Ergebnis:

* In der Liste erscheint eine formatierte Spalte neben dem Rohfeld. Das Rohfeld wird ausgeblendet
  (bleibt für Sortierung und Filter erhalten).
* Auf der Object Page entsteht der Abschnitt "Technische Daten" mit allen formatierten Feldern.

Zahlen und Beträge werden **nicht** über Formate gesteuert. Tausendertrenner und Dezimalzeichen
übernimmt Fiori Elements über das Locale des Benutzers.

## 2. Beträge und Mengen (Measures)

Ein Measure ist ein Wert mit Begleitfeld für Währung oder Einheit. Im Spec ist es `FieldSpec::Measure`
mit `unit_field` und `kind` (`Currency` oder `Unit`). Die Ausgabe nutzt
`Org.OData.Measures.V1.ISOCurrency` bzw. `.Unit` mit Pfad auf das Begleitfeld.

Das Begleitfeld (z. B. `currency`) ist ein eigenes Atom-Feld mit dem Währungscode, pro Satz.

## 3. Ausblenden

```json
"ui": { "hidden_fields": ["secret"] }
```

Ausgeblendete Felder fehlen im Standard-Formular und in der Liste. Rohfelder mit `format` werden
automatisch ausgeblendet.

## 4. Feldoptionen, die schon im Spec stehen

| Option | Wirkung |
|---|---|
| `link: true` | Wert ist eine URL, wird als Link dargestellt |
| `multiline: true` | Langtext, mehrzeilige Eingabe |
| `side_effects: ["<feld>"]` | Nach einer Änderung wird das Zielfeld nachgeladen (`Common.SideEffects`, auf Entitätsebene) |
| `value_list` | Dropdown / Wertehilfe |

`side_effects` beispiel (aus `workbench/ddic.json`):

```json
{ "Atom": { "name": "industry", "side_effects": ["industry"] } }
```

### Titelfeld (`title_field`)

`title_field` nennt das Feld mit der menschenlesbaren Bezeichnung eines Datensatzes:

```json
{ "name": "Invoice", "title_field": "invoice_number" }
```

* Verwendet wird es als Titel der Object Page (`UI.HeaderInfo`), als Text von Verknüpfungen, in
  Wertehilfen, als verlinkte Spalte in Listen und in der Facettensuche.
* Ohne Angabe gilt das Feld `name`, falls vorhanden.
* Erlaubt ist nur ein eigenes `Edm.String`-Feld ohne Festwertliste, sonst startet der Server nicht.
  Für zusammengesetzte Titel ein berechnetes Feld anlegen.
* Hat das Ziel einer Verknüpfung kein Titelfeld, zeigt die Oberfläche den Schlüssel, und der Server
  schreibt beim Start eine Warnung ins Protokoll.
* `title_field` ist auch im Overlay und im Designer („Title Field“) möglich.

### Filter-Vorbelegung (`filter_defaults`)

```json
"filter_defaults": { "name": "Demo", "active": true, "status": "open" }
```

* Der Wert richtet sich nach dem Feld: Text für `Edm.String`, `true`/`false` für `Edm.Boolean`. Bei einem
  Feld mit Festwertliste steht hier der **Code** des Eintrags; der Server übersetzt ihn in den Schlüssel.
* Unbekannte Felder und Codes sowie unpassende Typen verhindern das Speichern und den Start mit einer Meldung.
* Je Feld ist ein Wert möglich. Verknüpfungen auf andere Entitäten lassen sich nicht vorbelegen.
* Im Designer („Filter Defaults“) wählt man „Field“ aus den Feldern der Entität. „Value“ bietet dann die Werte
  der Festwertliste dieses Felds an. Hat das Feld keine, bleibt die Auswahl leer und der Wert wird eingetippt.
  Der Filter im Dialog nennt die Liste, z. B. `OpportunityStage`, oder „(keine Werteliste)“.

### Feldauswahl im Designer

Wo der Designer einen vorhandenen Feldnamen erwartet, bietet er die passenden Felder zur Auswahl an:

| Stelle | Angeboten werden | Freie Eingabe |
|---|---|---|
| Title Field, Unit Field | Textfelder der Entität | nein |
| Filter Defaults, Selection Fields, List Columns, Hidden Fields, Facet Fields | dort verwendbare Felder der Entität | nein |
| Facets | `General`, `Default`, Langtextfelder und Listennavigationen | ja, für eigene Abschnitte |
| Key/Display Property, Ziel eines Value-Help-Filters | Properties der Ziel-Entität | ja |
| lokale Property eines Value-Help-Filters, Side Effects, Seed-Werte, Anker einer UI-Spalte | Properties bzw. Spalten der Entität | ja |

* Felder aus Komponenten (z. B. `starts_at`) und Verknüpfungen stehen mit in der Auswahl.
* Key/Display Property richten sich nach „Entity Set“ und passen sich an, sobald es geändert wird.
* Ohne Auswahl bleiben Namen, die erst angelegt werden (Relationen, Komponentenrollen), und Abschnitts-IDs
  (Hidden Facets, Anker eigener UI-Abschnitte).

### Suchfeld (`$search`)

Das Suchfeld über Listen und in Wertehilfe-Dialogen durchsucht ohne weitere Angabe alle eigenen
Felder vom Typ `Edm.String`. `search_fields` an der Entität ändert das:

```json
{ "name": "Contact", "search_fields": ["name", "city"] }
```

* Eine leere Liste (`[]`) schaltet die Suche ab. Das Set wird dann als nicht durchsuchbar
  annotiert, `$search` liefert den Status 400.
* Erlaubt sind nur eigene `Edm.String`-Felder. Texte verknüpfter Entitäten werden nicht durchsucht.
* Gesucht wird nach Teilstrings ohne Beachtung der Groß-/Kleinschreibung. Mehrere Wörter müssen
  alle vorkommen, auch in verschiedenen Feldern.
* Über die OData-Schnittstelle gibt es zusätzlich `"Phrasen"`, `AND`, `OR`, `NOT` und Klammern.
  Ein Operator ohne passenden Begriff (`sap OR`) gilt als normales Suchwort.
* `$expand=nav($search=...)` schränkt die Unterliste ein, nicht die Hauptliste.
* `before_read`-Hooks sehen den Suchtext unter `search` und die daraus gebildete Bedingung bereits
  in `filter`. Eine Änderung an `search` wirkt nicht auf das Ergebnis.
* Die Suche nutzt keinen Datenbankindex. Bei großen Tabellen `search_fields` knapp halten.

## 5. Object-Page-Abschnitte und Facetten

Im `ui`-Block einer Entität:

```json
"ui": {
  "sections": [
    { "key": "VideoPlayer", "title": "Video", "fragment": "Player",
      "anchor": "GeneralSection", "placement": "After" }
  ],
  "hide_facets": ["_VideoThumbnailsSection"]
}
```

* `key`: Id des Abschnitts.
* `title`: Text, auch `{{i18nKey}}`. Eigene Schlüssel stehen in `<MODEL_ROOT>/i18n.properties`.
* `fragment`: Dateiname ohne `.fragment.xml`, liegt unter `<MODEL_ROOT>/ext/<app>/fragment/`.
* `anchor` / `placement`: Position relativ zu einem Abschnitt (Standard: `GeneralSection`, `After`).
* `hide_facets`: Standardfacetten der Navigation ausblenden (Id = `<navigation>Section`).

## 6. Listenspalten und Listen-Tabs

```json
"ui": {
  "list_columns": [
    { "key": "VideoPreview", "header": "{{previewColumnTitle}}", "fragment": "PreviewColumn",
      "anchor": "name", "placement": "Before", "width": "120px" }
  ],
  "list_templates": [
    { "key": "Karte", "label": "Karte", "fragment": "Karte" }
  ]
}
```

* `list_columns`: Custom Column, Fragment-Inhalt ist die Zelle.
* `list_templates`: zusätzlicher Tab (View) in der ListReport-Seite mit eigenem Fragment.
  Die Standardansicht bleibt erhalten.
* Zusätzliche Views ohne eigenes Fragment: `list_views` im Entity-Schema (`name`, `columns`).

### Facettensuche

Eine Facettensuche ist ein fertiger Tab der Liste für Entitäten, die über eine Zuordnung mit
Suchmerkmalen verbunden sind, z. B. Videos mit Tags oder Kontakte mit Themen. Der Tab bietet die Merkmale
mit Trefferzahl an, darunter stehen die Treffer. Mehrere gewählte Merkmale gelten zusammen (UND), jede
Auswahl verengt die angebotenen Merkmale.

```json
"ui": {
  "facet_search": [
    { "key": "TagSearch", "label": "Tag-Suche", "via": "_VideoTags", "to": "tag",
      "filter": [{ "field": "deleted_at", "value": null }],
      "facet_filter": [{ "field": "visible", "op": "ne", "value": false }],
      "fields": ["duration_seconds"],
      "image": "/proxy/Video/thumbnail/{ID}/0" }
  ]
}
```

| Feld | Bedeutung |
|---|---|
| `key`, `label` | Schlüssel (Buchstaben, Ziffern, `_`) und Beschriftung des Tabs |
| `via` | Sammelnavigation der Entität zur Zuordnung |
| `to` | Navigation der Zuordnung zum Suchmerkmal |
| `filter` | Bedingungen an die Treffer |
| `facet_filter` | Bedingungen an die angebotenen Merkmale |
| `fields` | Weitere Felder je Treffer, mit ihrem Anzeigeformat (`ui.format`) |
| `image` | Bild je Treffer: Adresse auf diesem Server, `{ID}` steht für den Schlüssel |

* Eine Bedingung vergleicht ein eigenes Feld der Entität: `op` ist `eq` (Standard) oder `ne`, `value` ein Text,
  eine ganze Zahl, ein Wahrheitswert oder `null`. Mehrere Bedingungen gelten zusammen. Bei `ne` zählt ein
  leeres Feld als ungleich.
* Entität und Suchmerkmal brauchen ein Titelfeld (`title_field` oder `name`), es wird als Titel angezeigt.
* Mehrere Einträge ergeben mehrere Tabs. Sie lassen sich nicht miteinander kombinieren.
* Fehler in der Angabe verhindern den Start mit einer Meldung.
* Angeboten werden die 50 häufigsten Merkmale, weitere findet das Suchfeld. „Treffer in der Liste anzeigen“
  übernimmt höchstens 200 Treffer.
* Die Zahlen kommen aus `$apply` (siehe unten), auch mit dessen Einschränkung bei Leseskripten.
* Der Designer zeigt die Facettensuche nicht an, erhält sie aber beim Speichern.
* Eigene Controller können mit `FacetSearch.openNext(entity, key, id)` aus dem Modul `fiori/ext/FacetSearch` den
  nächsten Treffer öffnen. Die Funktion liefert `false`, wenn es keinen gibt.

### Gruppieren und Zählen (`$apply`)

Die Schnittstelle kann Sätze gruppieren und zählen:

```
GET /Service/VideoTagSet?$apply=filter(IsActiveEntity eq true and video/deleted_at eq null)
      /groupby((tag_ID,tag/name),aggregate(video_ID with countdistinct as hits))
      &$orderby=hits desc,tag/name&$top=50
```

* Form: beliebig viele `filter(...)`, danach `groupby((Felder),aggregate(...))` oder nur `aggregate(...)`.
  `aggregate` kann in `groupby` fehlen. Felder dürfen über einwertige Navigationen führen (`tag/name`).
* Funktionen: `$count as x` und `<Feld> with countdistinct|min|max as x`. Summen und Mittelwerte gibt es nicht.
* Daneben sind `$orderby`, `$top` und `$skip` möglich. `$filter`, `$search`, `$select`, `$expand` und `$count`
  lehnt der Server zusammen mit `$apply` ab.
* Ohne `IsActiveEntity eq true` zählen Entwürfe mit.
* Skripte: `before_read` darf den Filter ergänzen, er gilt auch hier. Verändert ein Skript die gelesenen Sätze
  (`after_read`) oder haben Entitäten auf den Navigationspfaden eigene Leseskripte, lehnt der Server ab,
  damit die Zahlen nichts verraten, was der Benutzer nicht lesen darf.
* In `$metadata` ist `$apply` nicht angekündigt. Fiori Elements würde sonst seine Tabellen umstellen.

## 7. Komponenten (wiederverwendbare Bausteine)

Eine Komponente bündelt alles, was ein wiederkehrendes Muster braucht: Felder, Regeln, Anzeige
und Bearbeitung. Beispiel: ein **Zeitraum** aus Beginn, Ende und Dauer. Die Komponente beschreibt
nur *Rollen*, keine konkreten Felder. Dieselbe Komponente lässt sich in mehreren Entitäten oder
mehrfach in einer Entität verwenden, ohne etwas zu kopieren.

Es gibt drei Teile in der `ddic.json`:

**a) Definition** (`components`, einmal, global):

```json
"components": [
  { "name": "TimeRange", "kind": "time_range", "script": "components/TimeRange",
    "unit": "minutes", "step_minutes": 5 }
]
```

| Schlüssel | Bedeutung |
|---|---|
| `name` | Eindeutiger Name der Komponente |
| `kind` | Art. `time_range` hat die Rollen `start` (DateTimeOffset), `end` (DateTimeOffset), `duration` (Int32) |
| `script` | Rhai-Modul mit den Regeln, relativ zu `<MODEL_ROOT>/scripts/` (ohne `.rhai`) |
| `unit` | Einheit der Dauer. Derzeit nur `minutes` |
| `step_minutes` | Raster der Zeitpunkte und der Dauer in Minuten. Muss 1 bis 60 sein und 60 teilen |

**b) Verwendung** (`component_uses`, je Einsatz):

```json
"component_uses": [
  { "entity": "Appointment", "component": "TimeRange", "instance": "termin",
    "fields": { "start": "starts_at", "end": "ends_at", "duration": "duration_minutes" },
    "labels": { "start": "Beginn", "end": "Ende", "duration": "Dauer" },
    "section_title": "Zeitraum" }
]
```

| Schlüssel | Bedeutung |
|---|---|
| `entity` | Entität, in der die Komponente liegt |
| `instance` | Schlüssel des Einsatzes in dieser Entität. Muss eindeutig sein |
| `fields` | Rolle -> Feldname. Alle Rollen der Komponente müssen belegt sein |
| `labels` | Rolle -> Beschriftung (optional, sonst Standardtext) |
| `step_minutes` | Überschreibt das Raster der Komponente für diesen Einsatz (optional) |
| `section_title` | Titel des Abschnitts auf der Object Page. Ohne Titel entsteht kein Abschnitt |

Eine zweite Verwendung mit anderen Feldern (z. B. Ist-Zeiten) braucht nur einen weiteren Eintrag
mit eigener `instance`. Felder, Abschnitt und Regeln werden dann je Einsatz erzeugt.

**c) Regeln** (Rhai-Modul unter `<MODEL_ROOT>/scripts/components/`):

```rhai
fn before_create(ctx, cfg) { apply_rules(ctx, cfg) }
fn before_patch(ctx, cfg)  { apply_rules(ctx, cfg) }
```

`cfg` enthält die Zuordnung aus der DDIC: `cfg.instance`, `cfg.fields.start`, `cfg.fields.end`,
`cfg.fields.duration`, `cfg.step_minutes`. Die Regeln im Modul `components/TimeRange.rhai` sind
Ende <-> Dauer, Rundung auf das Raster und Fehler bei negativen Dauern. Das Modul kennt keine
Feldnamen, nur die Rollen.

### Was beim Laden passiert

1. **Expansion** (`spec/src/component.rs`, `DataDictionary::expand_components`): aus jeder
   Verwendung entstehen Atom-Felder mit Typ und Beschriftung, die `side_effects` (jede Rolle
   lädt die beiden anderen nach) und die `hidden_fields` des Formulars. Ein Feld, das schon
   existiert, muss den erwarteten Typ haben, sonst bricht der Start ab. Die Expansion ist
   idempotent, eine erneut gespeicherte `ddic.json` bleibt stabil.
2. **Bindung** (`fiori-server/src/script.rs`, `bind_components`): jede Verwendung wird an das
   Entitäts-Set gebunden, mit Skript und Konfiguration. Vor jedem Schreibvorgang laufen die
   gebundenen Regeln vor dem Entitätsskript (`<Entität>.rhai`).
3. **UI**: siehe Abschnitt 8.

Fehler (unbekannte Rolle, Feld mit falschem Typ, Raster ohne Teiler von 60, fehlendes Skript)
brechen den Start mit einer Meldung ab. Das ist gewollt.

### Verwendung in einer neuen Entität

1. In `entities` die Felder der Entität wie gewohnt pflegen, ohne die Komponentenfelder.
2. Eintrag in `component_uses` mit der neuen `entity`, `instance` und `fields`.
3. Start, dann im Manifest prüfen (`GET /apps/<Hauptentität>/manifest.json`).

**Achtung:** Abschnitte entstehen nur für die Hauptentität einer App. Eine Komponente in einer
Nebenentität erzeugt keinen Abschnitt auf der Object Page.

### Einschränkungen

* Nur die Einheit Minuten.
* Die Komponenten-Regeln laden bei Dateiänderungen neu, die Bindungen (`component_uses`) erst beim Start.
* Hat die App schon einen eigenen Object-Page-Controller (Abschnitt 9), wird der Komponenten-Controller
  nicht eingetragen. Der Manifest-Eintrag ist je Ziel nur einmal möglich.

## 8. Virtuelle Fragmente: wie sie entstehen

Fragmente, die der Server erzeugt, liegen nirgends auf der Platte. Sie entstehen beim Start aus
der DDIC und werden bei Bedarf als XML ausgeliefert.

Ablauf:

1. **Start**: `UiExtension::new` (`fiori-server/src/ui_ext.rs`) liest die DDIC und baut zwei
   Dinge im Speicher:
   * für Felder mit `ui.format` das Fragment für die Spalte bzw. den Abschnitt "Technische Daten",
   * für jede Komponenten-Verwendung mit `section_title` das Fragment-XML (`component_fragment`)
     und den Abschnitt.
2. **Manifest**: Die Object Page verweist im Abschnitt auf `fiori.ext.fragment.<Name>`, die
   Listenspalte auf `fiori.ext.fragment.<Feld>__<Format>`. Das Manifest kommt aus
   `GET /apps/<Entität>/manifest.json`.
3. **Anfrage**: FE lädt `.../ext/fiori/fragment/<Name>.fragment.xml`. Die Route in `ui_ext.rs`
   sucht den Namen im Speicher und liefert das XML.

Die Namen folgen festen Mustern:

| Muster | Erzeugt | Beispiel |
|---|---|---|
| `<Feld>__<Format>` | Textfeld mit Formatter für eine Listenspalte | `duration_seconds__duration` |
| `Formatted__<Entität>` | Abschnitt "Technische Daten" mit allen formatierten Feldern | `Formatted__Video` |
| `Component__<Entität>__<Instanz>` | Formular der Komponente (Anzeige/Bearbeiten, Konfiguration im `customData`) | `Component__Appointment__termin` |

Die Konfiguration einer Komponente steckt im Fragment als `customData` `timeRange`:

```
instance=termin;start=starts_at;end=ends_at;duration=duration_minutes;step=5
```

Der Controller `fiori.ext.ComponentsController` (Datei `fiori-server/src/ui_components_controller.js`)
liest sie aus, bindet die Eingabefelder an seine Logik und lädt nach jeder Änderung die Felder nach.
Er ist für alle Komponenten gleich, nur die Konfiguration unterscheidet sich.

Prüfen lässt sich das direkt:

```
curl http://<server>/ext/fiori/fragment/Component__Appointment__termin.fragment.xml
curl http://<server>/apps/Appointment/manifest.json
```

Folgen daraus:

* Änderungen an `ui`, `components` oder `component_uses` wirken erst nach einem Neustart.
* Für ein neues Fragmentmuster braucht es eine Änderung in `ui_ext.rs`. Das lässt sich nicht
  allein über die `ddic.json` erreichen.
* Fragmente aus Dateien (`<MODEL_ROOT>/ext/<app>/fragment/`, Abschnitt 10) und virtuelle Fragmente
  können nebeneinander bestehen. Sie unterscheiden sich nur im Namensraum.

## 9. App-Module und Controller-Erweiterungen

Auf App-Ebene (`apps[]` in `ddic.json`):

```json
"ui": {
  "modules": ["Player"],
  "controller_extensions": [
    { "target": "sap.fe.templates.ObjectPage.ObjectPageController", "controller": "MeinController" }
  ]
}
```

* `modules`: Datei `<app>/ext/<name>.js` als UI5-Modul `<app>.ext.<name>`. Im Video-Store also
  `videos/ext/Player.js` -> Modul `videos/ext/Player`.
* `controller_extensions`: `controller` ist der Dateiname ohne `.controller.js`. Die Datei heißt
  `<controller>.controller.js` (siehe Abschnitt 10).

**Achtung:** Module und Controller gelten derzeit für das ganze Manifest, nicht nur für die
Seiten einer App. Eine ListReport-Erweiterung wirkt daher auf jeder ListReport-Seite der App.

## 10. Asset-Verzeichnis

Der Server lädt Assets aus `ext/` unter `--model-root` bzw. `MODEL_ROOT`. Jede App bekommt ein Unterverzeichnis
mit dem App-Namen (`apps[].name`):

```
<MODEL_ROOT>/ext/
  videos/                        <- App "videos"
    Player.js                    -> Modul videos/ext/Player
    MeinController.controller.js
    fragment/
      Player.fragment.xml        -> "fragment": "Player"
      Thumbnails.fragment.xml
      PreviewColumn.fragment.xml
```

Die Dateien werden unter `/ext/<app>/` ausgeliefert. Der UI5-Namespace ist `<app>.ext`.

Fragmente sind normale XML-Dateien mit `core:FragmentDefinition`. Verweise auf Funktionen erfolgen
über globale Namen, die das Modul in `ObjectPath` setzt, z. B. `videos.ext.Player.seek`.

Die Formatter der eingebauten Formate liegen im Namespace `fiori.ext.Format`. Eigene Formatter
gehören in das eigene App-Verzeichnis und werden über einen eigenen Namespace angesprochen.

### Im Container (Workbench)

In `workbench/compose.yaml` zeigt `MODEL_ROOT` auf `/app/model`; das Modellverzeichnis ist
nur lesend eingebunden. Eigene Fragmente, Module und Controller legt man unter
`workbench/ext/<app>/` ab, z. B. `workbench/ext/appointments/fragment/Notes.fragment.xml`. Das Verzeichnis
`workbench/ext/` enthält eine `.gitkeep`, damit es nach einem Checkout vorhanden ist. Fehlt es, legt
Docker es root-eigen an, und die Dateien lassen sich nicht ohne Weiteres pflegen.

Nach dem Anlegen den Container neu starten und `GET /apps/<Entität>/manifest.json` prüfen.

## 11. Rhai-Skripte (Hooks)

Skripte liegen in `<MODEL_ROOT>/scripts/` und heißen wie die Entität: `<Entitaet>.rhai`, ohne den
Zusatz `Set` aus OData. Ein Skript mit dem früheren Namen `<Entitaet>Set.rhai` verhindert den Start
mit einem Hinweis zum Umbenennen. Skripte werden beim Start geladen
und bei Dateisystemquellen nach Dateiänderung neu eingelesen (kein Neustart nötig).

```rhai
fn before_patch(ctx) {
    let industry = ctx.payload.industry;
    if industry != () {
        ctx.payload.industry = industry.to_upper();
    }
    ctx
}
```

Verfügbare Funktionen: `before_<op>`, `after_<op>` (Schreiben), `before_read`, `after_read`.
`op` ist `create`, `patch`, `delete`, `read` u. a. Die Funktion muss `ctx` zurückgeben.

Die Komponenten-Regeln liegen in `<MODEL_ROOT>/scripts/components/<Name>.rhai`. Sie werden nicht über den
Dateinamen zugeordnet, sondern über `component_uses` (Abschnitt 7). Verfügbare Datumsfunktionen:
`ts_round_minutes(iso, step)`, `ts_add_minutes(iso, n)`, `ts_diff_minutes(a, b)`, `ts_valid(iso)`.
Zeitpunkte sind ISO-8601-Texte mit Offset.

Rhai-Hinweis: Eine verschachtelte `if`-Kette in einer Funktion führt zu "Expression exceeds maximum
complexity". Regeln in kleine Funktionen aufteilen.

### Skriptgesteuerte Aktionen

Eine Entität kann parameterlose Aktionen auf einzelnen aktiven Datensätzen definieren:

```json
"actions": [
  { "name": "starten", "label": "Vorgang starten", "list": true, "header": true }
]
```

In `<MODEL_ROOT>/scripts/<Entity>.rhai` implementiert `action_starten(ctx)` die Aktion:

```rhai
fn action_starten(ctx) {
    if ctx.record.status != "Geplant" { throw "Vorgang ist nicht geplant"; }
    ctx.patch.status = "In Bearbeitung";
    ctx
}
```

`list` zeigt den Button in der Listentabelle, `header` auf der Object Page.

Mit `available_if` gibt es die Aktion nur, wenn ein eigenes Feld (`Edm.Boolean` oder `Edm.String`)
den Wert `equals` oder einen der Werte aus `in` hat. Genau eine der beiden Angaben ist nötig:

```json
{ "name": "convert", "label": "Konvertieren", "header": true,
  "available_if": { "field": "is_streamable", "equals": false } }
```

```json
{ "name": "start", "label": "Starten", "list": true, "header": true,
  "available_if": { "field": "status", "in": ["open", "waiting", null] } }
```

* Bei einem Feld mit Festwertliste stehen hier die **Codes**. Ein unbekannter Code verhindert den Start.
* `null` steht für ein leeres Feld. Ohne `null` gibt es die Aktion bei leerem Feld nicht.
* Die Object Page blendet den Button sonst aus, die Liste sperrt ihn, solange kein passender Satz
  ausgewählt ist.
* Ein Aufruf der Schnittstelle endet mit Status 400 und einer Meldung wie „'Starten' geht nur, wenn
  Status Offen, Wartet oder leer ist“. Der Server prüft das vor dem Skript.

Der OData-Aufruf ist `POST /Service/<Entity>Set(<Schlüssel>)/Service.starten`
mit leerem JSON-Objekt. `ctx.record` enthält den gelesenen Satz, `ctx.patch` die
zu ändernden Felder. Die Funktion muss `ctx` mit einem nichtleeren Patch
zurückgeben. Ein `throw` meldet einen Fehler; es wird nichts geschrieben.
Geändert werden dürfen alle eigenen Felder außer dem Schlüssel und Beziehungen, auch
schreibgeschützte (`computed`, `immutable`). Felder mit Festwertliste setzt das Skript über den **Code** des Eintrags
(z. B. `ctx.patch.status = "in_progress"`); der Server speichert daraus die
Referenz `status_ID`. Ein unbekannter Code wird mit der Liste der erlaubten
Codes abgelehnt. Der normale Patch einschließlich der Store-Hooks wird verwendet.
Ein vorhandener Entwurf verhindert die Aktion, damit er die Änderung nicht
bei seiner Aktivierung überschreibt.

In Smalltalk (`<Entity>.st`) heißt die Methode entsprechend `action_starten:`
und ändert den Datensatz über `self`, z. B. `self at: 'status' put: 'in_progress'`. Anders als in Rhai
darf eine Aktion auch nur andere Datensätze ändern und den eigenen unverändert lassen. Rhai- und Smalltalk-Skripte können in
einem Projekt gemischt werden: Die Aktionen einer Entität implementiert das Skript
dieser Entität, egal in welcher Sprache.

In das Server-Log schreiben Smalltalk-Skripte mit `ApplicationLog info: 'Text'`, `warning:` und
`error:`. Andere Datensätze lesen und schreiben sie über die Klasse der Entität, z. B.
`Site find: 'host' is: 'example.org'`. Ausführliche Beispiele enthält `scripting-smalltalk-de.md`.

Der Server prüft beim Start Aktionsnamen und Skriptfunktionen. Gibt es für ein
Set ein Skript, muss es alle Aktionen des Sets enthalten; jede Aktion muss in
genau einem Skript implementiert sein. Änderungen an der
DDIC erfordern einen Neustart, Änderungen an Skripten werden wie bei Hooks
nachgeladen, außer bei einem Modell aus einem ZIP. Fehlt eine Funktion nach dem Nachladen, schlägt ihr Aufruf fehl.
Im Designer bleiben die Definitionen erhalten, werden aber noch nicht über
eigene Designer-Felder gepflegt.

Diese erste Stufe unterstützt weder Parameter noch Änderungen an anderen Sätzen
oder Transaktionen über mehrere Sätze. Lesen, Skriptausführung und Patch sind
kein atomarer Read-Modify-Write: parallele Änderungen können dazwischenliegen.
Bei Mehrfachauswahl wird jeder Satz separat behandelt, nicht gemeinsam gebucht.
Für produktive Buchungen mit Konsistenzanforderungen ist dies nicht geeignet.

### Weiterleitungen (Bilder, Videos, Dateien)

Der Browser lädt Bilder und Videos am besten über den Server, sonst scheitert er an CORS oder an nicht
erreichbaren Rechnern im internen Netz. Eine Entität deklariert dafür Weiterleitungen:

```json
"proxies": [
  { "name": "thumbnail", "upstream": "media", "content_type": "image/jpeg", "cache_seconds": 86400 }
]
```

| Feld | Bedeutung |
|---|---|
| `name` | Name in der Adresse und in der Skriptmethode `proxy_<name>:` (Buchstaben, Ziffern, `_`) |
| `upstream` | Name des Zieldienstes in `PROXY_UPSTREAMS` |
| `content_type` | Typ der Antwort, wenn der Zieldienst keinen oder nur `application/octet-stream` nennt |
| `cache_seconds` | So lange darf der Browser die Antwort behalten; ohne Angabe entscheidet der Browser |

Den Pfad beim Zieldienst liefert das Smalltalk-Skript `<Entity>.st`; in Rhai gibt es das nicht.
`self` ist der Datensatz und kann nicht geändert werden, `ctx payload` enthält die weiteren Abschnitte
der Adresse als Texte:

```smalltalk
"/proxy/Video/thumbnail/<ID>/<Nummer>"
proxy_thumbnail: ctx [
    ctx payload size = 1 ifFalse: [self error: 'Nummer des Vorschaubilds fehlt'].
    ^self agent_ID, '/thumbnail/', self ID, '/', (ctx payload at: 1)
]
```

Die Adresse des Zieldienstes steht nur in der Serverkonfiguration, hier
`PROXY_UPSTREAMS=media=http://medien:9000/proxy`. Der Aufruf `GET /proxy/Video/thumbnail/<ID>/0` holt dann
`http://medien:9000/proxy/<agent_ID>/thumbnail/<ID>/0`.

* Das Skript liefert den Pfad als normalen Text, der Server kodiert Sonderzeichen. `?` und `#` werden
  Teil des Pfads, eine Abfrage lässt sich nicht anhängen. Pfade mit `.` oder `..` als Abschnitt lehnt
  der Server ab. Umleitungen folgt er nur innerhalb des Zieldienstes.
* Gelesen wird der aktive Satz, sonst der Entwurf. `File find: ...` und Ähnliches im Skript finden nur
  aktive Sätze.
* `Range` und die bedingten Header (`If-None-Match` usw.) werden durchgereicht, Videos lassen sich also
  spulen. Andere Header gehen nicht an den Zieldienst, auch nicht der Benutzer.
* Antworten: `404` bei unbekanntem Satz, bei `self error:` und wenn der Zieldienst 404 meldet; `502`, wenn
  er nicht erreichbar ist oder einen anderen Fehler meldet; `503`, wenn er in `PROXY_UPSTREAMS` fehlt;
  `504` bei Zeitüberschreitung; `500` bei Fehlern im Skript.
* Zugriffe und der letzte Fehler stehen in `/status` unter `proxies` und in der 3270-Ansicht `proxy`.
* Ohne `AUTH_REQUIRED` kann jeder mit Zugriff auf den Server die Weiterleitungen aufrufen. Mit Rollen
  (Abschnitt 13) braucht der Benutzer das Leserecht für den Satz.

## 12. Rust-Extensions

Für Routen, Actions und Logik, die nicht in Rhai passt, implementiert man den Trait
`fiori_server::extension::Extension` (`fiori-server/src/extension.rs`) und reicht die Erweiterung
an `server::run_with` weiter. Dafür braucht es ein eigenes
Binary nach dem Vorbild von `fiori-server/src/bin/pjl-runtime.rs`.

Der Trait bietet u. a. `routes`, `object_page_content`, `list_views`, `list_columns`, `list_actions`, `hidden_fields`,
`ui5_modules`, `controller_extensions`, `hooks`, `actions`. Für reine Anzeige ist das nicht nötig,
das lässt sich über `ui` lösen.

Eigene Buttons rufen eine Funktion aus einem UI5-Modul auf: in der Liste über `list_actions`, auf der
Object Page über `header.actions` in `object_page_content`. Beispiel ist der JSON-Import
(`fiori-server/src/json_import/service.rs` und `dialog.js`), siehe `config.md`, Abschnitt 7.

Mit eingeschalteten Rollen (Abschnitt 13) gilt zusätzlich:

* **Eigene Routen** erreicht nur der Administrator, solange `route_access` sie nicht nennt. `Open` gibt
  eine Route für alle frei und passt für Module und Fragmente. `Checked` heißt, dass der Handler die
  Rechte selbst prüft.
* **Eigene Buttons** nennen mit `"requiredAction": "<Aktion>"` die Aktion, deren Recht sie brauchen. Ohne
  das Recht fehlt der Button. Ohne diese Angabe ist er immer sichtbar. Der Handler muss das Recht
  trotzdem prüfen.

## 13. Rollen und Rechte

Rollen legen fest, wer welche Datensätze lesen, anlegen, ändern und löschen und wer welche Aktionen
starten darf. Sie stehen in `ddic.json` auf oberster Ebene neben `entities` und `apps`, nicht in
Paketdateien. Wirksam sind sie nur mit `ROLES=1`. Einschalten und Zuordnen beschreibt `config.md`,
Abschnitt 5a.

Ein Auszug aus dem CRM (`poc-crm/ddic.json`):

```json
"roles": [
  {
    "name": "sales",
    "label": "Vertrieb",
    "grants": [
      { "entity": "*", "read": "all" },
      { "entity": "SystemUser", "read": "all" },
      { "entity": "Account", "read": "all", "create": "own", "update": "org" },
      { "entity": "Contact", "read": "all", "create": "own", "update": "org", "delete": "own" },
      { "entity": "Opportunity", "read": "all", "create": "own", "update": "own", "delete": "own" }
    ]
  },
  {
    "name": "importer",
    "label": "Datenimport",
    "grants": [
      { "entity": "JsonImport", "read": "all", "actions": { "import": "all" } }
    ]
  }
]
```

| Angabe | Bedeutung |
|---|---|
| `name`, `label` | Name für die Zuordnung und Bezeichnung in der Auswahlhilfe |
| `default` | `true`: gilt für jeden aktiven Benutzer ohne Zuordnung |
| `entity` | Name der Entität; `*` steht für alle Entitäten des Modells, aber nicht für `SystemUser`, `SystemOrgUnit` und `JsonImport` |
| `read`, `create`, `update`, `delete` | Stufe des Rechts, ohne Angabe `none` |
| `actions` | Stufe je Aktion, `*` für alle Aktionen der Entität |

| Stufe | Gilt für |
|---|---|
| `none` | keinen Satz |
| `own` | Sätze, deren `Owner` der Benutzer ist |
| `org` | zusätzlich Sätze, deren `Owner` zur eigenen Einheit oder einer Einheit darunter gehört |
| `all` | alle Sätze, auch ohne `Owner` |

Beim Schreiben von Rollen zu beachten:

* **Rechte addieren sich.** Bei mehreren Rollen und Einträgen gilt je Recht die höchste Stufe. Ein
  eigener Eintrag schränkt `*` also nicht ein: Wer nur eigene Verkaufschancen sehen soll, darf keine
  Rolle mit `"entity": "*", "read": "all"` haben.
* **Lesen ist die Grundlage.** Keine Stufe darf höher sein als die für `read`.
* **Namen von Benutzern** in „Owner“ oder „Created By“ sieht nur, wer `SystemUser` lesen darf. Sonst
  bleiben die Felder leer, und beim Bearbeiten steht im Feld „Owner“ eine ID. Für die meisten Rollen
  ist `read: all` auf `SystemUser` sinnvoll. Mehr als Lesen lässt sich dort und bei `SystemOrgUnit`
  nicht vergeben.
* **Verknüpfte Sätze** folgen ihren eigenen Rechten. Wer Kontakte, aber keine Firmen lesen darf, sieht
  am Kontakt auch den Namen der Firma nicht. Filtern und Sortieren über eine Verknüpfung
  (`account/city`) braucht dort `read: all`. Auch Entitäten für Währungen und Einheiten müssen lesbar sein.
* **Kompositionen** (`owned`) bekommen keine eigenen Rechte. Positionen folgen ihrem Auftrag.
* **Festwertlisten** darf jeder aktive Benutzer lesen, sie bekommen ebenfalls keine Rechte.
* **Ohne Feld `Owner`** (`audited: false`) sind nur `none` und `all` möglich.
* **Aktionen** geben alles frei, was ihr Skript tut. Skripte selbst werden nicht geprüft.
* **Weiterleitungen** (Abschnitt 11) brauchen das Leserecht für ihren Satz.
* **Import:** `importer` darf Importe nur starten. Was dabei geschrieben wird, bestimmen die übrigen
  Rollen des Benutzers. Wer `create` oder `update` auf `JsonImport` bekommt, ändert Skripte, die andere
  mit ihren Rechten ausführen.
* **Neue Entitäten** sieht außer dem Administrator niemand, bis eine Rolle sie nennt oder `*` sie erfasst.

Fehler in den Rollen, etwa unbekannte Entitäten, Aktionen oder Stufen, verhindern den Start mit einem
Hinweis, auch wenn `ROLES` ausgeschaltet ist.

## 14. Konfiguration beim Start

| Option | Env | Zweck |
|---|---|---|
| `--model-root` | `MODEL_ROOT` | Gemeinsame Modellquelle mit `ddic.json`, `scripts/` und `ext/` (Pflicht) |
| `--ddic-overlay` | `DDIC_OVERLAY` | Overlay zur `ddic.json` (Listenansichten, Facetten) |
| `--proxy-upstream` | `PROXY_UPSTREAMS` | Zieldienste der Weiterleitungen (Abschnitt 11) |

Ein Overlay (`overlay/ddic.overlay.json`) ergänzt die Basis, ohne sie zu verändern. Es eignet sich für
Dinge, die nicht bei jeder Migration neu erzeugt werden sollen. Mit `entities[].data_points` lassen
sich skalare Felder für die Anzeige als DataPoints im Object-Page-Kopf auswählen:

```json
{
  "entities": [
    { "name": "Order", "data_points": ["status", "amount"] }
  ]
}
```

Die DataPoints sind im Kopf schreibgeschützt. Die Felder bleiben zusätzlich im normalen
Bearbeitungsformular editierbar.

## 15. Arbeitsablauf

1. Gewünschte Änderung zuordnen: Formatierung, Abschnitt, Spalte, Tab, Skript oder Code.
2. Deklarativ: `ddic.json` anpassen, Schema prüft beim Start (unbekannte Schlüssel sind Fehler).
3. Assets: Dateien unter `<MODEL_ROOT>/ext/<app>/` anlegen, Verweise in `ddic.json` prüfen.
4. Server neu starten (Ausnahme: Rhai-Skripte werden nachgeladen).
5. Browser: bei geänderten JS-Dateien den Cache leeren, sonst läuft die alte Version weiter.
6. Manifest prüfen: `GET /apps/<Entität>/manifest.json` (Modul-Liste, Abschnitte, Views).

Änderungen an bestehenden Dateien erfolgen von Hand. Für Massenänderungen an den Formaten gibt
es ein `jq`-Skript (Ergebnis als neue Datei, danach prüfen und übernehmen):

```
jq --argjson formats '{"Video":{"duration_seconds":"duration","bitrate":"bitrate"}}' \
   -f scripts/ddic-migrate-ui.jq video-store/ddic.json > video-store/ddic.new.json
```

### Seed-Daten im Designer

Fachliche Startdaten wie Währungen werden je Entität unter `seed` definiert. Im Designer
enthält die Object Page einer Entität dafür den Bereich **Seeds**. Eine Seed-Zeile enthält
unter **Seed Values** ihre Feldwerte mit Feldname, Wert und Werttyp. Die Position bestimmt
die Reihenfolge der Zeilen.

Für eine Währung werden beispielsweise `code = EUR` und `name = Euro` als `String` sowie
`decimal_places = 2` als `Number` angelegt. Weitere Werttypen sind `Boolean`, `Null`, `Object`
und `Array`; bei strukturierten Werten wird der Wert als JSON eingegeben. Speichern schreibt
die Zeilen typgetreu nach `entities[].seed` in `ddic.json`.

Die Runtime spielt Seeds beim Start nur ein, wenn das zugehörige EntitySet leer ist.
Änderungen oder Löschungen der Seed-Definition verändern keine bereits vorhandenen
Laufzeitdatensätze.

Seed-Zeilen werden direkt als aktive Datensätze angelegt, auch bei draftfähigen
Entitäten. `IsActiveEntity` muss dafür nicht angegeben werden. Bei `owned`-Beziehungen
werden die Eltern vor ihren Kindern geladen, unabhängig von der Reihenfolge der
Entitäten im Dictionary. Referenzierte Eltern ohne eigene Seeds müssen bereits existieren.
Für Verweise feste `ID`-Werte vergeben und im Kind den Fremdschlüssel passend zu
`many_property` setzen: beispielsweise `operation_ID` bei `many_property: "operation"`.

## 16. Bekannte Einschränkungen

* **Designer: `ui`-Blöcke sind nicht editierbar.** Beim Speichern im Designer werden die
  ursprünglichen Atom-Felder übernommen, damit bleiben vorhandene `ui`-Blöcke erhalten. Neue Werte
  lassen sich im Designer aber nicht setzen; das folgt mit der Designer-Überarbeitung.
* **`video-ddic` ist nur Notfall-Werkzeug.** Es erzeugt `ddic.json` neu und verwirft dabei alle
  `ui`-Blöcke. Es ist nicht im Container-Image und nicht Teil des Migrationsablaufs. `ddic.json`
  wird von Hand gepflegt.
* **Module und Controller wirken global** (siehe Abschnitt 9).
* **Komponenten** wirken nur auf der Hauptentität einer App und nur mit Minuten (Abschnitt 7).
* **Intent-Links** für Object Pages verwenden die Aktion `Detail` mit Pflichtparameter `ID`.
  Ein Link ohne `ID` löst die App nicht auf.
* **Join-Entitäten** (M:N ohne eigene App) bekommen keinen Schlüssel-Fallback für Sprünge.
  Ein Link aus einer solchen Tabelle kann auf den Zeilenschlüssel zurückfallen. Bekannt und akzeptiert.
