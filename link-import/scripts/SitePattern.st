"Ein Pfadmuster einer Site, z. B. '/issues/{ticket}'. Teile in geschweiften Klammern
 sind Platzhalter, alle anderen muessen genau so im Pfad stehen."
PjlEntity subclass: SitePattern [

    segments [
        self pattern isNil ifTrue: [^Array new: 0].
        ^self pattern substrings: '/'
    ]

    isPlaceholder: segment [
        ^segment size > 2 and: [(segment startsWith: '{') and: [segment endsWith: '}']]
    ]

    "Anzahl der festen Teile. Passen mehrere Muster, gewinnt das genaueste."
    weight [
        ^(self segments reject: [:each | self isPlaceholder: each]) size
    ]

    "Die Platzhalter als Array von {name. wert}, oder nil, wenn der Pfad nicht passt."
    match: path [
        | segments parts result |
        segments := self segments.
        parts := path reject: [:each | each isEmpty].
        (segments isEmpty or: [segments size ~= parts size]) ifTrue: [^nil].
        result := OrderedCollection new.
        1 to: segments size do: [:index |
            | segment |
            segment := segments at: index.
            (self isPlaceholder: segment)
                ifTrue: [result add: {segment copyFrom: 2 to: segment size - 1. parts at: index}]
                ifFalse: [segment = (parts at: index) ifFalse: [^nil]]
        ].
        ^result asArray
    ]

    "Die Titelvorlage mit eingesetzten Werten."
    titleFor: values [
        | text |
        (self title isNil or: [self title trimSeparators isEmpty]) ifTrue: [^nil].
        text := self title.
        values do: [:pair |
            text := self replace: '{' , (pair at: 1) , '}' in: text with: (pair at: 2)
        ].
        ^text
    ]

    "Ersetzt das erste Vorkommen."
    replace: part in: text with: value [
        1 to: text size - part size + 1 do: [:start |
            (text copyFrom: start to: start + part size - 1) = part ifTrue: [
                ^(text copyFrom: 1 to: start - 1) , value
                    , (text copyFrom: start + part size to: text size)]
        ].
        ^text
    ]
]
