---
title: Fiori Lighthouse
subtitle: Scripting-Rezepte in Smalltalk
author: Peter Jaeckel
papersize: a4
pagestyle: headings
margin-top:     20mm
margin-bottom:  20mm
margin-left:    20mm
margin-right:   20mm
---

# Scripting in Smalltalk: Lösungen für typische Aufgaben

Dieses Dokument zeigt fertige Lösungen für drei Aufgaben:

| Aufgabe | Abschnitt |
|---|---|
| Einen Eintrag in das System-Log schreiben | 3 |
| Einen Wert prüfen und mit einer Fehlermeldung ablehnen | 4 |
| Werte auf Basis anderer Werte ergänzen | 5 |

Die Abschnitte 1 und 2 enthalten die Grundlagen, auf denen alle Lösungen aufbauen. Abschnitt 6
führt alles in einem Skript zusammen, Abschnitt 7 listet die Stolperfallen der Smalltalk-Umgebung.
Abschnitt 9 beschreibt die Funktionen für Texte, Zahlen und URLs, Abschnitt 10 den Zugriff auf
andere Datensätze.
Den allgemeinen Überblick über Skripte und Aktionen gibt `customizing-de.md`, Abschnitt 11.

Alle Beispiele verwenden die Entität `Offer` (Angebot) mit diesen Feldern:

| Feld | Typ | Bedeutung |
|---|---|---|
| `title` | `Edm.String` | Titel |
| `customer` | `Edm.String` | Kunde |
| `city`, `region` | `Edm.String` | Stadt und Vertriebsregion |
| `email` | `Edm.String` | E-Mail-Adresse |
| `quantity` | `Edm.Int32` | Menge |
| `unit_price`, `total` | `Edm.Double` | Einzelpreis und Gesamtbetrag |

---

## 1. Grundlagen

### Datei und Klasse

Ein Skript liegt unter `<MODEL_ROOT>/scripts/<Entität>.st`. Datei und Klasse heißen wie die Entität,
hier also `Offer.st` und `Offer`. Der Server ruft je Ereignis eine Methode auf. `self` ist dabei der
betroffene Datensatz, `ctx` enthält die Einzelheiten der Operation. `^ctx` am Ende ist erlaubt, aber
nicht nötig.

### Welches Ereignis wofür?

| Methode | Zeitpunkt | Geeignet für |
|---|---|---|
| `beforeCreate:` | vor dem Anlegen | Vorbelegen, Ergänzen |
| `beforePatch:` | vor jeder Feldänderung | Ergänzen, Prüfung einzelner Eingaben |
| `beforeDraftActivate:` | beim Sichern des Entwurfs | Pflichtfelder, Prüfung des ganzen Satzes |
| `beforeDelete:` | vor dem Löschen | Löschen verhindern |

Beim Bearbeiten in der Oberfläche wird jede Feldänderung sofort als Patch in den Entwurf geschrieben.
Erst das Sichern aktiviert den Entwurf.

### `self` ist der Datensatz

```smalltalk
PjlEntity subclass: Offer [

    beforeCreate: ctx [
        self region = nil ifTrue: [self region: 'Nord']
    ]

    beforePatch: ctx [
        (self hasChanged: 'customer')
            ifTrue: [self title: 'Angebot für ', self customer]
    ]

    beforeDraftActivate: ctx [
        self customer = nil ifTrue: [self error: 'Bitte einen Kunden angeben']
    ]
]
```

| Ausdruck | Bedeutung |
|---|---|
| `self city` oder `self at: 'city'` | Wert lesen |
| `self city: 'Ulm'` oder `self at: 'city' put: 'Ulm'` | Wert ändern, wird mit gespeichert |
| `self hasChanged: 'city'` | Wird das Feld in dieser Operation geändert? |

Die Methoden `city` und `city:` erzeugt der Server für jedes Feld der `ddic.json`. Eine Beziehung
`customer` heißt wie im Datensatz `customer_ID`. Definiert das Skript selbst eine Methode mit dem
Namen eines Feldes, gilt die eigene. Heißt ein Feld wie eine Methode, die jedes Objekt hat, etwa
`size` oder `class`, ist es nur über `at:` erreichbar; der Server schreibt dazu beim Laden eine
Warnung in das Log.

| Ereignis | `self` ist | Änderungen an `self` |
|---|---|---|
| `beforeCreate:` | der neue Satz | werden gespeichert |
| `beforePatch:` | der gespeicherte Satz mit den neuen Werten darüber | werden gespeichert |
| `beforeDraftActivate:`, `beforeDraftPrepare:` | der Entwurf | werden vorher in den Entwurf geschrieben |
| `beforeDraftEdit:` | der aktive Satz | Fehler |
| `beforeDelete:` | der zu löschende Satz | Fehler |
| `action_<name>:` | der aktive Satz | werden gespeichert |
| `afterCreate:`, `afterPatch:` | der gespeicherte Satz | nicht gespeichert, höchstens in der Antwort sichtbar |
| `afterDelete:` | nur `ID` und `IsActiveEntity` | wirkungslos |
| `afterRead:` | der gelesene Satz, bei Listen ein Aufruf je Satz | ändern nur die Ausgabe |

