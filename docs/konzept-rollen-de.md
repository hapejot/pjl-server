# Konzept: Rollen und Rechte

Status: umgesetzt. Bedienung und Einrichtung stehen in `config.md`, Abschnitt 5a, und `customizing-de.md`, Abschnitt 13.

## Ziel

Der Server soll unterscheiden, wer welche Daten lesen und ändern und wer welche Funktionen starten darf. Heute darf jeder aktive Benutzer alles. Anlass ist der JSON-Import: Wer ihn erreicht, kann Daten in fast jede Entität schreiben und die Skripte ändern.

## Stand vor den Rollen

- **Anmeldung:** Ein vorgeschalteter Proxy meldet den Benutzer an und setzt den Header `X-Forwarded-User`. Der Server vertraut diesem Header.
- **Benutzer:** Unbekannte Benutzer legt der Server beim ersten Zugriff als aktiven `SystemUser` an. Ohne Header gilt der Default User `none@localhost`, sofern `AUTH_REQUIRED` nicht gesetzt ist.
- **Rechte:** Es gibt nur aktiv oder inaktiv. Jeder aktive Benutzer kann auch andere Benutzer ändern oder deaktivieren.

Offen für alle sind außerdem `/status`, `/status/logs`, `/ddic/diagram` und `POST /Service/reload`.

## Vorschlag

### Rolle, Recht, Zuordnung

- Eine **Rolle** bündelt Rechte, zum Beispiel „Vertrieb“. Rollen gehören zum Modell und stehen in `ddic.json`.
- Ein **Recht** gilt für eine Entität: lesen, anlegen, ändern, löschen oder eine bestimmte Aktion starten.
- Zu jedem Recht gehört eine **Stufe**. Sie bestimmt, für welche Sätze es gilt.
- Die **Zuordnung** von Rollen zu Benutzern sind Laufzeitdaten und werden in der App „System Users“ gepflegt.

Rechte gelten immer für den ganzen Datensatz, nie für einzelne Felder. Sie werden nur erteilt, nie entzogen: Hat ein Benutzer mehrere Rollen, gilt je Recht die höchste Stufe. Ohne Rolle darf er nichts.

Rollen im Modell passen zu dem, was sie beschreiben: Entitäten und Aktionen. Sie sind versioniert, werden beim Start geprüft und mit dem Modell ausgeliefert. Eine neue oder geänderte Rolle braucht dafür einen Neustart, eine geänderte Zuordnung nicht.

### Stufen

| Stufe | In `ddic.json` | Gilt für |
|---|---|---|
| keine | `none` oder weglassen | keinen Satz |
| eigene | `own` | Sätze, deren `Owner` der Benutzer ist |
| eigene Organisation | `org` | Sätze, deren `Owner` zur Organisation des Benutzers gehört, und die eigenen |
| alle | `all` | jeden Satz, auch ohne `Owner` |

Jede Stufe schließt die vorherige ein. Für die einzelnen Rechte heißt das:

- **Lesen:** Andere Sätze gibt es für den Benutzer nicht. Sie fehlen in Listen und Anzahlen, ein direkter Aufruf ergibt 404.
- **Anlegen:** Die Stufe begrenzt, wer als `Owner` eingetragen werden darf. Mit `own` nur der Benutzer selbst, mit `org` auch Kollegen. Ohne Angabe trägt der Server wie heute den Benutzer ein.
- **Ändern:** Der Satz muss vorher und nachher in der Stufe liegen. Mit `own` kann man einen Satz also nicht an jemand anderen abgeben.
- **Löschen und Aktionen:** Der Satz muss in der Stufe liegen.

Keine Stufe darf höher sein als die für Lesen. Wer alle Firmen ändern soll, muss auch alle lesen dürfen.

### Schreibweise

```json
"roles": [
  {
    "name": "sales",
    "label": "Vertrieb",
    "grants": [
      { "entity": "Account", "read": "all", "create": "own", "update": "org", "delete": "own" },
      { "entity": "Opportunity", "read": "org", "create": "own", "update": "own" },
      { "entity": "JsonImport", "read": "all", "actions": { "import": "all" } }
    ]
  },
  {
    "name": "reader",
    "label": "Nur lesen",
    "default": true,
    "grants": [{ "entity": "*", "read": "all" }]
  }
]
```

| Angabe | Bedeutung |
|---|---|
| `entity` | Name der Entität. `*` steht für alle Entitäten des Modells, aber nie für `SystemUser` und `JsonImport` |
| `read`, `create`, `update`, `delete` | Stufe des Rechts |
| `actions` | Stufe je Aktion, `*` für alle Aktionen der Entität |
| `default` | Rolle gilt für jeden aktiven Benutzer, ohne Zuordnung |

`roles` steht in der Hauptdatei, nicht in Paketdateien. Beim Start sind Fehler:

