"Aktionen am Video."
PjlEntity subclass: Video [

    "Legt nur einen Auftrag an. Die Abarbeitung uebernimmt der Agent des Videos."
    action_convert: ctx [
        | title |
        self agent_ID isNil ifTrue: [self error: 'Video hat keinen Agenten'].
        title := self name isNil ifTrue: ['Video'] ifFalse: [self name].
        VideoJob new
            name: 'Konvertierung: ', title;
            job_type: 'convert';
            video_ID: self ID;
            agent_ID: self agent_ID;
            save
    ]
]