Drei Besonderheiten:

* **`beforeRead:`** läuft, bevor es einen Satz gibt. Die Methode gehört deshalb auf die Klassenseite:
  `Offer class >> beforeRead: ctx [ ... ]`. Dort ist `self` die Klasse.
* **Ganze Listen:** `Offer class >> afterReadList: ctx [ ... ]` bekommt alle Sätze auf einmal in
  `ctx payload` und darf Sätze entfernen. Danach folgt `afterRead:` für jeden verbliebenen Satz.
* **Einzelne Eigenschaft:** Liest ein Client nur ein Feld (`ctx kind = 'property'`), kennt `self` in
  `afterRead:` nur dieses Feld und den Schlüssel.

**Schreibgeschützte Felder** (`"computed": true` oder `"immutable": true` in der `ddic.json`) kann in
der Oberfläche niemand überschreiben, ein Skript dagegen schon: in allen Ereignissen und Aktionen, am
eigenen Satz und an Sätzen anderer Entitäten. Beim Anlegen lehnt der Server `computed`-Werte von außen
nur für Entwürfe ab; aktive Sätze dürfen sie mitbringen, damit `odata-import` Exporte zurückspielen kann. Sie eignen sich damit für alles, was ein Skript ermittelt.

Felder mit fester Werteliste setzt eine Aktion über den Code:
`self at: 'status' put: 'in_progress'`.

Die Beispiele ab Abschnitt 2 arbeiten noch direkt mit `ctx`. Diese Schreibweise bleibt gültig.

### Was steht im Kontext?

| Ausdruck | Inhalt |
|---|---|
| `ctx payload` | die Daten dieser Operation |
| `ctx current at: 'draft'` | gespeicherter Entwurf oder `nil` |
| `ctx current at: 'active'` | gespeicherter aktiver Satz oder `nil` |
| `ctx key` | Schlüssel mit `ID` und `IsActiveEntity`; beim Anlegen meist `nil` |
| `ctx entity`, `ctx op` | Name der Entität und der Operation, z. B. `'Offer'` und `'patch'` |

Der Inhalt von `ctx payload` hängt vom Ereignis ab:

* **`beforeCreate:`** enthält die mitgegebenen Felder. Die Oberfläche legt oft einen leeren Entwurf an.
* **`beforePatch:`** enthält **nur die geänderten Felder**. Alle anderen stehen in `ctx current`.
* **`beforeDraftActivate:`** enthält **nur den Schlüssel**. Der Satz steht in `ctx current at: 'draft'`.
  Feldänderungen am Payload werden hier nicht gespeichert, Änderungen an `self` dagegen schon.

Felder liest man mit `at:` und schreibt sie mit `at:put:`. Fehlt ein Feld, liefert `at:` den Wert `nil`.

## 2. Gemeinsame Hilfsklasse

Einige Funktionen braucht fast jedes Skript. Sie stehen deshalb einmal in einer gemeinsamen
Oberklasse. Skripte werden in alphabetischer Reihenfolge der Dateinamen geladen. Das Präfix `00_`
stellt sicher, dass die Oberklasse vor allen anderen Klassen bekannt ist.

Datei `<MODEL_ROOT>/scripts/00_Basis.st`:

```smalltalk
PjlEntity subclass: AppEntity [

    "Kommt das Feld in den Daten vor, auch wenn sein Wert leer ist?"
    hat: feld in: objekt [
        1 to: objekt count do: [:i |
            (objekt keys at: i) = feld ifTrue: [^true]
        ].
        ^false
    ]

    "Der künftige Wert: neu aus der Eingabe, sonst aus dem gespeicherten Satz."
    wert: feld in: ctx [
        | satz |
        (self hat: feld in: ctx payload) ifTrue: [^ctx payload at: feld].
        ctx key = nil ifTrue: [^nil].
        satz := (ctx key at: 'IsActiveEntity')
            ifTrue: [ctx current at: 'active']
            ifFalse: [ctx current at: 'draft'].
        satz = nil ifTrue: [^nil].
        ^satz at: feld
    ]

    "Leer sind nil, '' und Texte, die nur aus Leerzeichen bestehen."
    istLeer: text [
        text = nil ifTrue: [^true].
        1 to: text size do: [:i |
            (text at: i) = $  ifFalse: [^false]
        ].
        ^true
    ]

    "Macht aus '9.5' die Zahl 9.5. Zahlen und nil bleiben unverändert."
    zahl: wert [
        | zahl |
        wert isNil ifTrue: [^nil].
        wert isNumber ifTrue: [^wert].
        (self istLeer: wert) ifTrue: [^nil].
        zahl := wert asNumber.
        zahl isNil ifTrue: [self error: '"', wert, '" ist keine gültige Zahl'].
        ^zahl
    ]
]
```

Eigene Klassen leiten danach von `AppEntity` statt von `PjlEntity` ab.

