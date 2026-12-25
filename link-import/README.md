# Link-Import

Beispielprojekt für Smalltalk-Skripte: Eine eingegebene Adresse wird einer Site zugeordnet und in
einzelne Parameter zerlegt. Der Ablauf steckt vollständig in `scripts/`, das Modell in `ddic.json`.

## Starten

Im Wurzelverzeichnis des Repositorys, unter Linux, macOS oder Git Bash:

```sh
cargo run -p fiori-server --bin pjl-runtime -- \
    --model-root "file://$PWD/link-import" --data-dir link-import/rel-data --bind 127.0.0.1 --port 8095
```

In Git Bash unter Windows statt `$PWD` bitte `$(cygpath -m "$PWD")` verwenden. Danach
`http://localhost:8095/` öffnen. Der erste Start legt drei Sites mit je einem Muster an.

Den Server mit Strg+C beenden: Erst dann schreibt er die Daten nach `link-import/rel-data`. Wird der
Prozess abgebrochen, gehen alle Eingaben seit dem Start verloren.

## Verwenden

1. In der App **Links** einen Link anlegen und nur die Adresse eintragen.
2. Beim Verlassen des Feldes prüft der Server die Adresse. Titel, Site, Art und **Erkannt** (die
   Parameter als Vorschau) erscheinen sofort, eine ungültige Adresse wird gemeldet.
3. Beim Speichern entstehen die Einträge in der Tabelle **Parameter**.

| Adresse | Art | Parameter |
|---|---|---|
| `https://ticket.example.com/issues/42609?tab=properties` | Ticket | `ticket`, `tab` |
| `https://userapps.support.sap.com/sap/support/notes/2854969` | SAP-Hinweis | `note` |
| `https://community.sap.com/t5/abap-blog-posts/my-abap-escaped-the-server-or-everything-gets-better-with-go/ba-p/14507670` | Blogbeitrag | `board`, `slug`, `message` |

Ist der Host unbekannt, entsteht beim Speichern eine neue Site ohne Muster. Gespeichert werden dann nur die
Parameter hinter dem `?`.

## Eine Site einrichten

In der App **Sites** ein Muster anlegen, zum Beispiel:

| Feld | Wert |
|---|---|
| Muster | `Ticket` (erscheint beim Link als **Art**) |
| Pfadmuster | `/issues/{ticket}` |
| Titelvorlage | `Ticket {ticket}` |

Teile in geschweiften Klammern werden zu Parametern, alle anderen müssen genau so im Pfad stehen. Die
Anzahl der Teile muss übereinstimmen. Passen mehrere Muster, gilt das mit den meisten festen Teilen.

**Links neu auswerten** auf der Seite der Site wendet geänderte Muster auf vorhandene Links an.

## Zu beachten

* Einen selbst vergebenen Titel behält der Link auch, wenn sich die Adresse ändert.
* **Art** und **Erkannt** sind schreibgeschützt, nur das Skript setzt sie. Die Site wird bei jedem
  Speichern neu ermittelt; eine eigene Auswahl geht verloren.
* Alle Parameter werden gespeichert, auch vertrauliche wie `token`. Solche Adressen nicht importieren.
* **Links neu auswerten** ist für einige hundert Links je Site gedacht. Mit 600 Links lief die Aktion
  durch, bei 990 brach sie am Anweisungslimit für Skripte ab. Bereits ausgewertete Links bleiben dann
  gespeichert.
* Bei offenem Entwurf der Site lässt sich die Aktion nicht ausführen.

## Aufbau

| Datei | Aufgabe |
|---|---|
| `ddic.json` | Entitäten `Site`, `SitePattern`, `Link`, `LinkParameter`, Apps und Startdaten |
| `i18n.properties` | Beschriftung **Titel** für das Namensfeld des Links |
| `scripts/Link.st` | Adresse prüfen, Site zuordnen, Titel und Parameter ermitteln |
| `scripts/SitePattern.st` | Muster mit einem Pfad vergleichen, Titelvorlage füllen |
| `scripts/Site.st` | Aktion **Links neu auswerten** |

Die Tests stehen in `fiori-server/tests/link_import.rs`. Mehr zu den Skripten enthält
`docs/scripting-smalltalk-de.md`.
