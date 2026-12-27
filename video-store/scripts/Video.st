"Aktionen und Weiterleitungen am Video."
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

    "/proxy/Video/thumbnail/<ID>/<Nummer>: ein Vorschaubild."
    proxy_thumbnail: ctx [
        ctx payload size = 1 ifFalse: [self error: 'Nummer des Vorschaubilds fehlt'].
        ^self agentPath, '/thumbnail/', self ID, '/', (ctx payload at: 1)
    ]

    "/proxy/Video/stream/<ID>: die erste Datei des Videos. Der Agent erwartet ihren Pfad in Base64."
    proxy_stream: ctx [
        | file volume |
        file := File find: 'video_ID' is: self ID.
        file isNil ifTrue: [self error: 'Video hat keine Datei'].
        volume := Volume id: file volume_ID.
        (volume isNil or: [volume mount_path isNil or: [file relative_path isNil]])
            ifTrue: [self error: 'Pfad der Datei ist unbekannt'].
        ^self agentPath, '/stream/',
            (PjlBase64 encode: (self pathOf: file relative_path on: volume mount_path))
    ]

    agentPath [
        self agent_ID isNil ifTrue: [self error: 'Video hat keinen Agenten'].
        ^self agent_ID
    ]

    "Laufwerke wie F:\ bekommen Backslashes, Unix-Verzeichnisse /."
    pathOf: relative on: mount [
        | base |
        (mount endsWith: ':\') ifTrue: [^mount, (relative copyReplaceAll: '/' with: '\')].
        base := mount.
        [base endsWith: '/'] whileTrue: [base := base copyFrom: 1 to: base size - 1].
        ^base, '/', relative
    ]
]
