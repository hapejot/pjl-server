"Ein importierter Link. Schon bei der Eingabe wird die Adresse geprueft, einer Site
 zugeordnet und zerlegt; beim Speichern kommen neue Sites und die Parameter dazu. Welche
 Teile des Pfads Parameter sind, steht in den Mustern der Site."
PjlEntity subclass: Link [

    "Bei jeder Feldaenderung: Die Oberflaeche zeigt das Ergebnis sofort an, siehe
     side_effects in der ddic.json."
    beforePatch: ctx [
        (ctx payload includesKey: 'url') ifTrue: [^self addressChanged: ctx].
        (ctx payload includesKey: 'name') ifFalse: [^self].
        self hasAddress ifFalse: [
            self takeUrlFromName.
            self hasAddress ifTrue: [self recognize].
            ^self].
        self hasTitle ifFalse: [self recognize]
    ]

    addressChanged: ctx [
        "Einen automatisch vergebenen Titel an die neue Adresse anpassen, einen eigenen behalten."
        ((ctx payload includesKey: 'name') not and: [(self before: ctx) hasGeneratedName])
            ifTrue: [self name: nil].
        self hasAddress ifTrue: [^self recognize].
        self site_ID: nil; kind: nil; preview: nil
    ]

    "Der Link vor der Aenderung."
    before: ctx [
        | stored |
        stored := ctx current at: ((ctx key at: 'IsActiveEntity') ifTrue: ['active'] ifFalse: ['draft']).
        ^Link new url: (stored at: 'url'); name: (stored at: 'name'); site_ID: (stored at: 'site_ID'); yourself
    ]

    "Neue Sites entstehen erst hier, damit ein verworfener Entwurf keine hinterlaesst."
    beforeDraftActivate: ctx [
        | host |
        self takeUrlFromName.
        host := self requiredUrl host.
        (Site find: 'host' is: host) isNil ifTrue: [Site new host: host; name: host; save].
        self recognize
    ]

    "Kinder brauchen einen gespeicherten Link, deshalb erst nach dem Aktivieren."
    afterDraftActivate: ctx [
        self storeParameters
    ]

    "Fuer 'Links neu auswerten' an der Site."
    analyse [
        self parsedUrl isNil ifTrue: [^self].
        self describe.
        self save.
        self storeParameters
    ]

    "Site, Art, Titel und Vorschau ermitteln."
    recognize [
        | site |
        site := Site find: 'host' is: self requiredUrl host.
        self site_ID: (site isNil ifTrue: [nil] ifFalse: [site ID]).
        self describe
    ]

    hasAddress [
        ^self url notNil and: [self url trimSeparators notEmpty]
    ]

    hasTitle [
        ^self name notNil and: [self name trimSeparators notEmpty]
    ]

    "Eine Adresse, die im Titel statt im Feld Adresse steht, uebernehmen."
    takeUrlFromName [
        self hasAddress ifTrue: [^self].
        (self hasTitle and: [(PjlUrl parse: self name trimSeparators) notNil]) ifFalse: [^self].
        self url: self name trimSeparators.
        self name: nil
    ]

    parsedUrl [
        self url isNil ifTrue: [^nil].
        ^PjlUrl parse: self url trimSeparators
    ]

    requiredUrl [
        | url |
        url := self parsedUrl.
        url isNil ifTrue: [self error: 'Bitte im Feld Adresse eine vollständige URL eingeben, z. B. https://example.org/seite'].
        ^url
    ]

    "Das genaueste passende Muster der Site oder nil."
    patternFor: path [
        | best |
        self site_ID isNil ifTrue: [^nil].
        (SitePattern select: 'site_ID' is: self site_ID) do: [:each |
            ((each match: path) notNil and: [best isNil or: [each weight > best weight]])
                ifTrue: [best := each]
        ].
        ^best
    ]

    describe [
        | path pattern |
        path := self parsedUrl path.
        pattern := self patternFor: path.
        self kind: (pattern isNil ifTrue: [nil] ifFalse: [pattern name]).
        self hasGeneratedName ifTrue: [self name: (self generatedName: pattern path: path)].
        self preview: (self previewFor: pattern)
    ]

    "Das Ergebnis als Text, denn die Parameter selbst entstehen erst beim Speichern."
    previewFor: pattern [
        | text |
        text := self site_ID isNil ifTrue: ['neue Site ' , self parsedUrl host] ifFalse: [''].
        (self parametersOf: pattern) do: [:each |
            text isEmpty ifFalse: [text := text , ', '].
            text := text , (each at: 1) , ' = ' , (each at: 2)
        ].
        ^text isEmpty ifTrue: ['keine Parameter'] ifFalse: [text]
    ]

    generatedName: pattern path: path [
        | title |
        pattern isNil ifFalse: [title := pattern titleFor: (pattern match: path)].
        ^title isNil ifTrue: [self parsedUrl host] ifFalse: [title]
    ]

    "Leer, nur der Host oder genau der Titel, den das Muster ergibt."
    hasGeneratedName [
        | url |
        self hasTitle ifFalse: [^true].
        url := self parsedUrl.
        url isNil ifTrue: [^false].
        ^self name = url host
            or: [self name = (self generatedName: (self patternFor: url path) path: url path)]
    ]

    storeParameters [
        (LinkParameter select: 'link_ID' is: self ID) do: [:each | each delete].
        (self parametersOf: (self patternFor: self parsedUrl path)) do: [:each |
            LinkParameter new link_ID: self ID;
                name: (each at: 1); value: (each at: 2); source: (each at: 3); save
        ]
    ]

    "Je Parameter {Name. Wert. Herkunft}."
    parametersOf: pattern [
        | url result |
        url := self parsedUrl.
        result := OrderedCollection new.
        pattern isNil ifFalse: [
            (pattern match: url path) do: [:pair | result add: {pair at: 1. pair at: 2. 'Pfad'}]
        ].
        url parametersDo: [:name :value | result add: {name. value. 'Abfrage'}].
        ^result
    ]
]
