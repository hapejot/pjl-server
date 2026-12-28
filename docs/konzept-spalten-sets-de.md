# Konzept: Spalten-Sets im Designer

Status: Entwurf zur Abstimmung, noch nicht umgesetzt.

## Ziel

Eine Entität soll mehrere Spalten-Sets haben können, und auf einer Detailseite soll sich je Liste eines davon auswählen lassen. Der Default bleibt, wie er ist.

Den häufigsten Fall löst schon PR #28: Ohne eigene Ansicht lässt eine Liste auf der Detailseite die Verknüpfung zurück weg. Hier geht es um alle Fälle, in denen andere Spalten gewünscht sind, z. B. „auf der Firma nur Name, Betrag und Phase“.

## Heutiger Stand

`ddic.json` kann das Wesentliche bereits: `entities[].list_views[]` enthält benannte Ansichten, `entities[].facets[].view` wählt eine davon aus. Die Pflege im Designer hat aber Lücken:

| Problem | Ursache |
|---|---|
| Jede weitere Ansicht erscheint auch als Reiter in der App | `list_views_settings` übernimmt alle Ansichten |
| Der Reiter heißt wie die Ansicht, z. B. `compact` | Es gibt nur den technischen Namen |
| Tippfehler an der Facette bleiben unbemerkt | „List View“ ist Freitext; geprüft wird er nur in Overlays |
| Die Spalten aller Ansichten stehen in einer Tabelle | `EntityViewColumnSet` hat keinen Satz je Ansicht |
| Eine Ansicht beginnt immer leer | Es gibt kein Kopieren |

## Vorschlag

### Pflege

- Der Abschnitt „List Views“ einer Entität zeigt eine Zeile je Ansicht, mit Name, Titel und „Als Reiter anzeigen“.
- Die Detailseite einer Ansicht enthält die Feldtabelle des Defaults ohne die Filterspalten. Filter gelten weiterhin für alle Ansichten.
- Eine neue Ansicht übernimmt die Spalten des Defaults als Kopie. Spätere Änderungen am Default wirken sich nicht auf sie aus.
- „List View“ an der Facette bekommt eine Wertehilfe mit den Ansichten der Zielentität und wird beim Sichern geprüft.
- Wird eine Ansicht umbenannt, ziehen die Facetten mit. Eine Ansicht, die eine Facette verwendet, lässt sich nicht löschen; die Meldung nennt die Facette.

### Format von `ddic.json`

Zwei neue, optionale Angaben je Ansicht:

```json
{
  "name": "compact",
  "title": "Kurzliste",
  "tab": false,
  "columns": [{ "field": "name" }, { "field": "amount" }]
}
```

| Angabe | Fehlt sie |
|---|---|
| `title` | Der Reiter heißt wie die Ansicht |
| `tab` | Die Ansicht erscheint als Reiter |

Bestehende Dateien verhalten sich damit wie bisher und ändern sich beim Sichern nicht. Ältere Server ignorieren beide Angaben und zeigen den Reiter an.

### Umsetzung

1. `ListView` um `title` und `tab` erweitern; Reiter und `PresentationVariant` danach erzeugen.
2. Im Designer einen Satz je Ansicht einführen (`EntityListViewSet`) und die Spaltenzeilen daran hängen. Die Regeln für Zeilen, Pfade und Positionen aus `list_fields.rs` gelten dann je Ansicht.
3. Wertehilfe, Prüfung und Umbenennen für „List View“ an der Facette ergänzen.
4. `docs/config.md` anpassen.

### Zu beachten

- **Reihenfolge der Abschnitte:** Eingetragene Facetten stehen vor den nicht eingetragenen. Wer nur für `_Opportunities` eine Ansicht wählt, zieht diesen Abschnitt damit vor `_Contacts`.
- **Prüfung beim Laden:** Heute lädt der Server auch Modelle, deren Facette eine unbekannte Ansicht nennt. Im Repository gibt es keinen solchen Fall, außerhalb wäre er möglich.
- **Reservierte Namen:** PR #28 erzeugt intern Ansichten mit dem Präfix `_without_`. Eigene Ansichten dürfen nicht so beginnen.

## Offene Fragen

1. **Titel:** Soll `title` gleich mit hinein? Empfehlung: ja, sonst steht im Reiter ein technischer Name.
2. **Kopie oder Ableitung:** Reicht die Kopie des Defaults, oder soll eine Ansicht nur die Abweichungen speichern? Empfehlung: Kopie. Sie ist einfacher zu verstehen und passt zum heutigen Format.
3. **Unbekannte Ansicht an einer Facette:** Soll der Server beim Laden abbrechen oder warnen und den Default zeigen? Empfehlung: warnen; im Designer bleibt es beim Sichern ein Fehler.
4. **Reihenfolge der Abschnitte:** Soll eine Facette ohne Position an ihrem bisherigen Platz bleiben? Empfehlung: getrennt behandeln, weil es bestehende Seiten verändern kann.
