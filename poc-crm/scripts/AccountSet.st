PjlEntity subclass: AccountSet [
    beforeCreateDisabled: ctx [
        ctx payload at: 'name' put: 'Firmenname'.
        ^ctx
    ]

    beforeDraftActivateDisabled: ctx [
        | draft |
        draft := ctx current at: 'draft'.
        (draft at: 'city') = 'Hannover'
        ifFalse: [self error: 'Stadt ist nicht Hannover']. 
        ^ctx
    ]
]
