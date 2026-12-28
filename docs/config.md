# Konfiguration des Fiori-Servers

Der Server hat drei Konfigurationsebenen: **Startparameter** (Port, Pfade, Auth), das **Data Dictionary** (das fachliche Modell) und die **Laufzeitdaten** (Store). Das Dictionary liegt in `ddic.json`, wird im Designer (`--designer`) gepflegt und vom Runtime-Server gelesen.

## 1. Startparameter (CLI-Flags und Env-Variablen)

Definiert in `fiori-server/src/config.rs`. Jeder Wert ist sowohl als `--flag` als auch als Umgebungsvariable verfügbar. Priorität: **Flag > Env > Default**.

Es gibt ein Binary, `pjl-runtime`. Mit `--designer` (bzw. `DESIGNER=1`) läuft es als Designer:

| Modus | Zweck | Daten |
|---|---|---|
| Laufzeit (Standard) | führt ein Modell aus | `ddic.json`, Store in SQLite/PostgreSQL |
| Designer (`--designer`) | pflegt das Modell über die Metamodell-Oberfläche | schreibt jede Änderung direkt in `ddic.json` (kein Skript, keine Datenbank) |

Die vollständige Liste der Flags steht in Anhang A.

`--model-root` (oder `MODEL_ROOT`) ist für Runtime und Designer erforderlich.
Die Quelle enthält `ddic.json` sowie optional `packages/`, `scripts/`, `ext/`
und die per `--ddic-overlay` ausgewählte Overlay-Datei. Die Runtime unterstützt
Verzeichnisse und `zip://`-Archive; der Designer benötigt ein beschreibbares
Verzeichnis. Die bisherigen Einzeloptionen `--ddic`, `--scripts-dir`, `--ext-dir`
und `--designer-root` sowie ihre Umgebungsvariablen entfallen.

## 2. Data Dictionary (das fachliche Modell)

Das Modell besteht aus Packages, Entities, Fields, Relations und Apps. Es wird im Designer in einem Store gehalten und ist im Quellcode in `spec/src/` typisiert:

- `data_dictionary.rs`: `DataDictionary` mit `packages`, `entities`, `relationships`, `apps`
- `entity_spec.rs`: `EntitySpec`, `FieldSpec` (Atom, Measure, Lookup), `ListView`, `AtomValueList`
- `relationship.rs`: `Relationship` (Komposition oder Assoziation, Kardinalität, Fremdschlüssel)
- `app.rs`: `App` (FLP-Kachel, Titel, Icon, Hauptentität)

Die Modelldaten stehen in `ddic.json` und optional referenzierten Paketdateien. Der Designer (Abschnitt 2a) pflegt sie, die Runtime liest sie beim Start. Die Designer-Set-Abbildung steht in `fiori-server/src/ddic_store.rs`.

### Wiederverwendbare Paketdateien

Eine bestehende einzelne `ddic.json` funktioniert unverändert. Optional referenziert
das Hauptdictionary Paketdateien:

```json
{
  "packages": [{"name": "units"}, {"name": "app"}],
  "package_files": ["units"],
  "entities": [],
  "relationships": [],
  "apps": []
}
```

Zu `units` gehört die vorhandene Datei `packages/units.json` relativ zum
Hauptdictionary, auch innerhalb einer `MODEL_ROOT`-ZIP-Datei. Paketnamen bestehen
aus ASCII-Buchstaben, Ziffern, `_` oder `-`. Die Paketdatei kann `entities`,
`relationships`, `value_lists`, `components` und `component_uses` enthalten.
Ein fehlendes `package` an diesen Definitionen wird beim Laden auf den Paketnamen
gesetzt; ein abweichendes Paket ist ein Fehler. `component_uses` gehören zur
Datei der zugehörigen Entität. Felder bleiben in ihrer Entität verschachtelt.
`packages`, `package_files` und `apps` stehen ausschließlich zentral.
Verschachtelte Paketreferenzen, fehlende Dateien und doppelte Definitionen
(auch identische) werden abgelehnt. Eine Paketdatei wird nicht automatisch angelegt;
Paketdefinition und Referenz müssen zunächst manuell erstellt werden.

Der Designer legt Objekte mit einem referenzierten Paket in dessen Datei ab,
andere bleiben zentral. Die Paketzuordnung von Festwertlisten und Komponenten
ist optional und im Designer über `package` auswählbar. Bei einem Paketwechsel
werden die betroffenen Dateien gemeinsam mit einem Wiederherstellungsjournal
geschrieben. Nach einem Abbruch stellt der Designer vor dem nächsten Öffnen
den vorherigen Stand wieder her; die Runtime verweigert bis dahin das Laden.
Das Journal gilt für das gesamte Dictionary-Verzeichnis; zur Wiederherstellung
muss der Designer mit dem Dictionary geöffnet werden, das die Transaktion begann.
Ist das Journal beschädigt, ist eine manuelle Wiederherstellung aus einer
Sicherung nötig. Schreibende Designer erkennen externe Änderungen seit dem
Laden und verweigern das Überschreiben; externe Editoren müssen während einer
Designer-Schreibtransaktion pausieren, da sie die Dateisperre nicht beachten.

## 2a. Der Designer

Der Designer ist kein eigenes Programm, sondern der Laufzeitserver mit `--designer` (Env `DESIGNER=1`). Er arbeitet auf `ddic.json` und deren referenzierten Paketdateien: keine Skripte, keine Datenbank, kein Entwurfszustand.

