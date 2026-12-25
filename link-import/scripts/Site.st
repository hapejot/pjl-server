PjlEntity subclass: Site [

    "Nach dem Aendern der Muster: alle vorhandenen Links der Site neu zerlegen."
    action_analyse: ctx [
        (Link select: 'site_ID' is: self ID) do: [:each | each analyse]
    ]
]