- unbekannte Entitäten, Aktionen, Stufen und Angaben sowie doppelte Rollen und doppelte Einträge für eine Entität
- eine Stufe über der für Lesen
- `own` oder `org` für eine Entität ohne Feld `Owner`. Bei `*` gilt dort `none`
- Rechte für untergeordnete Entitäten einer Komposition und für Festwertlisten, denn sie haben eigene Regeln
- andere Rechte als Lesen für `SystemUser`
- eine Rolle namens `admin`

`JsonImport` darf auch genannt werden, wenn der Import ausgeschaltet ist. Bei `SystemUser` meint „eigene“ den eigenen Benutzer.

### Organisation

Die Stufe `org` braucht eine Organisationsstruktur, die es heute nicht gibt:

- Eine neue Entität `SystemOrgUnit` mit Name und übergeordneter Einheit bildet einen Baum.
- Jeder Benutzer gehört zu höchstens einer Einheit. Zuordnung und Baum pflegt der Administrator als Laufzeitdaten.
- Zur eigenen Organisation zählen die eigene Einheit und alle darunter. Eine Vertriebsleitung erreicht damit die Sätze ihrer Teams, ein Team aber nicht die der Leitung oder eines Nachbarteams.
- Die Organisation eines Satzes ergibt sich aus seinem `Owner`. Wechselt jemand die Abteilung, wechseln seine Sätze mit. Soll ein Satz bleiben, bekommt er vorher einen neuen `Owner`.
- Wer keiner Einheit angehört, erreicht mit `org` nur die eigenen Sätze.

### Administrator

Die Rolle `admin` ist eingebaut und darf alles. Nur sie darf Benutzer ändern, Rollen zuordnen und die technischen Seiten aufrufen.

Den ersten Administrator bestimmt der Startparameter `ADMIN_USERS`, eine Liste von Benutzernamen. Diese Benutzer sind immer Administrator, unabhängig von der Zuordnung. So kann man sich nicht aussperren. Für die lokale Entwicklung genügt `ADMIN_USERS=none@localhost`.

### Regeln

- **Kompositionen:** Untergeordnete Sätze folgen dem übergeordneten, auch bei der Stufe. Es zählt der `Owner` der Bestellung, nicht der einer Position. Wer eine Bestellung ändern darf, darf ihre Positionen anlegen, ändern und löschen. Eigene Rechte für die Positionen gibt es nicht.
- **Entwürfe:** Ein neuer Entwurf braucht `create`, das Bearbeiten eines vorhandenen Satzes `update`. Beim Aktivieren wird erneut geprüft, für die Stufe zählt der aktive Satz. Den eigenen Entwurf darf man immer verwerfen. Fremde Entwürfe darf nur ändern, sichern oder verwerfen, wer das Recht am Satz hat; gibt es noch keinen aktiven Satz, zählt `create`.
- **Verknüpfte Sätze:** Sie folgen streng ihren eigenen Rechten. Wer eine Firma nicht lesen darf, sieht am Kontakt auch ihren Namen nicht; das Feld bleibt leer. Die ID der Firma ist ein Feld des Kontakts und bleibt technisch sichtbar. Dasselbe gilt für „Owner“ und „Created By“: Namen anderer Benutzer sieht nur, wer `SystemUser` lesen darf. Sinnvolle Rollen erlauben deshalb meist beides.
- **Filtern, Sortieren, Suchen, Auswerten:** Führt ein Pfad auf eine andere Entität, etwa `account/city`, braucht er dort die Lesestufe `all`. Sonst wird die Anfrage abgelehnt, denn Werte ließen sich durch Ausprobieren erraten. Die freie Suche lässt solche Felder aus.
- **Auswahlhilfen** zeigen nur Sätze, die der Benutzer lesen darf. Festwertlisten darf jeder aktive Benutzer lesen, ändern kann sie nur der Administrator.
- **Skripte:** Geprüft wird, was der Benutzer selbst auslöst. Smalltalk- und Rhai-Skripte dürfen danach wie heute alle Entitäten lesen und schreiben. Wer eine Aktion freigibt, gibt also alles frei, was ihr Skript tut.
- **Weiterleitungen** (`/proxy/...`) brauchen das Leserecht für ihren Satz.
- **Technische Seiten:** `/status`, `/status/logs`, `/Service/reload`, `/Service/info` und `/ddic/diagram` nur für Administratoren. Die 3270-Schnittstelle kennt keinen Benutzer und bleibt außen vor; sie ist standardmäßig aus und lauscht nur lokal.
- **Oberfläche und Modell** bleiben ohne Rolle erreichbar: Startseite, statische Dateien, App-Dateien, `site.json`, `/flp/me` und `$metadata`. Sie enthalten keine Datensätze.