**Warum `zahl:`?** Neue Eingaben kommen als Zahl an. Gespeicherte Werte vom Typ `Edm.Double` und
`Edm.Decimal` liefert der Server in `ctx current` dagegen als Text, etwa `'9.5'`. Ohne Umwandlung
bricht eine Berechnung mit `Numeric operation requires number arguments` ab.

## 3. Eintrag in das System-Log

### Aufgabe

Ein Skript soll festhalten, dass etwas Bestimmtes passiert ist, zum Beispiel dass sich die Stadt
geändert hat oder dass ein Angebot aktiviert wurde.

### Lösung

Die Klasse `ApplicationLog` schreibt in das Log des Servers. Sie steht in jeder Methode zur
Verfügung, auch in Aktionen:

| Aufruf | Stufe | Wofür |
|---|---|---|
| `ApplicationLog info: ...` | `INFO` | normale Ereignisse |
| `ApplicationLog warning: ...` | `WARN` | auffällig, aber kein Abbruch |
| `ApplicationLog error: ...` | `ERROR` | Fehler; **bricht die Operation nicht ab** |

Datei `<MODEL_ROOT>/scripts/Offer.st`:

```smalltalk
AppEntity subclass: Offer [

    beforePatch: ctx [
        (self hat: 'city' in: ctx payload)
            ifTrue: [ApplicationLog info: 'Stadt wurde geändert'].
        ^ctx
    ]

    beforeDraftActivate: ctx [
        | angebot |
        angebot := ctx current at: 'draft'.
        (self istLeer: (angebot at: 'customer')) ifTrue: [
            ApplicationLog warning: 'Abgelehnt ohne Kunde: ', (angebot at: 'ID').
            self error: 'Bitte einen Kunden angeben'
        ].
        ^ctx
    ]

    afterDraftActivate: ctx [
        ApplicationLog info: 'Aktiviert: ', (ctx payload at: 'ID').
        ^ctx
    ]
]
```

### Ergebnis

Entität und Methode ergänzt der Server selbst. Die Einträge erscheinen mit dem Ziel
`smalltalk_hooks::script` in der Server-Ausgabe. Die letzten 500 Log-Einträge liefert der Server auch
über HTTP:

```
curl "http://<server>/status/logs?limit=50"
```

```json
{ "level": "INFO", "target": "smalltalk_hooks::script",
  "message": "Offer.beforePatch: Stadt wurde geändert" }
```

Jeder Eintrag enthält zusätzlich den Zeitstempel `ts_ms`.

### Zu beachten

* **`before...` oder `after...`:** Ein Eintrag aus einer `before...`-Methode belegt den Versuch, nicht
  den Erfolg. Soll nur nach erfolgreichem Speichern protokolliert werden, gehört der Aufruf in eine
  `after...`-Methode.
* **Abgelehnte Eingaben** lassen sich protokollieren, wenn der Aufruf **vor** `self error:` steht.
* **Zahlen und Objekte:** `ApplicationLog info: 9.5` und `ApplicationLog info: ctx payload` sind erlaubt,
  Objekte erscheinen als JSON. Mit `,` lassen sich aber nur Texte verketten; `'Menge: ', 3` bricht ab.
* **Löschen:** `afterDelete:` läuft für einen aktiven Satz zweimal, weil der Server auch dessen Entwurf
  löscht. Unterscheiden lässt sich das mit `ctx payload at: 'IsActiveEntity'`.
* **`Transcript show:` und `Transcript showCr:`** funktionieren ebenfalls und entsprechen
  `ApplicationLog info:`. Jeder Aufruf erzeugt einen eigenen Eintrag.
* **Log-Stufe:** Mit `RUST_LOG=warn` werden Einträge der Stufe `INFO` unterdrückt.
  `RUST_LOG=warn,smalltalk_hooks=info` lässt sie durch.
* **Kein dauerhaftes Protokoll:** Die Liste unter `/status/logs` ist nach einem Neustart leer.
* **Datenschutz:** IDs statt Namen, E-Mail-Adressen oder ganzer Datensätze protokollieren.
  `ctx payload` nur zur Fehlersuche ausgeben.

## 4. Wert prüfen und Fehlermeldung ausgeben

### Aufgabe

Ungültige Eingaben sollen abgelehnt werden, und der Benutzer soll erfahren, warum.

### Lösung

`self error: 'Text'` bricht die Operation ab. Es wird nichts gespeichert, und der Text geht als
Fehlermeldung an die Oberfläche. Entscheidend ist der Zeitpunkt der Prüfung:

* **Bei der Eingabe** (`beforePatch:`) prüft man, was für sich allein falsch ist, etwa eine Menge
  unter 1.
* **Beim Sichern** (`beforeDraftActivate:`) prüft man Pflichtfelder und alles, was vom Zusammenspiel
  mehrerer Felder abhängt. Während der Eingabe ist ein Entwurf naturgemäß noch unvollständig.

Datei `<MODEL_ROOT>/scripts/Offer.st`:

```smalltalk
AppEntity subclass: Offer [

    beforeCreate: ctx [
        self pruefeMenge: ctx.
        ^ctx
    ]

    beforePatch: ctx [
        self pruefeMenge: ctx.
        ^ctx
    ]

    beforeDraftActivate: ctx [
        | angebot |
        angebot := ctx current at: 'draft'.
        self pruefePflichtfelder: angebot.
        self pruefeEmail: (angebot at: 'email').
        ^ctx
    ]

    "Wertebereich: nur prüfen, wenn eine Menge eingegeben wurde"
    pruefeMenge: ctx [
        | menge |
        menge := self zahl: (ctx payload at: 'quantity').
        menge = nil ifTrue: [^self].
        menge < 1 ifTrue: [self error: 'Die Menge muss mindestens 1 sein'].
        ^self
    ]

    "Alle fehlenden Felder sammeln und in einer Meldung nennen"
    pruefePflichtfelder: angebot [
        | fehlend |
        fehlend := ''.
        (self istLeer: (angebot at: 'title'))
            ifTrue: [fehlend := fehlend, ' Titel'].
        (self istLeer: (angebot at: 'customer'))
            ifTrue: [fehlend := fehlend, ' Kunde'].
        fehlend = '' ifFalse: [self error: 'Bitte ausfüllen -', fehlend].
        ^self
    ]

    "Einfache Formatprüfung: genau ein @, leere Adresse ist erlaubt"
    pruefeEmail: email [
        (self istLeer: email) ifTrue: [^self].
        (email occurrencesOf: $@) = 1
            ifFalse: [self error: 'E-Mail-Adresse "', email, '" ist ungültig'].
        ^self
    ]
]
```

### Ergebnis

Der Server antwortet mit HTTP-Status 409 und dem Text aus dem Skript:

```json
{ "error": { "code": "Conflict", "message": "Die Menge muss mindestens 1 sein" } }
```

### Weitere Prüfungen als Vorlage

```smalltalk
"Nur bestimmte Werte erlauben"
(#('Nord' 'Süd') includes: region)
    ifFalse: [self error: 'Region muss Nord oder Süd sein'].

"Höchstlänge"
titel size > 80
    ifTrue: [self error: 'Der Titel darf höchstens 80 Zeichen haben'].

"Bereich"
(menge between: 1 and: 1000)
    ifFalse: [self error: 'Die Menge muss zwischen 1 und 1000 liegen'].

"Anfang eines Textes"
(website startsWith: 'https://')
    ifFalse: [self error: 'Die Adresse muss mit https:// beginnen'].
```

`region`, `titel`, `menge` und `website` sind lokale Variablen, die vorher gelesen und auf `nil`
geprüft wurden.

### Zu beachten

* **Auf `nil` prüfen:** `x isNil`, `x notNil`, `x ifNil: [...]` und `x ifNotNil: [:wert | ...]`
  funktionieren wie üblich, `x = nil` ebenso.
* **Vor jedem Vergleich auf `nil` prüfen.** `nil < 1` bricht mit einer technischen Meldung ab, die
  der Benutzer dann sieht.
* **Die erste Meldung gewinnt.** `self error:` beendet die Verarbeitung sofort. Sollen mehrere
  Probleme zugleich gemeldet werden, sammelt man sie wie in `pruefePflichtfelder:`.
* **Zahlen vor dem Verketten umwandeln:** `'Menge: ', 3 printString`. Ohne `printString` bricht die
  Verkettung ab.
* **Meldungen einzeilig halten.** Der Server übernimmt nur die erste Zeile.

## 5. Werte auf Basis anderer Werte ergänzen

### Aufgabe

Der Server soll Felder selbst füllen. Drei Fälle kommen häufig vor:

| Fall | Beispiel | Verhalten |
|---|---|---|
| Vorschlagswert | Titel aus dem Kunden | nur füllen, wenn das Feld leer ist |
| Nachschlagen | Region aus der Stadt | bei jeder Änderung der Stadt neu setzen |
| Berechnen | Gesamt aus Menge und Einzelpreis | bei jeder Änderung einer der Quellen neu berechnen |

### Lösung

Ergänzt wird in `beforeCreate:` und `beforePatch:`. Alles, was dort in den Payload geschrieben wird,
speichert der Server mit. Jede Ergänzung folgt demselben Ablauf:

1. Hat sich eine Quelle geändert? Falls nein, nichts tun. Das prüft `hat:in:`.
2. Alle Quellwerte lesen, auch die nicht geänderten. Das übernimmt `wert:in:`.
3. Das Ergebnis mit `ctx payload at: ... put: ...` setzen.

Datei `<MODEL_ROOT>/scripts/Offer.st`:

```smalltalk
AppEntity subclass: Offer [

    beforeCreate: ctx [
        self ergaenze: ctx.
        ^ctx
    ]

    beforePatch: ctx [
        self ergaenze: ctx.
        ^ctx
    ]

    ergaenze: ctx [
        self ergaenzeTitel: ctx.
        self ergaenzeRegion: ctx.
        self berechneGesamt: ctx.
        ^self
    ]

    "Vorschlagswert: vorhandenen Titel nicht überschreiben"
    ergaenzeTitel: ctx [
        | kunde |
        (self hat: 'customer' in: ctx payload) ifFalse: [^self].
        (self istLeer: (self wert: 'title' in: ctx)) ifFalse: [^self].
        kunde := ctx payload at: 'customer'.
        (self istLeer: kunde) ifTrue: [^self].
        ctx payload at: 'title' put: 'Angebot für ', kunde.
        ^self
    ]

    "Nachschlagen: unbekannte Stadt leert die Region"
    ergaenzeRegion: ctx [
        (self hat: 'city' in: ctx payload) ifFalse: [^self].
        ctx payload
            at: 'region'
            put: (self regionen at: (ctx payload at: 'city')).
        ^self
    ]

    regionen [
        | tabelle |
        tabelle := PjlJsonObject basicNew.
        tabelle initialize.
        tabelle at: 'Hamburg' put: 'Nord'.
        tabelle at: 'Hannover' put: 'Nord'.
        tabelle at: 'München' put: 'Süd'.
        ^tabelle
    ]

    "Berechnen: fehlt eine Quelle, wird das Ergebnis geleert"
    berechneGesamt: ctx [
        | menge preis |
        ((self hat: 'quantity' in: ctx payload)
            or: [self hat: 'unit_price' in: ctx payload]) ifFalse: [^self].
        menge := self zahl: (self wert: 'quantity' in: ctx).
        preis := self zahl: (self wert: 'unit_price' in: ctx).
        (menge = nil or: [preis = nil])
            ifTrue: [ctx payload at: 'total' put: nil]
            ifFalse: [ctx payload at: 'total' put: menge * preis].
        ^self
    ]
]
```

### Ergebnis

| Eingabe | Gespeichert wird zusätzlich |
|---|---|
| `customer` = `Muster GmbH` | `title` = `Angebot für Muster GmbH` |
| `city` = `München` | `region` = `Süd` |
| `city` = `Köln` (nicht in der Tabelle) | `region` = leer |
| `quantity` = 3, danach `unit_price` = 9.5 | `total` = 28.5 |
| `quantity` geleert | `total` = leer |

### Ergänzte Werte sofort anzeigen

Der Server speichert die ergänzten Werte, die Oberfläche lädt sie aber nicht von selbst nach. Dazu
bekommt jedes **Quellfeld** in der `ddic.json` einen Eintrag `side_effects` mit den Zielfeldern:

```json
{ "Atom": { "name": "customer",   "side_effects": ["title"],  "...": "..." } },
{ "Atom": { "name": "city",       "side_effects": ["region"], "...": "..." } },
{ "Atom": { "name": "quantity",   "side_effects": ["total"],  "...": "..." } },
{ "Atom": { "name": "unit_price", "side_effects": ["total"],  "...": "..." } }
```

`"...": "..."` steht für die übrigen Angaben des Feldes. Änderungen an der `ddic.json` wirken erst
nach einem Neustart des Servers.

### Zu beachten

* **In `beforeDraftActivate:` nur über `self` ergänzen.** Der Payload enthält dort nur den Schlüssel,
  eine Ergänzung über `ctx payload` ginge verloren.
* **Nicht nur den Payload lesen.** Wird allein der Preis geändert, fehlt die Menge im Payload.
  `wert:in:` holt sie aus dem gespeicherten Satz.
* **Division ganzer Zahlen schneidet ab:** `7 / 2` ergibt `3`. Mit `7 * 1.0 / 2` erhält man `3.5`.
* **Runden ist nicht verfügbar.** `rounded`, `truncated` und `roundTo:` schlagen bei Kommazahlen fehl.
  Kommazahlen können außerdem kleine Abweichungen haben: `0.1 + 0.2` ergibt `0.30000000000000004`.
  Für centgenaue Beträge besser mit ganzen Cent-Beträgen rechnen.

## 6. Alles zusammen

Dieses Skript verbindet die drei Lösungen. Es setzt `00_Basis.st` aus Abschnitt 2 voraus. Die
Reihenfolge ist wichtig: erst prüfen, dann ergänzen.

Datei `<MODEL_ROOT>/scripts/Offer.st`:

```smalltalk
AppEntity subclass: Offer [

    "--- Ereignisse ---"

    beforeCreate: ctx [
        self pruefeMenge: ctx.
        self ergaenzeRegion: ctx.
        self berechneGesamt: ctx.
        ^ctx
    ]

    beforePatch: ctx [
        self pruefeMenge: ctx.
        self ergaenzeRegion: ctx.
        self berechneGesamt: ctx.
        ^ctx
    ]

    beforeDraftActivate: ctx [
        self pruefeKunde: (ctx current at: 'draft').
        ^ctx
    ]

    afterDraftActivate: ctx [
        ApplicationLog info: 'Aktiviert: ', (ctx payload at: 'ID').
        ^ctx
    ]

    "--- Prüfungen ---"

    pruefeMenge: ctx [
        | menge |
        menge := self zahl: (ctx payload at: 'quantity').
        menge = nil ifTrue: [^self].
        menge < 1 ifTrue: [self error: 'Die Menge muss mindestens 1 sein'].
        ^self
    ]

    pruefeKunde: angebot [
        (self istLeer: (angebot at: 'customer'))
            ifTrue: [self error: 'Bitte einen Kunden angeben'].
        ^self
    ]

    "--- Ergänzungen ---"

    ergaenzeRegion: ctx [
        | region |
        (self hat: 'city' in: ctx payload) ifFalse: [^self].
        region := self regionen at: (ctx payload at: 'city').
        region = nil ifTrue: [ApplicationLog warning: 'Stadt ohne Region'].
        ctx payload at: 'region' put: region.
        ^self
    ]

    regionen [
        | tabelle |
        tabelle := PjlJsonObject basicNew.
        tabelle initialize.
        tabelle at: 'Hamburg' put: 'Nord'.
        tabelle at: 'Hannover' put: 'Nord'.
        tabelle at: 'München' put: 'Süd'.
        ^tabelle
    ]

    berechneGesamt: ctx [
        | menge preis |
        ((self hat: 'quantity' in: ctx payload)
            or: [self hat: 'unit_price' in: ctx payload]) ifFalse: [^self].
        menge := self zahl: (self wert: 'quantity' in: ctx).
        preis := self zahl: (self wert: 'unit_price' in: ctx).
        (menge = nil or: [preis = nil])
            ifTrue: [ctx payload at: 'total' put: nil]
            ifFalse: [ctx payload at: 'total' put: menge * preis].
        ^self
    ]
]
```

## 7. Stolperfallen der Smalltalk-Umgebung

Der eingebaute Interpreter bietet nur einen Teil der üblichen Smalltalk-Klassen. Methoden aus einem
Lehrbuch oder aus den Smalltalk-Dateien von `pjl-st` funktionieren deshalb nicht immer.

| Nicht verwenden | Verhalten | Stattdessen |
|---|---|---|
| `PjlJsonObject new` | Fehler | `PjlJsonObject basicNew`, danach `initialize` |
| `[...] on: Error do: [...]` | Fehler | Werte vorher prüfen |
| `Date today`, `DateTime now` | Fehler | kein Ersatz in Smalltalk |
| `x displayNl`, `x printNl` | Fehler | `ApplicationLog info: x` (Abschnitt 3) |

Bewährt haben sich dagegen `,` zum Verketten, `size`, `=`, `~=`, `copyFrom:to:`, `startsWith:`,
`endsWith:`, `indexOf:`, `occurrencesOf:`, `includes:`, `between:and:`, `max:`, `do:`, `select:`,
`collect:` und `inject:into:`.

**Blöcke** können bis zu vier Parameter haben. Eigene Methoden rufen sie mit `value:value:value:` auf,
das Gegenstück zu `[:name :wert :herkunft | ...]`.

**Schleifen ohne feste Anzahl** gehen mit `whileTrue:` oder mit `repeat`. `repeat` endet nur durch ein
`^` im Block, und das verlässt die ganze Methode:

```smalltalk
"Der erste freie Name: 'Angebot', 'Angebot 2', 'Angebot 3' ..."
freeName: wunsch in: vergeben [
    | name nummer |
    name := wunsch.
    nummer := 1.
    [(vergeben includes: name) ifFalse: [^name].
     nummer := nummer + 1.
     name := wunsch , ' ' , nummer printString] repeat
]
```

**Bekannte Fehler bei Zuweisungen.** Beide sind nicht behoben und lassen sich leicht umgehen, wenn jede
Zuweisung in einer eigenen Anweisung steht:

| Schreibweise | Verhalten | Stattdessen |
|---|---|---|
| `^x := 3` | Syntaxfehler, das Skript wird nicht geladen | `x := 3. ^x` oder `^(x := 3)` |
| `x + (x := 5)` | Rechnet **ohne Fehlermeldung falsch**: Auch links gilt schon der neue Wert. War `x` vorher 1, ergibt sich 10 statt 6. | `alt := x. x := 5. alt + x` |

Der zweite Fehler betrifft lokale Variablen, die in derselben Anweisung gelesen und danach neu
zugewiesen werden, auch als Argumente wie in `self von: x bis: (x := 5)` oder wenn die Zuweisung in einem
Block steht.

**Endlosschleifen und endlose Rekursion** bricht der Server ab. Je Aufruf sind etwa 5 Millionen
Anweisungen erlaubt, bei großen Datenmengen mehr, und 1000 verschachtelte Aufrufe. Auch Blöcke wie in
`ifTrue: [...]` zählen als Aufruf. Die Meldung enthält `Skript abgebrochen, zu viele ...`.

## 8. Testen und Fehler finden

1. Skript speichern. Der Server lädt geänderte `.st`-Dateien automatisch neu.
2. Status abfragen: `curl http://<server>/status`. Unter `smalltalk` steht, welche Skripte geladen
   sind (`entities`) und welche Fehler es gibt (`errors`).
3. Eingabe in der App ausführen und Ergebnis oder Fehlermeldung prüfen.
4. Bei Bedarf das Log ansehen: `curl "http://<server>/status/logs?limit=50"`.