**Ablauf**

1. Der Designer öffnet `ddic.json` im mit `--model-root` angegebenen Verzeichnis. Fehlt die Datei, wird eine leere angelegt.
2. Die Oberfläche zeigt das eincompilierte Metamodell (`DataDictionary::new()`) mit den Kern-Entitäten `Entity`, `Field`, `Relation`, `Value`, `ValueList`, `Package` und `App`. Weitere Designer-Sets bilden unter anderem Listenansichten, Facetten, UI-Konfiguration, Komponenten und Seeds ab.
3. Jede Anlage, Änderung oder Löschung wird im `DdicStore` (`fiori-server/src/ddic_store.rs`) auf die Sets abgebildet, ins Dictionary übernommen und validiert. Eine einzelne Datei wird per Temp-Datei und Rename geschrieben, Paketdateien mit dem oben beschriebenen Wiederherstellungsjournal. Scheitert die Validierung, bleiben die Dateien unverändert und der Request bekommt einen Konflikt.
4. Lesen greift nur auf den Speicherstand zu und schreibt nichts.

**Persistierte Sets**

Der `DdicStore` persistiert die folgenden 25 Sets. Die Pfade bezeichnen die jeweilige Abbildung in `ddic.json`; `[]` steht für ein Array-Element.

| Set | Bedeutung | Abbildung in `ddic.json` |
|---|---|---|
| `PackageSet` | Pakete | `packages[]` |
| `EntitySet` | Entitäten und Entitätsoptionen | `entities[]` |
| `FieldSet` | Atom- und Measure-Felder | `entities[].fields[]` |
| `RelationSet` | Beziehungen und Lookups | `relationships[]` |
| `AppSet` | Launchpad-Kacheln | `apps[]` |
| `ValueListSet`, `ValueSet` | Festwertlisten und ihre Werte | `value_lists[]`, `value_lists[].values[]` |
| `ComponentSet`, `ComponentUseSet`, `ComponentUseRoleSet` | Komponentendefinitionen und ihre Verwendung/Rollen | `components[]`, `component_uses[]` |
| `EntityListFieldSet` | Liste: je Feld Spaltenposition, Breite, Priorität, Filterposition und Vorbelegung | Ansicht `default` in `entities[].list_views[]`, `entities[].selection_fields[]`, `entities[].filter_defaults` |
| `EntityViewColumnSet` | Spalten weiterer Listenansichten | übrige Ansichten in `entities[].list_views[]` |
| `EntityFacetSet`, `EntityFacetFieldSet` | Facetten und ihre Felder | `entities[].facets[]` |
| `EntityHiddenFieldSet`, `EntityHiddenFacetSet` | Ausgeblendete Felder und Facetten | `entities[].ui.hidden_fields[]`, `entities[].ui.hide_facets[]` |
| `EntityUiSectionSet`, `EntityUiListColumnSet`, `EntityUiListTemplateSet` | Eigene Object-Page-Abschnitte, Listenspalten und Listentabs | `entities[].ui.sections[]`, `entities[].ui.list_columns[]`, `entities[].ui.list_templates[]` |
| `FieldSideEffectSet` | Side-Effect-Ziele eines Feldes | `entities[].fields[].side_effects[]` |
| `ValueHelpFilterSet` | Kontextfilter einer `EntityRef`-Wertehilfe | `entities[].fields[].value_list.EntityRef.filters[]` |
| `AppModuleSet`, `AppControllerExtensionSet` | App-Module und Controller-Erweiterungen | `apps[].ui.modules[]`, `apps[].ui.controller_extensions[]` |
| `EntitySeedSet`, `EntitySeedValueSet` | Seed-Datensätze und ihre Feldwerte | `entities[].seed[]` |

Die festen Katalog-Sets (z. B. EDM-Typen, Prioritäten und Platzierungen) werden für die Designer-Oberfläche erzeugt und nicht in `ddic.json` gespeichert. Ebenso wird `EntityMemberSet` (auswählbare Felder je Entität und Verwendung) bei jedem Lesen aus dem aktuellen Entwurf abgeleitet.

**Felder einer Entität**

Der Abschnitt „Fields“ pflegt die üblichen Angaben direkt in der Tabelle, alles Weitere steht auf der Detailseite des Felds.

- „Position“ bestimmt die Reihenfolge der Felder in `ddic.json`. Die übrigen Felder rücken nach. Geordnet wird die Tabelle beim Sichern, zu sehen ist das nach dem nächsten Öffnen.
- „Kind“ fasst zusammen, was in `ddic.json` auf mehrere Angaben verteilt ist: Text, Long Text, Link, Integer, Decimal, Yes/No, Date, Timestamp, Amount, Quantity, Value List, Reference und Other (z. B. `Edm.Guid`). Wer die Art ändert, leert die Angaben, die nicht mehr passen.
- „Reference“ ist je nach Art die Festwertliste, die Zielentität der Wertehilfe oder das Feld mit Währung oder Einheit. Bei diesen Arten ist die Angabe Pflicht, bei allen anderen gesperrt.
- „Technical Type“ auf der Detailseite legt den genauen EDM-Typ fest, z. B. `Edm.Int64` statt `Edm.Int32`.
- Die Detailseite blendet aus, was zur Art nicht passt. Ist eine solche Angabe trotzdem gesetzt, bleibt sie sichtbar.
- Kombinationen, die keine Art beschreibt (etwa mehrzeilig und Link zugleich), bleiben erhalten, bis die Art geändert wird.