Verknüpfte Listen, für deren Entität das Leserecht fehlt, sind leer. Ein `POST` mit vorhandenem Schlüssel überschreibt den Satz und braucht deshalb `update` für ihn.

Fehlt das Recht für die Entität ganz oder ist der Satz lesbar, aber nicht änderbar, antwortet der Server mit 403 und nennt Entität und Recht. Ohne jedes Leserecht für die Entität gilt das auch für Schlüssel, die es nicht gibt; die Antwort verrät also nicht, welche vergeben sind. Ist ein einzelner Satz nicht lesbar, antwortet er mit 404, als gäbe es ihn nicht.

### JSON-Import

| Vorgang | Nötiges Recht |
|---|---|
| Importe ansehen | `read` auf `JsonImport` |
| Importe und Skripte pflegen | `create`, `update`, `delete` auf `JsonImport` |
| Import oder Probelauf starten | Aktion `import` und `read` auf `JsonImport` |
| Zielentität abgleichen | `read` mit Stufe `all` auf der Zielentität |
| Verweise über den Namen auflösen | `read` mit Stufe `all` auf der verknüpften Entität |
| Neue Sätze anlegen | `create` auf der Zielentität |
| Vorhandene Sätze ändern | `update` auf der Zielentität, je Satz nach Stufe |

Die Lesestufe `all` ist nötig, weil der Import sonst vorhandene Sätze übersieht und doppelt anlegt. Sätze, die der Benutzer nicht anlegen oder ändern darf, meldet schon der Probelauf als fehlerhaft.

Es gelten die Rechte dessen, der den Import startet, nicht die des Autors. Wer Skripte pflegt, bestimmt aber mit, was andere mit ihren Rechten schreiben. Dieses Recht sollte deshalb nur bekommen, wem man die Zieldaten anvertraut.

### Oberfläche

- **Launchpad:** Es zeigt nur Apps, deren Hauptentität der Benutzer mindestens mit Stufe `own` lesen darf.
- **Buttons:** Anlegen, Bearbeiten, Löschen und Aktionen fehlen, wenn der Benutzer das Recht für die Entität gar nicht hat. Ob es für den einzelnen Satz reicht, zeigt in der ersten Fassung erst die Meldung des Servers. Eigene Buttons von Erweiterungen nennen die nötige Aktion mit `requiredAction`; ohne diese Angabe sind sie immer sichtbar.
- **Links** führen nur zu Apps, die der Benutzer im Launchpad sieht.
- **Zwischenspeicher:** `$metadata`, `site.json` und `manifest.json` haben damit je Benutzer andere Inhalte, OData-Antworten ohnehin. Mit eingeschalteten Rollen tragen deshalb alle Antworten außer statischen Dateien `Cache-Control: private, no-cache`, sofern sie nichts Eigenes angeben.
- **`Owner` beim Bearbeiten:** Wer `SystemUser` nicht lesen darf, sieht im Eingabefeld die ID statt des Namens. Mit `read: own` auf `SystemUser` erscheint wenigstens der eigene Name.
- **Zuordnung:** Die Seite eines Benutzers bekommt eine Tabelle „Rollen“ mit Auswahlhilfe.

Die Oberfläche dient nur der Bequemlichkeit, die Prüfung liegt immer im Server.

### Einschalten

`ROLES=1` schaltet die Prüfung ein, Standard ist aus. Ohne den Schalter bleibt alles wie heute, auch wenn das Modell Rollen enthält. Mit dem Schalter startet der Server nur, wenn `ADMIN_USERS` gesetzt ist.

Ist zusätzlich `AUTH_REQUIRED` aus, schreibt der Server eine Warnung ins Log: Anfragen ohne Header laufen dann als Default User mit dessen Rollen. Im Designer gibt es keine Rollen.

**Voraussetzung:** Rollen schützen nur, wenn der Proxy den Benutzer-Header von außen entfernt und der Server nicht am Proxy vorbei erreichbar ist. Sonst kann sich jeder als Administrator ausgeben.

## Technik

### Wo geprüft wird

Naheliegend wäre ein Hook am Store, wie bei der Benutzerverwaltung. Das reicht nicht:

| Problem | Ursache |
|---|---|
| `$expand` umgeht den Hook | Verknüpfte Sätze lädt der Store selbst, die Hooks der Zielentität laufen nicht |
| Filter über Pfade umgehen den Hook | `account/city` wird erst in der Datenbank ausgewertet |
| Skripte würden mitgeprüft | Ihre Zugriffe laufen durch dieselbe Hook-Kette wie die des Benutzers |