Sind Rollen eingeschaltet (`config.md`, Abschnitt 5a), sind Status und Log nur für Administratoren
erreichbar. Am einfachsten öffnet man die Adressen dann angemeldet im Browser.

| Beobachtung | Wahrscheinliche Ursache |
|---|---|
| Änderung wirkt nicht | Syntaxfehler: Beim Nachladen bleibt die vorherige Version **aller** Smalltalk-Skripte aktiv. `errors` im Status prüfen. |
| Nach dem Start läuft kein Smalltalk-Skript | Eine fehlerhafte Datei verhindert beim Start das Laden **aller** Smalltalk-Skripte. |
| Server startet nicht: `... bitte in Offer umbenennen` | Das Skript heißt noch `OfferSet.st`. Datei und Klasse ohne `Set` benennen. |
| `... ist eine Klasse der Smalltalk-Umgebung` | Die Entität heißt wie eine vorhandene Klasse, z. B. `Point`. Entität umbenennen oder das Skript in Rhai schreiben. |
| Methode wird nie aufgerufen | Dateiname, Klassenname oder Methodenname weicht ab. Auf den Doppelpunkt achten: `beforePatch:`. |
| `Skriptfehler in Offer.beforePatch: ...` | Programmierfehler im Skript. Die Aufrufkette steht im Log (`/status/logs`), innerste Methode zuerst. |
| `... does not understand #...` | Methode gibt es in dieser Umgebung nicht, oder der Empfänger ist `nil`. |
| `Smalltalk-Hook muss ein PjlContext-Objekt zurueckgeben` | Im Payload steht ein nicht speicherbarer Wert, z. B. eine `OrderedCollection`. |
| `Hier gibt es keinen Datensatz` | `beforeRead:` steht nicht auf der Klassenseite und greift auf `self` zu. |
| `Skripte loesen sich gegenseitig aus` | Ein `save` löst ein Skript aus, das wieder speichert, und so weiter. Vor dem Speichern prüfen, ob es nötig ist. |
| `... String does not understand #...` nach `X new feld: wert` | `feld:` liefert den Wert, nicht den Datensatz. Mit `; yourself` oder `; save` abschließen (Abschnitt 10). |
| Ergänzter Wert erscheint erst nach dem Neuladen | `side_effects` am Quellfeld fehlt (Abschnitt 5). |

## 9. Texte, Zahlen und URLs

### Texte und Zahlen

| Ausdruck | Ergebnis |
|---|---|
| `'Straße' asUppercase`, `'ABC' asLowercase` | `'STRASSE'`, `'abc'` |
| `'  a b ' trimSeparators` | `'a b'` |
| `'Hannover' includesSubstring: 'nov'` | `true` |
| `'a/b//c' substrings: '/'` | Array mit `'a'`, `'b'`, `'c'`; leere Teile entfallen |
| `'{a}-{a}' copyReplaceAll: '{a}' with: 'x'` | `'x-x'`; ersetzt alle Vorkommen, der Ausgangstext bleibt unverändert |
| `'9.5' asNumber`, `'12' asInteger` | `9.5`, `12`; `nil`, wenn der Text keine Zahl ist |
| `3 printString`, `28.5 printString` | `'3'`, `'28.5'` |

`asNumber` kennt nur den Dezimalpunkt: `'9,5' asNumber` ergibt `nil`.

### URLs zerlegen

`PjlUrl parse:` zerlegt eine Adresse. Ist der Text `nil` oder keine vollständige URL mit Host, ist das
Ergebnis `nil`. Die Seite wird nicht aufgerufen.

```smalltalk
| url |
url := PjlUrl parse: 'https://www.Example.com/shop/M%C3%BCller?id=7&utm_source=mail#info'.
```

| Ausdruck | Ergebnis |
|---|---|
| `url scheme`, `url host` | `'https'`, `'www.example.com'` |
| `url port` | `nil`, weil es der Standardport ist |
| `url path` | Array mit `'shop'`, `'Müller'` |
| `url parameter: 'id'` | `'7'`; `nil`, wenn der Parameter fehlt |
| `url parameterNames` | Array mit `'id'`, `'utm_source'` |
| `url parametersDo: [:name :wert \| ...]` | läuft über alle Parameter |
| `url fragment` | `'info'` |
| `url asString` | die zusammengesetzte Adresse |

Ändern lässt sich eine URL mit `parameter:put:`, `removeParameter:`, `path:` und `fragment:`. Dieses
Beispiel speichert die Adresse ohne Tracking-Parameter:

```smalltalk
PjlEntity subclass: Link [
    beforePatch: ctx [
        | url |
        (self hasChanged: 'url') ifFalse: [^self].
        url := PjlUrl parse: self url.
        url isNil ifTrue: [self error: 'Bitte eine vollständige Adresse mit https:// angeben'].
        url parameterNames do: [:name |
            (name startsWith: 'utm_') ifTrue: [url removeParameter: name]
        ].
        url fragment: nil.
        self url: url asString.
        self host: url host
    ]
]
```