**Liste einer Entität**

Der Abschnitt „List“ einer Entität enthält für jedes Feld genau eine Zeile, auch für Verknüpfungen, Komponenten- und Audit-Felder. Diese Zeilen lassen sich nicht löschen. „Anlegen“ ergänzt eine Zeile für ein Feld einer verknüpften Entität.

- „Column“ und „Filter“ sind Positionen ab 1. Leer heißt: nicht angezeigt. Ist eine Position belegt, rücken die übrigen Zeilen nach hinten. Beim Sichern werden die Positionen lückenlos nummeriert.
- Eine Vorbelegung („Filter Default“) ist auch ohne Filterposition zulässig, aber nur für eigene Felder. Felder mit Einheit (Measures) können kein Filter sein.
- Felder verknüpfter Entitäten gibt man als Pfad an, z. B. `account/city`. Die Wertehilfe bietet die Felder direkt verknüpfter Entitäten an, längere Pfade (`account/owner/city`) tippt man ein. Jeder Schritt wird geprüft. Endet der Pfad auf einer Verknüpfung, zeigt die Spalte deren Titel.
- Eine neue Pfadzeile wird die letzte Spalte. Sie lässt sich wie jede Spalte verschieben, auch als Filter verwenden und wieder löschen. Ohne Position und andere Angaben entfällt sie beim Sichern.
- Über eine Sammlung (`_Orders/title`) lassen sich nur einfache Felder der direkt verknüpften Entität anzeigen. Solche Spalten zeigen alle Werte in einer Zelle, sie sind weder sortierbar noch als Filter zulässig. Längere Pfade über Sammlungen, die schon in `ddic.json` stehen, bleiben erhalten; Fiori zeigt sie nicht an.
- Pfade folgen Umbenennungen von Feldern und Verknüpfungen, auch in anderen Entitäten. Wird ein Teil des Pfads gelöscht, entfällt die Zeile.
- Wird ein Feld umbenannt, behält es seine Angaben. Wird es gelöscht, entfallen sie, auch in weiteren Ansichten.
- Angaben zu Feldern, die der Designer nicht kennt, erscheinen mit der Beschriftung „(unbekanntes Feld)“ und bleiben erhalten, bis sie geleert werden.
- „Additional List Views“ enthält die Spalten weiterer Ansichten, ebenfalls mit Feldern oder Pfaden. Eine Ansicht besteht, solange eine Spalte sie nennt. Filter gelten für alle Ansichten.
- Auf der Detailseite einer verknüpften Entität zeigt eine Liste die Spalten des Defaults ohne die Verknüpfung zurück: Die Verkaufschancen einer Firma zeigen also weder `account` noch `account/city`. Wäre das die einzige Spalte, bleibt sie stehen. Nennt die Facette unter „List View“ eine Ansicht, gilt diese unverändert, mit `default` also der vollständige Default.
- `role` einer Ansicht zeigt der Designer nicht an, der Wert bleibt in `ddic.json` erhalten.

Für einen Multiline-Abschnitt, dessen besondere Darstellung erhalten bleiben soll, wird in `EntityFacetSet` eine Facette mit `facet` gleich dem Feldnamen, optionalem `title` und gewünschtem `order` angelegt. In `EntityFacetFieldSet` wird dafür kein Kinddatensatz angelegt; so bleibt es ein eigener Langtext-Abschnitt statt einer normalen Feldgruppe.

`ValueHelpFilterSet` bezieht sich auf Filter in `AtomValueList::EntityRef`. Die ebenfalls unterstützte Eigenschaft `Relationship.value_list_filters` wird am Relationship im Dictionary konfiguriert; dafür gibt es kein eigenes Designer-Set.

**Regeln**

- Entitäten, Beziehungen und Apps brauchen ein gültiges Paket (`package_ID`). Für Komponenten und Festwertlisten ist `package` optional; im Paketformat werden unbekannte Pakete abgelehnt.
- Eine App braucht eine vorhandene Hauptentität (`main_entity_ID`) und ein Paket.
- Löschen einer Entität entfernt ihre Felder und Beziehungen. Löschen einer Festwertliste entfernt ihre Werte und die Zuordnung an Feldern.
- Doppelte Namen (Entität, Paket, App, Feld je Entität, Code je Festwertliste) werden abgelehnt.
- Entwürfe (Draft) gibt es im Designer nicht. Draft-Aktionen liefern den aktiven Satz zurück.
- Unbekannte Schlüssel in `ddic.json` bleiben beim Schreiben erhalten. Die Datei wird neu formatiert, Schlüssel sortiert.

**Wirksamkeit**

Die Runtime liest `ddic.json` nur beim Start. Nach Änderungen im Designer den Runtime-Server neu starten.
Das aufbereitete Dictionary wird zur Diagnose nach `DATA_DIR/active-ddic.json`
geschrieben. `DATA_DIR` muss daher auch beim PostgreSQL-Betrieb beschreibbar sein;
das Arbeitsverzeichnis des Servers muss nicht beschreibbar sein.

