Magnitude subclass: Character [
    Character class >> value: code [
        <primitive: VMpr_Character_create>
        self error: 'Character value unavailable'
    ]

    Character class >> codePoint: code [
        ^self value: code
    ]

    Character class >> cr [
        ^self value: 13
    ]

    Character class >> nl [
        ^self value: 10
    ]

    Character class >> digitValue: value [
        value < 10
            ifTrue: [^self value: 48 + value]
            ifFalse: [^self value: 55 + value]
    ]

    isCharacter [
        ^true
    ]

    = other [
        <primitive: VMpr_Object_identity>
        ^false
    ]
]