* **Zugangsdaten:** Benutzer und Kennwort in einer Adresse (`https://name:kennwort@...`) verwirft
  `PjlUrl`. Parameter wie `token` bleiben erhalten; solche Werte sollte das Skript entfernen.
* **Umlaut-Domains** erscheinen in `host` in der technischen Form, etwa `xn--mller-kva.de`.

### Base64

`PjlBase64 encode: 'Text'` liefert den Text als UTF-8 in Base64 (mit `/`, `+` und `=`).

## 10. Andere Datensätze lesen und schreiben

Für jede Entität der `ddic.json` gibt es eine Klasse mit demselben Namen, auch wenn sie kein eigenes
Skript hat. Über sie liest und schreibt ein Skript Datensätze anderer Entitäten.

| Ausdruck | Ergebnis |
|---|---|
| `Site find: 'host' is: 'example.org'` | ein passender Satz oder `nil` |
| `Site find: 'host' is: 'a' and: 'name' is: 'b'` | wie oben, beide Bedingungen müssen gelten |
| `Site id: self site_ID` | der Satz mit dieser ID oder `nil` |
| `Link select: 'site_ID' is: site ID` | Array aller passenden Sätze; auch mit `and:is:` |
| `Site all` | Array aller Sätze |
| `Site new host: 'a'; name: 'b'; save` | legt einen Satz an und liefert ihn mit `ID` |
| `site name: 'neu'; save` | speichert die geänderten Felder |
| `site delete` | löscht den Satz samt seinen Kindern und einem offenen Entwurf |

Ein gefundener Satz verhält sich wie `self`: `site host`, `site at: 'host'`, `site hasChanged: 'host'`.
Eigene Methoden der Klasse stehen ebenfalls zur Verfügung. Vorgabewerte für neue Sätze setzt eine
Methode `initialize`.

Der Datensatz des laufenden Ereignisses wird automatisch gespeichert. `self save` und `self delete`
sind dort deshalb ein Fehler.

### Beispiel: eine Adresse importieren

Der Benutzer legt einen `Link` mit einer URL an. Das Skript ordnet ihn einer `Site` zu und speichert
jeden Parameter als eigenen Satz. `LinkParameter` ist ein Kind von `Link`, `site` eine einfache
Beziehung.

```smalltalk
PjlEntity subclass: Link [

    beforeDraftActivate: ctx [
        | url site |
        url := PjlUrl parse: self url.
        url isNil ifTrue: [self error: 'Bitte eine vollständige URL eingeben'].
        site := Site find: 'host' is: url host.
        site isNil ifTrue: [site := Site new host: url host; name: url host; save].
        self site_ID: site ID
    ]

    afterDraftActivate: ctx [
        (LinkParameter select: 'link_ID' is: self ID) do: [:each | each delete].
        (PjlUrl parse: self url) parametersDo: [:name :value |
            LinkParameter new link_ID: self ID; name: name; value: value; save
        ]
    ]
]
```

Die Parameter entstehen erst in `afterDraftActivate:`, weil ein Kind einen aktiven Elternsatz braucht.
Der erste Schritt löscht die Parameter der vorherigen Fassung. So stimmt das Ergebnis auch, wenn der
Benutzer die URL später ändert.

### Zu beachten

* **Kein gemeinsames Zurückrollen:** Jedes `save` und `delete` gilt sofort. Bricht das Skript danach
  mit einem Fehler ab, bleiben die bereits geschriebenen Sätze erhalten. Deshalb zuerst prüfen, dann
  schreiben, und Skripte so aufbauen, dass ein zweiter Lauf nicht stört.
* **Fehler in `after`-Ereignissen** kommen nach dem Speichern. Der Benutzer sieht die Meldung, der Satz
  ist trotzdem gespeichert.
* **Nur aktive Sätze:** Entwürfe sind für Skripte unsichtbar. Ändert ein Skript einen Satz, zu dem ein
  Entwurf offen ist, überschreibt dessen Aktivierung die Änderung.
* **Regeln der Ziel-Entität gelten:** `save` löst dort `beforeCreate:` oder `beforePatch:` samt
  `after`-Ereignis aus, `delete` entsprechend `beforeDelete:`, auch in Rhai-Skripten.
  `beforeDraftActivate:` läuft nicht. Prüfungen, die immer gelten sollen, gehören also zusätzlich in
  `beforeCreate:` und `beforePatch:`.
* **Keine Berechtigungsprüfung je Entität:** Skripte dürfen alle Entitäten lesen und ändern. Als
  Ersteller und Änderer erscheint der angemeldete Benutzer.
* **Grenzen:** `select` und `all` melden bei mehr als 1000 Treffern einen Fehler. Skripte dürfen sich
  über höchstens 10 Ebenen gegenseitig auslösen.
* **Listen:** Ein `find` in `afterRead:` läuft für jeden Satz der Liste einzeln.
* **Werte:** Suchwerte sind Texte, Zahlen, `true`, `false` oder `nil`. Felder mit fester Werteliste
  heißen hier `<feld>_ID` und enthalten die ID des Eintrags, nicht den Code.