Die read-only Diagrammansicht unter `/ddic/diagram` visualisiert Entitäten, Schlüssel und Beziehungen. Im Designer zeigt sie den gespeicherten DDIC-Stand, in der Runtime das geladene Dictionary.
Die Startanordnung platziert die 1-Seite einer Beziehung oberhalb der N-Seite, soweit Zyklen dies zulassen.
Tabellen lassen sich einzeln durch Ziehen verschieben; die Beziehungslinien folgen dabei.
Ziehen am Hintergrund verschiebt den Ausschnitt. Manuelle Tabellenpositionen bleiben beim Filtern und
bei „Einpassen“ erhalten, aber nicht nach einem Neuladen der Seite. Das Dictionary wird dabei nicht verändert.

Der Quellcode der Diagrammansicht liegt in `fiori-server/frontend/ddic-diagram.ts`.
Im Repository-Wurzelverzeichnis installiert `npm ci` die Entwicklungswerkzeuge;
`npm run typecheck` prüft die Typen und `npm test` übersetzt die Ansicht und führt ihre Regressionstests aus.
`npm run build` erzeugt `fiori-server/static/ddic-diagram.js`, das zusammen mit der TypeScript-Quelle
versioniert und vom Rust-Server eingebettet wird. Nach Änderungen an TypeScript immer neu erzeugen,
bevor der Server gebaut wird. Unveränderte Rust-/Docker-Builds benötigen dadurch kein Node.js.

## 2b. Festwertlisten

Festwertlisten sind für Statuswerte und ähnliche kleine, selten geänderte Auswahllisten gedacht. Sie werden nur im Designer gepflegt.

**In `ddic.json`**

```json
"value_lists": [
  { "id": "1f057ed4-cc46-48f4-87ef-f005e060063b", "name": "OpportunityStage",
    "values": [ { "code": "open", "label": "Offen", "sort": 1 } ] }
],
"entities": [ { "name": "Opportunity", "fields": [
  { "Atom": { "name": "status", "edm_type": "Edm.String", "max_length": 20,
              "value_list": { "FieldValueList": { "list_id": "1f057ed4-…", "prefer_dialog": false } } } }
] } ]
```

- `id` ist eine UUID und wird von `list_id` referenziert. Ungültige UUIDs, doppelte IDs oder Namen und doppelte Codes brechen den Start der Runtime ab.
- `prefer_dialog: false` ergibt ein Dropdown, `true` einen Suchdialog.

**Runtime**

Beim Start schreibt die Runtime alle Werte in das generierte Set `FieldValueListItemsSet` (Felder `name`, `ListID`, `value`, `label`, `sort`). Das Set wird bei jedem Start vollständig neu aufgebaut. Die Wertehilfe-Annotation des Atoms zeigt darauf und filtert auf `ListID`.

**Im Designer**

Festwertliste anlegen (`ValueListSet`), Werte anlegen (`ValueSet` mit `list_ID`), dann im Atom (`FieldSet`) über `value_list_ID` zuordnen.

## 2c. Skripte (Hooks)

Aus `scripts/` innerhalb von `MODEL_ROOT` lädt die Runtime Skripte in Rhai (`<Entität>.rhai`) und Smalltalk (`<Entität>.st`), auch aus einem ZIP. Sie können Lese- und Schreibzugriffe prüfen oder verändern:

- `before_<op>` / `after_<op>` für `create`, `patch`, `delete`, `draft_edit`, `draft_activate`, `draft_prepare`
- `before_read` (Query, z. B. `$filter` ergänzen oder reduzieren) und `after_read` (einmal pro Request; Listen dürfen Sätze ändern oder entfernen)
- `throw "Meldung"` bricht den Request mit Fehler ab. Der Count wird um entfernte Sätze verringert.
- `log("Meldung")` schreibt eine INFO-Meldung ins Server-Tracing.
  `log(ctx)` oder `log(ctx.payload)` loggt Objektstrukturen als formatiertes JSON.
  Dabei werden alle enthaltenen Felder ausgegeben, auch personenbezogene Daten;
  im produktiven Betrieb nur gezielt ausgewählte Inhalte loggen.

Bei Dateisystemquellen werden Änderungen an den Dateien automatisch neu geladen; ZIP-Quellen werden beim Start eingelesen. Ein Skript mit Fehler bleibt wirkungslos und die vorherige Version aktiv. Der Designer nutzt keine Skripte.


## 3. Wo die Konfiguration abgelegt wird

```
pjl-runtime --designer --model-root export   Metamodell-Oberfläche, schreibt sofort
        |
        v
export/ddic.json             semantisches Dictionary (einzige Wahrheit)
        |  Start des Runtime-Servers (--model-root export)
        v
rel-data/data.sqlite         Fachdaten der Laufzeit
```

Wichtige Details:

- **Runtime** lädt `ddic.json` nur beim Start. Nach Änderungen im Designer muss der Runtime-Server neu gestartet werden. Ohne Dictionary bricht er mit einem Hinweis ab.
- **Schema**: Ohne `--schema` wird das Schema aus dem Dictionary abgeleitet, inklusive Migration neuer Tabellen. Mit `--schema` wird eine feste Schemadatei verwendet.
- **Store-Backend**: Standard ist SQLite unter `DATA_DIR`. Mit `STORE_PG_URL` läuft der Store in PostgreSQL.

### Persistenz-Hinweis

