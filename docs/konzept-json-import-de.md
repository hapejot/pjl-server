# Konzept: JSON-Import über eine Systementität

Status: abgestimmt, Umsetzung begonnen.

## Ziel

Wiederkehrende Importe sollen im Server hinterlegt und aus der Oberfläche gestartet werden können. Ein Datensatz beschreibt, in welche Entität importiert wird und wie die JSON-Datei dafür umgeformt wird. Der Benutzer wählt den Datensatz aus, startet „Import Json Data“ und lädt eine Datei von seinem Rechner hoch.

Typischer Fall: Eine Excel-Liste wird mit `scripts/xlsx2json.py` in JSON gewandelt und dann in Firmen und Kontakte importiert.

## Heutiger Stand

`scripts/odata-import.py` kann das Wesentliche, aber nur auf der Kommandozeile:

| Problem | Ursache |
|---|---|
| Vorhandene Sätze werden doppelt angelegt, wenn sie nicht aus einem Import stammen | Sätze ohne `ID` bekommen eine aus dem Namen berechnete GUID; verglichen wird nur sie |
| Verweise auf Namen mit `/` schlagen fehl | `A/B GmbH` wird als Pfad „Elternsatz/Name“ gelesen |
| Die Umformung liegt außerhalb des Servers | `jq`-Skripte und Zwischendateien auf dem eigenen Rechner |

Das Python-Skript bleibt für das Sichern und Zurückspielen ganzer Datenbestände erhalten.

## Vorschlag

### Entität `JsonImport`

Der Server ergänzt die Entität beim Laden im Speicher, wie heute `SystemUser`. Sie gehört zum Paket `core` und bekommt eine eigene App.

| Feld | Bedeutung | Beispiel |
|---|---|---|
| `name` | Bezeichnung, eindeutig | `Kontakte aus Excel` |
| `target_entity` | genau eine Zielentität | `Contact` |
| `script` | JQ-Skript, mehrzeilig | siehe unten |
| `match_fields` | Felder, an denen ein vorhandener Satz erkannt wird, Pflicht | `lower(name), lower(account_ID)` |

Beim Sichern prüft der Server, ob die Zielentität und die Abgleichfelder existieren und das Skript lesbar ist. Leere Abgleichfelder sind ein Fehler, sonst entstünden beim zweiten Lauf Duplikate. `SystemUser`, `JsonImport` und Festwertlisten sind als Ziel nicht erlaubt.

Enthält eine Datei Daten für mehrere Entitäten, wird je Entität ein eigener Datensatz angelegt und die Datei mehrmals hochgeladen, übergeordnete Sätze zuerst.

### Abgleichfelder

`match_fields` ist eine Liste, getrennt durch Kommas. Ein Eintrag ist ein Feldname oder eine Funktion auf einem Feld:

| Eintrag | Vergleich |
|---|---|
| `name` | exakt, Groß-/Kleinschreibung zählt |
| `lower(name)` | beide Seiten in Kleinbuchstaben |
| `upper(name)` | beide Seiten in Großbuchstaben |

Die Funktionen gelten nur für den Vergleich. Mit `lower(name)` gelten `Muster GmbH` und `muster gmbh` als dieselbe Firma. Ein neuer Satz bekommt die Schreibweise aus der Datei, bei einem vorhandenen bleibt die gespeicherte. Unbekannte Funktionen werden beim Sichern abgelehnt; weitere lassen sich später ergänzen. Erlaubt sind die Funktionen auf Textfeldern und Verweisen. Mit `lower(account_ID)` findet `MUSTER GMBH` in der Datei auch die Firma `Muster GmbH`; gibt es eine Firma in genau dieser Schreibweise, geht sie vor.

### Skript

Das Skript erhält die hochgeladene Datei und liefert eine Liste von Sätzen der Zielentität:

```jq
# Zielentität Account, Abgleich über: name
[.Kunden.rows[] | select(.Firma) | {name: .Firma}] | unique
```

```jq
# Zielentität Contact, Abgleich über: name, account_ID
[.Kunden.rows[] | select(.Name) | {name: .Name, account_ID: .Firma}] | unique
```

### Ablauf

1. Datensatz in der Liste auswählen und „Import Json Data“ starten.
2. Datei auswählen. Der Server führt einen Probelauf aus und schreibt nichts.
3. Der Dialog zeigt die Anzahl neuer, geänderter, unveränderter und fehlerhafter Sätze sowie die ersten Fehlermeldungen.
4. Nach der Bestätigung wird importiert und das Ergebnis angezeigt.

### Regeln beim Import

- **Werte:** Leerzeichen am Anfang und Ende von Texten entfallen, leere Texte gelten als `null`. Zahlen werden in Textfeldern zu Text. Dezimalzahlen als Text brauchen einen Punkt, Datumswerte das Format `JJJJ-MM-TT`, Zeitpunkte eine Zeitzone. Unbekannte Felder sind ein Fehler, damit Tippfehler auffallen.
- **Verweise:** `..._ID` darf eine GUID oder den Namen des Zielsatzes enthalten. Gesucht wird zuerst der ganze Text als Name, danach als Pfad „Elternsatz/Name“. Groß- und Kleinschreibung zählt, außer das Feld steht mit `lower` oder `upper` in den Abgleichfeldern. Kein oder mehrere Treffer sind ein Fehler. Bei Festwertlisten gilt auch der Code. Sätze, die derselbe Import erst anlegt, werden noch nicht gefunden; dafür ist ein zweiter Lauf nötig.
- **Abgleich:** Verglichen wird mit aktiven Sätzen, alle Abgleichfelder müssen übereinstimmen, wie in `match_fields` angegeben. Ein Treffer wird geändert, kein Treffer angelegt, mehrere Treffer sind ein Fehler.
- **Änderungen:** Geschrieben werden nur Felder, die das Skript liefert und die abweichen. Ein geliefertes `null` leert das Feld; soll der alte Wert bleiben, darf das Skript das Feld nicht liefern. Der Import löscht keine Sätze.
- **Doppelte Sätze in der Datei:** Gleiche Sätze zählen einmal. Stimmen nur die Abgleichfelder überein und andere Werte nicht, ist das ein Fehler. Unterscheidet sich nur die Schreibweise in einem Feld mit `lower` oder `upper`, gilt der erste Satz.
- **Entwürfe:** Hat ein Satz oder sein übergeordneter Satz einen offenen Entwurf, wird er nicht geändert, sondern gemeldet. Das entspricht den Skript-Aktionen.

