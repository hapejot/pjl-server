"Ein importierter Link. Beim Speichern wird die Adresse einer Site zugeordnet und in
 einzelne Parameter zerlegt. Welche Teile des Pfads Parameter sind, steht in den Mustern
 der Site."
PjlEntity subclass: Link [

    beforeDraftActivate: ctx [
        | url site previous |
        self takeUrlFromName.
        url := self parsedUrl.
        url isNil ifTrue: [self error: 'Bitte im Feld Adresse eine vollständige URL eingeben, z. B. https://example.org/seite'].
        site := Site find: 'host' is: url host.
        site isNil ifTrue: [site := Site new host: url host; name: url host; save].
        self site_ID: site ID.
        "Einen automatisch vergebenen Titel an die neue Adresse anpassen, einen eigenen behalten."
        previous := Link id: self ID.
        (previous notNil and: [self name = previous name and: [previous hasGeneratedName]])
            ifTrue: [self name: nil].
        self describe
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

    "Eine Adresse, die im Titel statt im Feld Adresse steht, uebernehmen."
    takeUrlFromName [
        (self url isNil or: [self url trimSeparators isEmpty]) ifFalse: [^self].
        (self name isNil or: [(PjlUrl parse: self name) isNil]) ifTrue: [^self].
        self url: self name trimSeparators.
        self name: nil
    ]

    parsedUrl [
        self url isNil ifTrue: [^nil].
        ^PjlUrl parse: self url trimSeparators
    ]

    "Das genaueste passende Muster der Site oder nil."
    patternFor: path [
        | best |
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
        self hasGeneratedName ifTrue: [self name: (self generatedName: pattern path: path)]
    ]

    generatedName: pattern path: path [
        | title |
        pattern isNil ifFalse: [title := pattern titleFor: (pattern match: path)].
        ^title isNil ifTrue: [self parsedUrl host] ifFalse: [title]
    ]

    "Leer, nur der Host oder genau der Titel, den das Muster ergibt."
    hasGeneratedName [
        | url |
        (self name isNil or: [self name trimSeparators isEmpty]) ifTrue: [^true].
        url := self parsedUrl.
        url isNil ifTrue: [^false].
        ^self name = url host
            or: [self name = (self generatedName: (self patternFor: url path) path: url path)]
    ]

    storeParameters [
        | url pattern |
        (LinkParameter select: 'link_ID' is: self ID) do: [:each | each delete].
        url := self parsedUrl.
        pattern := self patternFor: url path.
        pattern isNil ifFalse: [
            (pattern match: url path) do: [:pair |
                self store: (pair at: 1) value: (pair at: 2) source: 'Pfad']
        ].
        url parametersDo: [:name :value | self store: name value: value source: 'Abfrage']
    ]

    store: name value: value source: source [
        LinkParameter new link_ID: self ID; name: name; value: value; source: source; save
    ]
]