Der SQLite-Store läuft im Speicher und wird nur beim sauberen Beenden (SIGINT/SIGTERM) auf die Platte geschrieben (`server.rs`). Stürzt der Prozess ab, gehen Änderungen seit dem letzten Stopp verloren. Bei PostgreSQL entfällt dieses Problem.

## 4. Docker / Compose

- `Dockerfile`: Setzt `PORT=8080`, `DATA_DIR=/app/data`, `WEB_ROOT=/app/web`. Standard-Webressourcen sind im Binary eingebettet; `/app/web` ist nur für zusätzliche oder überschreibende Assets vorgesehen. Läuft als Nutzer `appuser`.
- `compose.yaml`:
  - Designer: derselbe Laufzeit-Code mit `DESIGNER=1`, Port `3033:8080`, Volume `export` (schreibbar).
  - Runtime: Port `3034:8080`, Env `MODEL_ROOT=/app/export`, Volume `export` **read-only**.
  - Optionaler Postgres-Dienst im Profil `dev` (Port 5433).

Der Austausch läuft über das gemeinsame Volume `export`. Der Runtime-Container startet erst nach dem Designer.

## 5. Auth

`fiori-server/src/auth.rs`: Der Server prüft keine Anmeldung. Ein vorgeschalteter Proxy (z. B. oauth2-proxy) setzt den Header `AUTH_USER_HEADER` (Standard `X-Forwarded-User`). Der Proxy muss diesen Header von Clients entfernen, sonst kann jeder Client die Identität selbst setzen. Mit `AUTH_REQUIRED` antwortet der Server ohne Header mit 401.

Unbekannte Benutzer legt der Server beim ersten Zugriff als aktiven `SystemUser` an. Ohne Header gilt der Default User `none@localhost`.

## 5a. Rollen und Rechte

Ohne weitere Angaben darf jeder aktive Benutzer alles. Mit `ROLES=1` darf er nur noch, was seine Rollen erlauben. Die Rollen selbst stehen in `ddic.json`, siehe `customizing-de.md`, Abschnitt 13. Hintergründe und genaue Regeln stehen in `konzept-rollen-de.md`.

**Einschalten**

1. Rollen in `ddic.json` festlegen.
2. `ADMIN_USERS` auf die Anmeldenamen der Administratoren setzen, mehrere mit Komma getrennt. Es zählt genau der Name, den der Proxy im Header sendet. Ohne diese Angabe startet der Server mit `ROLES` nicht.
3. `AUTH_REQUIRED=true` und `ROLES=1` setzen und den Server neu starten.
4. Als Administrator anmelden und die Rollen zuordnen.

Für die lokale Entwicklung ohne Proxy genügt `ROLES=1` mit `ADMIN_USERS=none@localhost`. Dann ist jeder ohne Header Administrator, für den Betrieb ist das nicht geeignet.

**Voraussetzung im Betrieb:** Der Proxy entfernt den Benutzer-Header aus Anfragen von außen, und der Server ist nicht am Proxy vorbei erreichbar. Sonst kann sich jeder als Administrator ausgeben.

**Zuordnen**

- App „System Users“: Benutzer öffnen, „Bearbeiten“, in der Tabelle „Roles“ je Rolle eine Zeile anlegen und sichern. Die Zahl der Rollen ist nicht begrenzt.
- App „Organization“: Einheiten anlegen, nur für die Stufe `org` nötig. Die Einheit eines Benutzers steht auf seiner Seite unter „Organizational Unit“, höchstens eine je Benutzer.

Eine geänderte Zuordnung wirkt ab der nächsten Anfrage. Launchpad und offene Apps zeigen neue Kacheln und Buttons erst nach dem Neuladen der Seite. Geänderte Rollen in `ddic.json` brauchen einen Neustart.

**Administrator**

Administrator ist, wer in `ADMIN_USERS` steht oder die eingebaute Rolle `admin` hat. Benutzer aus `ADMIN_USERS` bleiben es unabhängig von der Zuordnung. Nur Administratoren können:

- Benutzer und Einheiten pflegen und Rollen zuordnen
- Festwertlisten ändern
- `/status`, `/status/logs`, `/ddic/diagram`, `/Service/info` und `/Service/reload` aufrufen. Das gilt auch für Überwachungswerkzeuge: Sie brauchen einen Benutzer mit dieser Rolle.

**Hinweise**

- Eine Zuordnung zu einer Rolle, die es im Modell nicht mehr gibt, hat keine Wirkung. Der Server meldet sie beim Start als Warnung im Log.
- Die Namen `SystemOrgUnit`, `SystemUserRole` und `SystemRole` darf das Modell mit `ROLES` nicht selbst verwenden.
- Mit fester Schemadatei (`SCHEMA`) muss diese `SystemOrgUnitSet`, `SystemUserRoleSet` und `SystemRoleSet` sowie die Spalte `org_unit_ID` in `SystemUserSet` enthalten.
- Die 3270-Schnittstelle kennt keine Benutzer und prüft keine Rollen. Sie ist standardmäßig aus und lauscht nur lokal.
- Im Designer gibt es keine Rollen. Er behält sie beim Sichern bei, zeigt sie aber nicht an. Wer den Designer erreicht, kann das ganze Modell ändern.

## 6. Erweiterungen (Code, keine Konfiguration)