Die Prüfung sitzt deshalb in der Anfrageverarbeitung, bevor der Store aufgerufen wird. Ein eigenes Modul liefert je Benutzer, Entität und Recht die Stufe und daraus eine Bedingung auf `Owner`. Beim Lesen wird sie als Filter ergänzt, auch in jedem `$expand`; beim Schreiben wird der vorhandene Satz geprüft. Der Store liefert schon heute eine leere Verknüpfung, wenn ein solcher Filter nicht passt. Alle Zugänge nutzen es: OData samt `$batch`, Aktionen, Auswahlhilfen, Weiterleitungen, Import, Launchpad und technische Seiten.

Der Nachteil: Ein neuer Zugang kann die Prüfung vergessen. Zwei Maßnahmen dagegen:

- Für jede Route ist festgelegt, ob sie offen ist, selbst prüft oder nur Administratoren zusteht. Ohne Angabe ist sie nur für Administratoren erreichbar. Das gilt auch für Routen aus Erweiterungen; die Angaben für eingebaute Routen können sie nicht ändern.
- Ein Test ruft jeden Zugang mit einem Benutzer ohne Rolle auf und erwartet eine Ablehnung, außer bei Oberfläche und Modell.

### Rechte eines Benutzers

Der Server ermittelt die Rechte einmal je Anfrage und hält sie für deren Dauer fest. Eine entzogene Rolle wirkt damit ab der nächsten Anfrage. Heute liest die Benutzerprüfung bei jedem Store-Zugriff alle Benutzer; das wird dabei auf einmal je Anfrage reduziert.

### Speicherung

Die Zuordnung ist eine neue Entität `SystemUserRole` als Komposition unter `SystemUser`. Gespeichert wird der Name der Rolle. Die Auswahlhilfe kommt aus einer erzeugten Festwertliste, wie beim Import die Zielentität. Eine Zuordnung zu einer Rolle, die es im Modell nicht mehr gibt, hat keine Wirkung und steht als Warnung im Log.

## Grenzen

- **Keine Rechte auf einzelne Felder.** Ein Gehalt in `Employee` lässt sich nicht verbergen, wohl aber in einer eigenen Entität.
- **Keine Freigabe einzelner Sätze** an bestimmte Benutzer. Wer Zugriff bekommt, ergibt sich nur aus Rolle, `Owner` und Organisation.
- **`$metadata` zeigt das ganze Modell**, also auch Namen von Entitäten und Feldern, die der Benutzer nicht lesen darf.
- **Bearbeiter eines Entwurfs:** Wer einen Satz lesen darf, sieht auch den Anmeldenamen dessen, der gerade einen Entwurf dazu offen hat, unabhängig vom Leserecht für `SystemUser`.
- **Neuer `Owner` im Entwurf:** In Listen verdeckt ein Entwurf den aktiven Satz. Trägt der Entwurf einen anderen `Owner`, gilt die Lesestufe dort schon für diesen.
- **Rollen im Designer:** Er zeigt sie nicht an, behält sie beim Sichern aber bei. Wird dort eine Entität umbenannt, die eine Rolle nennt, startet der Server erst wieder, wenn die Rolle in `ddic.json` angepasst ist.
- **Modelländerungen:** Eine neue Entität ist für niemanden außer dem Administrator sichtbar, bis eine Rolle sie nennt. Ausnahme sind Rollen mit `*`.

## Umsetzung

1. Rollen im Modell: Einlesen und Prüfen. Der Designer muss sie beim Sichern unverändert erhalten.
2. Organisation und Zuordnung: `SystemOrgUnit`, `SystemUserRole`, `ADMIN_USERS`, Schalter `ROLES` und Ermittlung der Rechte je Anfrage.
3. Prüfung in OData: Lesen, Schreiben, Entwürfe, `$expand`, Pfade, Auswertungen, Auswahlhilfen, Aktionen.
4. Prüfung in Import, Weiterleitungen, technischen Seiten und Routen von Erweiterungen, mit dem Test über alle Zugänge.
5. Oberfläche: Kacheln, Buttons, Tabelle „Rollen“, Pflege der Organisation.
6. `docs/config.md` und `docs/customizing-de.md` ergänzen, Hinweis im Import-Konzept anpassen.

Nach Schritt 4 ist der Schutz vollständig. Vorher gehört der Schalter nicht in den Betrieb.

## Entschieden

1. **Rollen stehen im Modell**, die Zuordnung zu Benutzern sind Laufzeitdaten.
2. **Rechte gelten für ganze Sätze**, in den Stufen keine, eigene, eigene Organisation, alle. Das gilt für Lesen, Anlegen, Ändern und Löschen gleich.
3. **Keine Ausnahme für Namen:** Was nicht gelesen werden darf, erscheint auch nicht als Titel einer Verknüpfung.
4. **Gruppen aus der Anmeldung** werden vorerst nicht übernommen.
5. **Organisation:** ein Baum aus Einheiten, untergeordnete zählen mit. Jeder Benutzer gehört zu höchstens einer Einheit. Seine Sätze gehen bei einem Wechsel mit.