Der Import nutzt den normalen Schreibweg. Audit-Felder werden gesetzt, Smalltalk- und Rhai-Skripte der Zielentität laufen mit.

## Technik

### JQ im Server

Vorgesehen ist `jaq`, eine jq-Umsetzung in Rust (MIT-Lizenz). Ein installiertes `jq` ist nicht nötig. Beide Skripte oben wurden in ähnlicher Form mit `jaq` 3.2.0 ausgeführt. `jaq` stimmt nicht in allen Einzelheiten mit `jq` überein; Skripte müssen deshalb mit dem Probelauf im Server geprüft werden.

Ein Skript darf den Server weder ausspähen noch blockieren. In der Standardausstattung wäre beides möglich:

| Risiko | Beispiel |
|---|---|
| Umgebungsvariablen lesen, darunter `STORE_PG_URL` mit dem Datenbankpasswort | `env` |
| Dateien des Servers einbinden | `import`, `include` |
| Prozess beenden | `halt` |
| Endlos laufen oder den Speicher füllen | `def f: f; f` |

Das Skript läuft deshalb in einem eigenen Prozess: Das Server-Binary startet sich selbst in einem internen Modus, mit leerer Umgebung und begrenzter Laufzeit (Vorschlag: 30 Sekunden). `env`, `import` und `include` werden zusätzlich gesperrt. Ein Thread im Server reicht nicht, weil er sich von außen nicht abbrechen lässt.

### Route und Oberfläche

- `POST /import/{ID}?mode=check` für den Probelauf, `mode=run` für den Import, die Datei steht im Body. Gebundene Aktionen des Servers haben keine Parameter, deshalb eine eigene Route.
- Die Größe ist begrenzt (Vorschlag: 20 MB). Ohne eigene Angabe gälte die Vorgabe von axum mit 2 MB.
- Ein Button in der Liste und auf der Detailseite öffnet einen Dialog mit Dateiauswahl. In der Liste muss genau ein Satz markiert sein, im Entwurf fehlt der Button. Hat ein Satz einen offenen Entwurf, wird mit der gesicherten Fassung importiert.
- Für die Zielentität gibt es eine Auswahlhilfe mit den Entitäten des Modells. Der Server erzeugt dafür die Festwertliste `JsonImportTarget`, gespeichert wird der Name der Entität.

### Einschalten

Die Funktion ist standardmäßig aus und wird mit `JSON_IMPORT=1` eingeschaltet. Ohne diese Angabe gibt es weder Entität noch App noch Route. Im Designer steht sie nicht zur Verfügung.

### Protokoll

Jeder Import schreibt Benutzer, Bezeichnung und Anzahlen in das Server-Log, aber keine Inhalte aus der Datei.

## Grenzen

- **Kein gemeinsames Zurücknehmen:** Fehlerhafte Sätze werden gemeldet, die übrigen bleiben geschrieben. Dank Abgleich kann derselbe Import nach der Korrektur wiederholt werden.
- **Probelauf ohne Skripte der Zielentität:** Was ein Hook ablehnt, zeigt sich erst beim echten Import.
- **Definitionen sind Laufzeitdaten:** Sie liegen in der Datenbank, nicht in `ddic.json`, und werden nicht mit dem Modell ausgeliefert.

## Nächster Schritt: Rollen

Der Server kennt noch keine Rollen. Ist der Import eingeschaltet, kann ihn jeder Benutzer mit Zugriff ausführen und auch die Skripte ändern. Bis es Rollen gibt, sollte er nur in Umgebungen aktiv sein, in denen alle Benutzer alle Daten ändern dürfen.

Das Rollenkonzept folgt als eigenes Konzept. Für den Import muss es mindestens unterscheiden:

1. **Importe pflegen:** Datensätze und Skripte in `JsonImport` anlegen und ändern.
2. **Importe ausführen:** vorhandene Definitionen starten.
3. **Zielentität schreiben:** Der Import darf nicht mehr erlauben als der Benutzer in der Zielentität selbst darf.

## Umsetzung

1. `jaq` einbinden und in einem abgeschotteten Prozess ausführen, mit Tests zu den vier Risiken.
2. Importlogik im Server: Verweise, Abgleich, Probelauf, Bericht.
3. Entität, App, Schalter `JSON_IMPORT` und Route.
4. Button und Dialog in der Oberfläche.
5. `docs/config.md` und `docs/customizing-de.md` ergänzen.

## Entschieden

1. **Leere Abgleichfelder** sind ein Fehler.
2. **Groß-/Kleinschreibung** wird je Feld über `lower(...)` und `upper(...)` in `match_fields` geregelt.
3. **Dateiformat:** Der Server nimmt nur JSON an. Excel-Dateien wandelt vorher `xlsx2json.py`.