`fiori-server/src/extension.rs`: Ein Binary kann `Extension`s einreichen, um zusätzliche Routen, UI5-Pfade, Object-Page-Sections und Listenspalten zu ergänzen. Das ist Code, keine Konfigurationsdatei.

## 7. JSON-Import

Mit `JSON_IMPORT=1` ergänzt der Server die Entität `JsonImport` samt App „Json Imports“ und die Festwertliste `JsonImportTarget`. Beide Namen darf das Modell dann nicht selbst verwenden. Jeder Satz beschreibt einen Import: Zielentität, JQ-Skript und Abgleichfelder. Konzept und Regeln stehen in `konzept-json-import-de.md`.

- Bedienung: Satz markieren oder öffnen, „Import Json Data“ wählen, Datei auswählen. Nach dem Probelauf startet „Importieren“ den Import.
- Aufruf ohne Oberfläche: `POST /import/<ID>?mode=check` (Probelauf) oder `mode=run`, die Datei als Body mit `Content-Type: application/json`, höchstens 20 MB. Die Antwort ist der Bericht als JSON.
- Es läuft immer nur ein Import gleichzeitig, weitere warten.
- **Rechte:** Ohne `ROLES` kann jeder Benutzer mit Zugriff Importe ausführen und Skripte ändern. Deshalb ist die Funktion standardmäßig aus. Mit Rollen braucht der Benutzer zum Starten die Aktion `import` auf `JsonImport` und das Leserecht für alle Sätze der Zielentität; geschrieben wird nur, was er dort selbst anlegen oder ändern darf (Abschnitt 5a).
- Mit fester Schemadatei (`SCHEMA`) muss diese `JsonImportSet` und `JsonImportTargetSet` enthalten.
- Unter Windows gilt für JQ-Skripte nur das Zeitlimit von 30 Sekunden, keine Speichergrenze.

## Auffälligkeiten

1. **Designer-Datei wird beim Schreiben neu formatiert**: Schlüssel werden alphabetisch sortiert, Formatierung ist Standard-JSON. Der Inhalt bleibt semantisch gleich.
2. **Nicht alle Dictionary-Eigenschaften haben ein eigenes Designer-Set.** Die persistierten Sets oben beschreiben den Pflegeumfang; nicht abgebildete Eigenschaften bleiben beim Schreiben aus dem Basis-JSON erhalten, sind aber nicht zwingend über die Designer-Oberfläche änderbar.
3. **Store nur bei sauberem Stopp persistiert** (siehe Abschnitt 3).
4. **Runtime lädt Modelländerungen nicht live nach.** Neustart nötig.

---

## Anhang A: Startparameter

Jede Option kann als CLI-Flag oder über die angegebene Umgebungsvariable gesetzt werden. Ein CLI-Flag hat Vorrang vor der Umgebungsvariable.

| Flag | Env | Default | Beschreibung |
|---|---|---|---|
| `--port` | `PORT` | `3034` | HTTP-Port |
| `--bind` | `BIND` | `0.0.0.0` | Lauschadresse des HTTP-Servers |
| `--data-dir` | `DATA_DIR` | `rel-data` | Verzeichnis des SQLite-Stores und der Laufzeitdateien |
| `--web-root` | `WEB_ROOT` | – (eingebettete Standardressourcen) | Optionales Verzeichnis für zusätzliche oder überschreibende Web-Assets |
| `--ddic-overlay` | `DDIC_OVERLAY` | – | Optionales Overlay relativ zu `MODEL_ROOT`; nur im Laufzeitmodus |
| `--schema` | `SCHEMA` | abgeleitet | Optionale feste Schemadatei (JSON) |
| `--designer` | `DESIGNER` | aus | Designer-Modus: schreibt Änderungen in `ddic.json` |
| `--auth-user-header` | `AUTH_USER_HEADER` | `X-Forwarded-User` | Benutzer-Header des Auth-Proxys |
| `--auth-required` | `AUTH_REQUIRED` | aus | Ohne Benutzer-Header mit 401 antworten; als Umgebungsvariable nur `true` oder `false`, nicht `1` |
| `--roles` | `ROLES` | aus | Rollen und Rechte prüfen (Abschnitt 5a); braucht `ADMIN_USERS`; nicht im Designer |
| `--admin-users` | `ADMIN_USERS` | – | Anmeldenamen der Administratoren, mehrere mit Komma getrennt; wirkt nur mit `ROLES` |
| `--json-import` | `JSON_IMPORT` | aus | JSON-Import mit der Entität `JsonImport` (Abschnitt 7); nicht im Designer |
| `--store-pg-url` | `STORE_PG_URL` | – (SQLite) | PostgreSQL-Verbindung |
| `--term3270-port` | `TERM3270_PORT` | deaktiviert | Port der optionalen 3270-Statusschnittstelle |
| `--term3270-bind` | `TERM3270_BIND` | `127.0.0.1` | Lauschadresse der 3270-Schnittstelle |
| `--proxy-upstream` | `PROXY_UPSTREAMS` | – | Zieldienste der Weiterleitungen als `name=http://host/pfad`, mehrere mit Komma getrennt; ohne Zugangsdaten in der Adresse. Siehe `customizing-de.md`, Abschnitt 11 |
| `--fiori-root` | `FIORI_ROOT` | – | Optionale Quelle zusätzlicher oder überschreibender Web-Assets (`file://` oder `zip://`); hat Vorrang vor `WEB_ROOT` |
| `--model-root` | `MODEL_ROOT` | erforderlich | Gemeinsame Quelle für Modell, Skripte und Extensions (`file://` oder `zip://`; Designer nur Dateisystem) |

