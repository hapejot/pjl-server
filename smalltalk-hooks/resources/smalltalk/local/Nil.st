"nil is created by the runtime and is the only instance of Nil. Object answers
 these messages for every other receiver."
Nil extend [
    isNil [ ^true ]
    notNil [ ^false ]
    ifNil: nilBlock [ ^nilBlock value ]
    ifNil: nilBlock ifNotNil: notNilBlock [ ^nilBlock value ]
    ifNotNil: notNilBlock [ ^nil ]
    ifNotNil: notNilBlock ifNil: nilBlock [ ^nilBlock value ]
]