`--designer` aktiviert den Designer, ändert aber nicht den Standardport. Für einen separaten Designer-Port muss `--port` bzw. `PORT` gesetzt werden.


## Anhang B: Zentrale Designer-Record-Felder

Die vollständigen Sets und ihre Abbildung in `ddic.json` stehen in Abschnitt 2a. Hier sind die wichtigsten Felder der Kern-Sets zusammengefasst:

**PackageSet**: `name`

Das Designer-Metamodell enthält zusätzlich `title` und `description`. Der aktuelle `DdicStore` übernimmt beim Schreiben jedoch nur `name`; Änderungen an diesen beiden Feldern werden nicht ins Dictionary zurückgeschrieben.

**EntitySet**: `name`, `plural`, `type_name`, `title_field`, `draft_enabled`, `audited`, `package_ID`. Im Dictionary entspricht `plural` dem `type_name_plural`.

**FieldSet**: `entity_ID`, `name`, `label`, `kind` (`Atom` oder `Measure`), `type` (EDM-Typ), `package`, `max_length`, `precision`, `scale`, `computed`, `immutable`, `multiline`, `link`, `display_format` sowie Wertehilfe-Einstellungen. Side Effects und `EntityRef`-Filter werden in Kind-Sets gespeichert. `category` (Art), `reference` (Bezug) und `position` leitet der Designer daraus ab; Eingaben schreibt er in die genannten Angaben zurück.

**RelationSet**: `name`, `one_ID`, `many_ID`, `source_field`, `target_field`, `owned`, `package`, `one_label`, `many_label`. Bleiben die Navigationsnamen leer, setzt der Designer sie beim Speichern: `source_field` (`one_field`) auf `_<Many-Entität>`, z. B. `_Address`, und `target_field` (`many_property`) auf die One-Entität in Kleinschreibung mit Unterstrichen, z. B. `account`. Ist der Name schon vergeben, folgt eine Nummer (`account_2`). In `ddic.json` sind beide Angaben Pflicht; fehlen sie, startet der Server mit einer Fehlermeldung nicht.

**AppSet**: `name`, `title`, `subtitle`, `icon`, `main_entity_ID`, `package_ID`. Die Apps erscheinen als Kacheln im Launchpad (`flp.rs`, Route `/flp/`); Icons haben das Format `sap-icon://...`.

**ValueListSet**: `name`, `code_key` (Festwertliste, ID ist die Listen-UUID)

**ValueSet**: `value` (Code), `label`, `sort`, `list_ID`

`FieldSet.value_list_ID` ordnet ein Atom einer Festwertliste zu. Weitere UI-, Listen-, Seed- und Komponenten-Sets sind in der Tabelle in Abschnitt 2a aufgeführt.

Der frühere Hook `EntityDefaultsHook`, der beim Anlegen einer Entität `name` und `title` erzeugte, ist entfernt. Beim Anlegen einer Entität erzeugt der `DdicStore` nur noch das Feld `name` (Standard-Titelfeld). Es lässt sich löschen und wird nicht erneut angelegt.

## Anhang C: Dictionary-Eigenschaften

Die hier genannten Entitäts- und UI-Eigenschaften werden über die in Abschnitt 2a aufgeführten Sets abgebildet. Nicht jede Dictionary-Eigenschaft ist ein eigenes Designer-Feld; insbesondere hat `Relationship.value_list_filters` derzeit kein separates Set.

**Entity (`EntitySpec`)**
- `name`, `package`, `type_name`, `type_name_plural`, `draft_enabled`, `audited`
- `fields`: Liste von `FieldSpec`
- `list_views`: Liste von `ListView` (Designer oder `ddic.json`)
- `filter_defaults`, `selection_fields`, `facets`, `seed`
- `title_field`: eigenes Feld vom Typ `Edm.String` mit der menschenlesbaren Bezeichnung eines Datensatzes. Ohne Angabe gilt `name`, falls vorhanden, siehe `docs/customizing-de.md`
- `search_fields`: Felder, die das Suchfeld (`$search`) durchsucht, siehe `docs/customizing-de.md`. Kein eigenes Designer-Set; der Wert bleibt beim Speichern erhalten

**FieldSpec**
- `Atom`: `name`, `label`, `edm_type`, `package`, `max_length`, `precision`, `scale`, `computed` (nicht editierbar), `immutable` (nach Anlage schreibgeschützt), `value_list`
- Die Festwertlisten selbst (`value_lists`) sind eine Ebene über den Entitäten, siehe Abschnitt 2b.
- `Measure`: Betrag/Menge mit Währungs- oder Einheitsfeld (`MeasureKind::Currency` oder `Unit`)
- `Lookup`: `name`, `entity`, `collection`, `owned`

**AtomValueList** (Wertehilfe)
- `FieldValueList { list_id, prefer_dialog }`: Dropdown oder Dialog aus einer Festwertliste (Abschnitt 2b)
- `EntityRef { entity_set, key_property, display_property, filters, prefer_dialog }`: Wertehilfe aus einer anderen EntitySet, optional gefiltert über `ValueListFilter { local_property, target_property }`

**ListView**
- `name` (`default` ist die Standardansicht), `role` (heute ohne Wirkung), `columns` (Liste von `ListColumn`)

**ListColumn**
- `field` (Atom oder einwertige Navigation als `nav/feld`), optional `width` (CSS: `px`, `rem`, `em`, `%`, `auto`), optional `priority` (`high`, `medium`, `low` -> `UI.Importance`)
- In `ddic.json` genügt ein blosser Feldname als String

**Relationship**
- `name`, `one`, `one_field`, `many`, `many_property`, `owned` (Komposition mit Draft-Mitnahme, sonst Assoziation), `package`
- `value_list_filters`: optionale Kontextfilter für die Wertehilfe der Einzelnavigation (`many_property`). Jeder Filter ordnet `local_property` einer Property im Ziel (`target_property`) zu.
- `value_list_source`: alternative Quelle `{ "entity": "...", "key_property": "..." }` für die Wertehilfe. Der Schlüsselwert aus der Quelle wird in das Lookup-Feld geschrieben; Filterziele beziehen sich auf die Quellen-Entity. `use_local_draft: true` verwendet deren zum lokalen Datensatz passenden Draft-Stand.
- Die Designer-`RelationSet`-Oberfläche hat keine eigenen Felder für `value_list_filters` oder `value_list_source`; beide Eigenschaften können direkt im Dictionary gepflegt werden.
- Optional `ConditionalRef` mit `Condition::SubsetOf`: beschränkt die Auswahl auf die Sammlung einer anderen Beziehung

Beispiel: Beim Auswählen eines Ansprechpartners für eine Rechnung nur Ansprechpartner derselben Firma anbieten:

```json
{
  "name": "invoice_contacts",
  "package": "crm",
  "one": "Contact",
  "one_field": "_Invoices",
  "many": "Invoice",
  "many_property": "contact",
  "value_list_filters": [
    { "local_property": "company", "target_property": "company" }
  ]
}
```

`company` ist dabei jeweils eine einwertige Lookup-Navigation; der Server löst sie auf die zugehörige Fremdschlüssel-Property auf (z. B. `company_ID`). Alternativ können die Fremdschlüssel-Properties direkt angegeben werden.
Voraussetzung ist, dass `Invoice` und `Contact` jeweils ein entsprechendes `company`-Lookup besitzen.

Mitglieder als Auswahlquelle eines Projekt-Lookups:

```json
{
  "name": "contact_prim_projects",
  "package": "workbench",
  "one": "Contact",
  "one_field": "_Projects",
  "many": "Project",
  "many_property": "primary_contact",
  "value_list_source": {
    "entity": "ProjectMember",
    "key_property": "contact",
    "use_local_draft": true
  },
  "value_list_filters": [
    { "local_property": "ID", "target_property": "project" }
  ]
}
```

`key_property` und Filterziele dürfen einwertige Lookups sein; der Server löst sie auf ihre Fremdschlüssel-Properties auf. Die Quellen-Entity benötigt ein Titelfeld (`title_field` oder ein String-Feld `name`); der Schlüsseltyp und die Typen der Filter müssen zu den jeweiligen lokalen Properties passen. Bei `use_local_draft` müssen beide Entities Drafts unterstützen; das ist insbesondere für eine Komposition wie die Projektmitglieder geeignet.

Der Server stellt für die Wertehilfe eine schreibgeschützte Sicht bereit und verlangt alle konfigurierten Kontextfilter. Einträge ohne Schlüsselwert werden ausgeblendet. Bei einer passenden Komposition wird die Wertehilfe nach Änderungen an den Kindern automatisch aktualisiert. Ohne `use_local_draft` werden bei Draft-fähigen Quellen aktive Einträge verwendet. Die Einschränkung gilt für die Wertehilfe, nicht als serverseitige Validierung direkter Schreibzugriffe.

**App (`App`)**
- `name`, `title`, `main_entity`, `subtitle`, `icon`, `package`
- `action` ist fest `display`, die URL ist `./apps/<main_entity>/`

**Package**
- `name`

**Role** (`roles`, nur in der Hauptdatei)
- `name`, `label`, `default`, `grants`; siehe `customizing-de.md`, Abschnitt 13. Kein eigenes Designer-Set; der Wert bleibt beim Speichern erhalten

## Anhang D: Umgebung der Container

| Variable | Wo gesetzt | Wert |
|---|---|---|
| `PORT` | Dockerfile | 8080 |
| `DATA_DIR` | Dockerfile | `/app/data` |
| `WEB_ROOT` | Dockerfile | `/app/web` (optionales Overlay-Verzeichnis; Standardressourcen im Binary) |
| `DDIC` | compose (runtime, designer) | `/app/export/ddic.json` |
| `DESIGNER` | compose (designer) | `1` |

Volumes: `runtime-data` → `/app/data` (Runtime), `export` → `/app/export` (Designer rw, Runtime ro).

## Anhang E: Dateien mit Konfigurationscharakter

| Datei | Inhalt |
|---|---|
| `fiori-server/src/config.rs` | Alle Startparameter und Defaults |
| `compose.yaml` | Container-Setup, Ports, Volumes |
| `Dockerfile` | Image, Env-Defaults, Nutzer |
| `export/ddic.json` | Modell, vom Designer gepflegt und von der Runtime gelesen |
