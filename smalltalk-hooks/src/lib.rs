use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, RwLock},
};

use file_repo::{DirRepository, FileRepository};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use st::{
    Interpreter, InterpreterError,
    memory::{SmalltalkClass, SmalltalkObject, Value},
    vm::{
        error::RuntimeError,
        execution::{Execution, ExecutionLimits},
    },
};
use tracing::*;

use json::to_smalltalk;

mod json;
mod store;
mod url;

pub use store::{MAX_RECORDS, ScriptStore, with_store};

/// Grenzen je Aufruf. Der Grundwert entspricht im Release-Build einigen Sekunden; die
/// Zugabe je uebergebenem Satz verhindert, dass grosse Listen ihn aufbrauchen.
const MAX_INSTRUCTIONS: u64 = 5_000_000;
const INSTRUCTIONS_PER_RECORD: u64 = 50_000;
const MAX_CALL_DEPTH: usize = 1_000;
/// Reicht auch im Debug-Build fuer `MAX_CALL_DEPTH` Ebenen.
const SCRIPT_STACK: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SmalltalkError {
    #[error("{0}")]
    Script(String),
}

const BRIDGE_SOURCE: &str = r#"
Object subclass: PjlJsonObject [
    | keys values count |

    initialize [
        keys := Array new: 0.
        values := Array new: 0.
        count := 0.
        ^self
    ]

    at: key [ <primitive: Pjl_Json_at> ]
    at: key put: value [ <primitive: Pjl_Json_atPut> ]
    includesKey: key [ <primitive: Pjl_Json_includesKey> ]

    keys [ ^keys ]
    values [ ^values ]
    count [ ^count ]
]

Object subclass: PjlContext [
    | entity op kind key property payload current query record patch |
    PjlContext class >> pjlInput [ <primitive: Pjl_Context_input> ]
    entity [ ^entity ]
    entity: value [ entity := value. ^entity ]
    op [ ^op ]
    op: value [ op := value. ^op ]
    kind [ ^kind ]
    kind: value [ kind := value. ^kind ]
    key [ ^key ]
    key: value [ key := value. ^key ]
    property [ ^property ]
    property: value [ property := value. ^property ]
    payload [ ^payload ]
    payload: value [ payload := value. ^payload ]
    current [ ^current ]
    current: value [ current := value. ^current ]
    query [ ^query ]
    query: value [ query := value. ^query ]
    record [ ^record ]
    record: value [ record := value. ^record ]
    patch [ ^patch ]
    patch: value [ patch := value. ^patch ]
]

Object subclass: ApplicationLog [
    ApplicationLog class >> info: value [ ^self write: 'info' value: value ]
    ApplicationLog class >> warning: value [ ^self write: 'warning' value: value ]
    ApplicationLog class >> error: value [ ^self write: 'error' value: value ]
    ApplicationLog class >> write: level value: value [
        <primitive: Pjl_ApplicationLog_write>
        ^self
    ]
]

Object subclass: PjlBase64 [
    "Der Text als UTF-8, in Base64 mit Fuellzeichen."
    PjlBase64 class >> encode: text [ <primitive: Pjl_Base64_encode> ]
]

"Eine zerlegte URL. Alle Texte sind dekodiert."
Object subclass: PjlUrl [
    | scheme host port path parameters fragment |

    PjlUrl class >> parse: text [
        | parts |
        parts := self pjlParse: text.
        parts isNil ifTrue: [^nil].
        ^self basicNew pjlParts: parts
    ]
    PjlUrl class >> pjlParse: text [ <primitive: Pjl_Url_parse> ]
    PjlUrl class >> pjlBuild: parts [ <primitive: Pjl_Url_build> ]

    pjlParts: parts [
        scheme := parts at: 1.
        host := parts at: 2.
        port := parts at: 3.
        path := parts at: 4.
        parameters := parts at: 5.
        fragment := parts at: 6.
        ^self
    ]

    scheme [ ^scheme ]
    host [ ^host ]
    port [ ^port ]
    path [ ^path ]
    path: segments [ path := segments ]
    fragment [ ^fragment ]
    fragment: text [ fragment := text ]

    parameterNames [ ^parameters collect: [:pair | pair at: 1] ]
    parametersDo: aBlock [
        parameters do: [:pair | aBlock value: (pair at: 1) value: (pair at: 2)]
    ]
    parameter: name [
        parameters do: [:pair | (pair at: 1) = name ifTrue: [^pair at: 2]].
        ^nil
    ]
    parameter: name put: value [
        | result found |
        result := OrderedCollection new.
        found := false.
        parameters do: [:pair |
            (pair at: 1) = name
                ifFalse: [result add: pair]
                ifTrue: [
                    found ifFalse: [result add: {name. value}].
                    found := true
                ]
        ].
        found ifFalse: [result add: {name. value}].
        parameters := result asArray.
        ^value
    ]
    removeParameter: name [
        parameters := parameters reject: [:pair | (pair at: 1) = name]
    ]

    asString [
        ^PjlUrl pjlBuild: {scheme. host. port. path. parameters. fragment}
    ]
    printString [ ^self asString ]
    displayString [ ^self asString ]
]

Object subclass: Transcript [
    Transcript class >> show: value [ ApplicationLog info: value. ^self ]
    Transcript class >> showCr: value [ ApplicationLog info: value. ^self ]
    Transcript class >> cr [ ^self ]
    Transcript class >> nl [ ^self ]
]

"Eine Instanz ist ein Datensatz: der des laufenden Ereignisses oder ein selbst gelesener
 oder angelegter. pjlMode legt fest, wohin Aenderungen gehen: 'payload', 'patch', 'property'
 oder 'none'. pjlState ist beim Datensatz des Ereignisses nil, sonst 'new', 'stored' oder
 'deleted'."
Object subclass: PjlEntity [
    | pjlContext pjlBase pjlMode pjlState |

    "Ein neuer Datensatz. Vorgabewerte kann eine eigene Methode initialize setzen."
    PjlEntity class >> new [
        | record |
        record := self basicNew.
        record pjlNew.
        record initialize.
        ^record
    ]
    PjlEntity class >> id: value [ ^self find: 'ID' is: value ]
    PjlEntity class >> find: field is: value [
        ^self pjlFirst: {field} values: {value}
    ]
    PjlEntity class >> find: field is: value and: field2 is: value2 [
        ^self pjlFirst: {field. field2} values: {value. value2}
    ]
    PjlEntity class >> select: field is: value [
        ^self pjlSelect: {field} values: {value} limit: nil
    ]
    PjlEntity class >> select: field is: value and: field2 is: value2 [
        ^self pjlSelect: {field. field2} values: {value. value2} limit: nil
    ]
    PjlEntity class >> all [ ^self pjlSelect: {} values: {} limit: nil ]

    PjlEntity class >> pjlFirst: fields values: values [
        | records |
        records := self pjlSelect: fields values: values limit: 1.
        records size = 0 ifTrue: [^nil].
        ^records at: 1
    ]
    PjlEntity class >> pjlSelect: fields values: values limit: limit [
        ^(self pjlFind: self fields: fields values: values limit: limit)
            collect: [:each | self basicNew pjlStored: each]
    ]
    PjlEntity class >> pjlFind: entity fields: fields values: values limit: limit [
        <primitive: Pjl_Store_find>
    ]
    PjlEntity class >> pjlCreate: entity record: record [ <primitive: Pjl_Store_create> ]
    PjlEntity class >> pjlPatch: entity base: base patch: patch [ <primitive: Pjl_Store_patch> ]
    PjlEntity class >> pjlDelete: entity base: base [ <primitive: Pjl_Store_delete> ]

    PjlEntity class >> pjlFor: ctx base: base mode: mode [
        ^self basicNew pjlContext: ctx base: base mode: mode
    ]
    PjlEntity class >> pjlResult: result or: ctx [
        (PjlContext == result class) ifTrue: [^result].
        ^ctx
    ]
    "Ein Aufruf von afterRead: je Satz der Liste."
    PjlEntity class >> pjlReadList: ctx [
        | list items i item |
        list := self pjlResult: (self afterReadList: ctx) or: ctx.
        items := list payload.
        i := 1.
        [i <= items size] whileTrue: [
            item := PjlContext basicNew.
            item entity: ctx entity.
            item op: ctx op.
            item kind: 'entity'.
            item key: nil.
            item property: nil.
            item current: nil.
            item query: nil.
            item record: nil.
            item patch: nil.
            item payload: (items at: i).
            item := self
                pjlResult: ((self pjlFor: item base: nil mode: 'payload') afterRead: item)
                or: item.
            items at: i put: item payload.
            i := i + 1
        ].
        ^list
    ]
    "Vor dem Lesen gibt es keinen Datensatz, deshalb auf der Klassenseite."
    PjlEntity class >> beforeRead: ctx [
        ^(self pjlFor: nil base: nil mode: 'none') beforeRead: ctx
    ]
    PjlEntity class >> afterReadList: ctx [ ^ctx ]

    pjlContext: ctx base: base mode: mode [
        pjlContext := ctx.
        pjlBase := base.
        pjlMode := mode.
        ^self
    ]
    initialize [ ^self ]
    pjlNew [
        pjlContext := PjlContext basicNew.
        pjlContext payload: PjlJsonObject basicNew initialize.
        pjlMode := 'payload'.
        pjlState := 'new'.
        ^self
    ]
    pjlStored: record [
        pjlContext := PjlContext basicNew.
        pjlBase := record.
        pjlMode := 'patch'.
        pjlState := 'stored'.
        ^self
    ]
    pjlCheck: action [
        pjlState isNil ifTrue: [
            self error: action, ' ist beim Datensatz des Ereignisses nicht moeglich'
        ].
        pjlState = 'deleted' ifTrue: [self error: 'Der Datensatz ist bereits geloescht']
    ]
    "Schreibt einen neuen Datensatz oder die geaenderten Felder eines gelesenen."
    save [
        self pjlCheck: 'save'.
        pjlState = 'new' ifTrue: [
            ^self pjlStored:
                (PjlEntity pjlCreate: self class record: pjlContext payload)
        ].
        pjlContext patch isNil ifTrue: [^self].
        ^self pjlStored: (PjlEntity
            pjlPatch: self class base: pjlBase patch: pjlContext patch)
    ]
    delete [
        self pjlCheck: 'delete'.
        pjlState = 'new' ifTrue: [self error: 'Der Datensatz ist noch nicht gespeichert'].
        PjlEntity pjlDelete: self class base: pjlBase.
        pjlState := 'deleted'.
        ^self
    ]
    pjlTarget [
        pjlMode = 'payload' ifTrue: [^pjlContext payload].
        pjlMode = 'patch' ifTrue: [^pjlContext patch].
        ^nil
    ]

    at: key [
        | target |
        pjlContext = nil ifTrue: [self error: 'Hier gibt es keinen Datensatz'].
        (pjlMode = 'property' and: [key = pjlContext property])
            ifTrue: [^pjlContext payload].
        target := self pjlTarget.
        target = nil ifFalse: [
            (target includesKey: key) ifTrue: [^target at: key]
        ].
        pjlBase = nil ifTrue: [^nil].
        ^pjlBase at: key
    ]
    at: key put: value [
        pjlContext = nil ifTrue: [self error: 'Hier gibt es keinen Datensatz'].
        pjlState = 'deleted' ifTrue: [self error: 'Der Datensatz ist bereits geloescht'].
        pjlMode = 'none'
            ifTrue: [self error: 'Der Datensatz kann hier nicht geaendert werden: ', key].
        pjlMode = 'property' ifTrue: [
            key = pjlContext property ifTrue: [pjlContext payload: value].
            ^value
        ].
        (pjlMode = 'patch' and: [pjlContext patch = nil])
            ifTrue: [pjlContext patch: PjlJsonObject basicNew initialize].
        ^self pjlTarget at: key put: value
    ]
    "Steht das Feld in dieser Operation zur Aenderung an?"
    hasChanged: key [
        | target |
        pjlContext = nil ifTrue: [^false].
        target := self pjlTarget.
        target = nil ifTrue: [^false].
        ^target includesKey: key
    ]

    beforeCreate: ctx [ ^ctx ]
    beforePatch: ctx [ ^ctx ]
    beforeDelete: ctx [ ^ctx ]
    beforeDraftEdit: ctx [ ^ctx ]
    beforeDraftActivate: ctx [ ^ctx ]
    beforeDraftPrepare: ctx [ ^ctx ]
    afterCreate: ctx [ ^ctx ]
    afterPatch: ctx [ ^ctx ]
    afterDelete: ctx [ ^ctx ]
    afterDraftEdit: ctx [ ^ctx ]
    afterDraftActivate: ctx [ ^ctx ]
    afterDraftPrepare: ctx [ ^ctx ]
    beforeRead: ctx [ ^ctx ]
    afterRead: ctx [ ^ctx ]
]
"#;

/// Interpreter mit geladener Bruecke und den Klassen, aus denen Rust Objekte erzeugt.
struct Runtime {
    interpreter: Interpreter,
    context: SmalltalkClass,
    json: SmalltalkClass,
}

impl Runtime {
    fn build() -> anyhow::Result<Self> {
        let interpreter = build_interpreter()?;
        interpreter.load_source(BRIDGE_SOURCE)?;
        let class = |name: &str| match interpreter.eval(&format!("^{name}"))? {
            Value::Class(class) => Ok(class),
            _ => Err(anyhow::anyhow!("Klasse {name} fehlt")),
        };
        Ok(Self {
            context: class("PjlContext")?,
            json: class(json::CLASS)?,
            interpreter,
        })
    }
}

fn build_interpreter() -> Result<Interpreter, InterpreterError> {
    let interpreter = Interpreter::embedded(&["local/TCPServer.st"])?;
    interpreter.register_primitive("Pjl_ApplicationLog_write", Arc::new(write_log))?;
    interpreter.register_primitive("Pjl_Context_input", Arc::new(store::input))?;
    interpreter.register_primitive("Pjl_Json_at", Arc::new(json::at))?;
    interpreter.register_primitive("Pjl_Json_atPut", Arc::new(json::at_put))?;
    interpreter.register_primitive("Pjl_Json_includesKey", Arc::new(json::includes_key))?;
    interpreter.register_primitive("Pjl_Store_find", Arc::new(store::find))?;
    interpreter.register_primitive("Pjl_Store_create", Arc::new(store::create))?;
    interpreter.register_primitive("Pjl_Store_patch", Arc::new(store::patch))?;
    interpreter.register_primitive("Pjl_Store_delete", Arc::new(store::delete))?;
    interpreter.register_primitive("Pjl_Base64_encode", Arc::new(url::base64))?;
    interpreter.register_primitive("Pjl_Url_parse", Arc::new(url::parse))?;
    interpreter.register_primitive("Pjl_Url_build", Arc::new(url::build))?;
    Ok(interpreter)
}

thread_local! {
    /// Entitaet und Methode des laufenden Aufrufs als Herkunft der Log-Eintraege.
    static LOG_SOURCE: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Setzt die Herkunft fuer die Dauer eines Aufrufs und stellt sie danach wieder her.
struct LogSource(String);

impl LogSource {
    fn enter(entity: &str, method: &str) -> Self {
        let source = format!("{entity}.{}", method.trim_end_matches(':'));
        Self(LOG_SOURCE.with(|current| current.replace(source)))
    }
}

impl Drop for LogSource {
    fn drop(&mut self) {
        LOG_SOURCE.with(|current| current.replace(std::mem::take(&mut self.0)));
    }
}

fn write_log(
    receiver: &Value,
    args: &[Value],
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let [Value::String(level), value] = args else {
        return Err("ApplicationLog: Stufe und Wert erwartet".into());
    };
    let text = log_text(value);
    LOG_SOURCE.with(|source| {
        let source = source.borrow();
        match level.to_rust_string()?.as_str() {
            "error" => error!(target: "smalltalk_hooks::script", "{source}: {text}"),
            "warning" => warn!(target: "smalltalk_hooks::script", "{source}: {text}"),
            _ => info!(target: "smalltalk_hooks::script", "{source}: {text}"),
        }
        Ok(receiver.clone())
    })
}

/// Texte unveraendert, alles andere als JSON. Zeilenumbrueche werden maskiert, damit
/// Benutzereingaben keine zusaetzlichen Log-Zeilen vortaeuschen koennen.
fn log_text(value: &Value) -> String {
    match smalltalk_value_to_json(value) {
        Ok(serde_json::Value::String(text)) => text.replace('\r', "\\r").replace('\n', "\\n"),
        Ok(value) => value.to_string(),
        // Ein Log-Aufruf soll die Fachoperation nicht abbrechen.
        Err(_) => "<nicht darstellbares Objekt>".to_string(),
    }
}

fn stem(name: &str) -> Option<&str> {
    name.strip_suffix(".st").filter(|s| !s.is_empty())
}

struct Inner {
    runtime: RwLock<Arc<Runtime>>,
    scripts: RwLock<BTreeMap<String, String>>,
    errors: RwLock<BTreeMap<String, String>>,
    /// Quelle der Skripte (Verzeichnis oder ZIP).
    repo: Arc<dyn FileRepository>,
    /// Feldnamen je Entitaet, aus denen die Zugriffsmethoden entstehen.
    fields: RwLock<BTreeMap<String, Vec<String>>>,
    /// Ereignismethoden, die ein Skript selbst definiert oder von einer eigenen Oberklasse
    /// erbt. Fuer alle anderen muss kein Aufruf vorbereitet werden.
    handlers: RwLock<BTreeMap<String, BTreeSet<String>>>,
}

/// Praefix fuer Methoden der Klassenseite in `Inner::handlers`.
const CLASS_SIDE: &str = "class ";
const BEFORE_READ: &[&str] = &["class beforeRead:", "beforeRead:"];
const AFTER_READ_LIST: &[&str] = &["afterRead:", "class afterReadList:"];
const CLASS_EVENTS: [&str; 2] = ["beforeRead:", "afterReadList:"];
const EVENTS: [&str; 14] = [
    "beforeCreate:",
    "beforePatch:",
    "beforeDelete:",
    "beforeDraftEdit:",
    "beforeDraftActivate:",
    "beforeDraftPrepare:",
    "afterCreate:",
    "afterPatch:",
    "afterDelete:",
    "afterDraftEdit:",
    "afterDraftActivate:",
    "afterDraftPrepare:",
    "beforeRead:",
    "afterRead:",
];

/// Empfaenger eines Hook-Aufrufs.
enum Receiver {
    /// Der Datensatz: Ausdruck fuer den gespeicherten Stand und Ziel der Aenderungen.
    Record {
        base: &'static str,
        mode: &'static str,
    },
    /// Wie `Record` ohne Aenderungen; die Antwort der Methode ist das Ergebnis.
    Reader,
    /// Die Klasse selbst.
    Class,
    /// Jeder Satz der Liste im Payload.
    EachRecord,
}

const ACTIVE: &str = "(ctx current = nil ifTrue: [nil] ifFalse: [ctx current at: 'active'])";
const DRAFT: &str = "(ctx current = nil ifTrue: [nil] ifFalse: [ctx current at: 'draft'])";

fn before_receiver(op: &str, key: Option<&serde_json::Value>) -> Receiver {
    let addressed = match key.and_then(|key| key["IsActiveEntity"].as_bool()) {
        Some(true) => ACTIVE,
        Some(false) => DRAFT,
        None => "nil",
    };
    let (base, mode) = match op {
        "create" => ("nil", "payload"),
        "patch" => (addressed, "payload"),
        "draft_activate" | "draft_prepare" => (DRAFT, "patch"),
        "draft_edit" => (ACTIVE, "none"),
        "delete" => (addressed, "none"),
        _ => ("nil", "payload"),
    };
    Receiver::Record { base, mode }
}

pub struct SmalltalkHooks {
    inner: Arc<Inner>,
    _watcher: Option<RecommendedWatcher>,
}

impl SmalltalkHooks {
    pub fn load(dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let inner = Inner::load(Arc::new(DirRepository::new(&dir)))?;
        let watcher_inner = inner.clone();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if let Ok(event) = result {
                    if script_change(&event.kind)
                        && event
                            .paths
                            .iter()
                            .any(|path| path.extension().is_some_and(|ext| ext == "st"))
                    {
                        let _ = tx.send(());
                    }
                }
            })?;
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                while rx
                    .recv_timeout(std::time::Duration::from_millis(300))
                    .is_ok()
                {}
                let _ = watcher_inner.reload();
            }
        });
        Ok(Self {
            inner,
            _watcher: Some(watcher),
        })
    }

    /// Laedt Skripte aus einer beliebigen Quelle, z. B. einem ZIP. Ohne Beobachtung:
    /// Aenderungen wirken nur ueber `reload()`.
    pub fn load_from(repo: Arc<dyn FileRepository>) -> anyhow::Result<Self> {
        Ok(Self {
            inner: Inner::load(repo)?,
            _watcher: None,
        })
    }

    pub fn reload(&self) -> anyhow::Result<usize> {
        self.inner.reload()?;
        Ok(self.inner.errors.read().unwrap().len())
    }

    /// Legt die Felder je Entitaet fest und laedt die Skripte neu. Jedes Feld bekommt die
    /// Methoden `feld` und `feld:`, sofern das Skript sie nicht selbst definiert.
    /// Skripte mit unzulaessigem Namen sind ein Fehler: Ihre Regeln wuerden sonst
    /// unbemerkt nicht mehr gelten.
    pub fn set_fields(&self, fields: BTreeMap<String, Vec<String>>) -> anyhow::Result<()> {
        *self.inner.fields.write().unwrap() = fields;
        let misnamed = self.inner.reload()?;
        anyhow::ensure!(misnamed.is_empty(), "{}", misnamed.join("; "));
        Ok(())
    }

    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({
            "entities": self.inner.scripts.read().unwrap().keys().collect::<Vec<_>>(),
            "errors": self.inner.errors.read().unwrap().clone(),
        })
    }

    pub fn has_script(&self, entity: &str) -> bool {
        self.inner.scripts.read().unwrap().contains_key(entity)
    }

    pub fn has_action(&self, entity: &str, name: &str) -> bool {
        self.has_method(entity, &format!("action_{name}:"))
    }

    pub fn has_proxy(&self, entity: &str, name: &str) -> bool {
        self.has_method(entity, &format!("proxy_{name}:"))
    }

    fn has_method(&self, entity: &str, method: &str) -> bool {
        let x = self.inner.scripts.read().unwrap();
        let c = x.contains_key(entity);
        if c {
            trace!("script for entity {} found", entity);
        } else {
            warn!("script for entity {} not found!", entity);
            for s in x.keys() {
                warn!("   {} available", s);
            }
        }
        c && x.get(entity).is_some_and(|source| {
            let r = source.contains(method);
            trace!("checking source for {method} -> {r:?}");
            r
        })
    }

    pub fn before(
        &self,
        entity: &str,
        op: &str,
        payload: &mut serde_json::Value,
    ) -> Result<(), SmalltalkError> {
        self.before_operation(entity, op, payload, None, None)
            .map(|_| ())
    }

    /// Liefert die Aenderungen am Datensatz, die nicht ueber den Payload laufen koennen:
    /// Beim Aktivieren und Vorbereiten eines Entwurfs enthaelt der nur den Schluessel.
    pub fn before_operation(
        &self,
        entity: &str,
        op: &str,
        payload: &mut serde_json::Value,
        key: Option<serde_json::Value>,
        current: Option<&serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, SmalltalkError> {
        let method = format!("before{}:", pascal(op));
        if !self.handles(entity, &[&method]) {
            return Ok(None);
        }
        let context = Context {
            payload: Some(payload),
            key: key.as_ref(),
            current,
            ..Context::new(entity, op, "write")
        };
        let receiver = before_receiver(op, key.as_ref());
        let result = self.call(entity, &method, &context, &receiver)?;
        let patch = match receiver {
            Receiver::Record { mode: "patch", .. } => {
                let patch = context_object_value(result.clone(), "patch").ok_or_else(|| {
                    SmalltalkError::Script(format!(
                        "{entity}.{method} der Datensatz enthaelt einen nicht speicherbaren Wert"
                    ))
                })?;
                patch
                    .as_object()
                    .is_some_and(|v| !v.is_empty())
                    .then_some(patch)
            }
            _ => None,
        };
        take_payload(result, payload)?;
        Ok(patch)
    }

    pub fn after(
        &self,
        entity: &str,
        op: &str,
        payload: &mut serde_json::Value,
    ) -> Result<(), SmalltalkError> {
        let method = format!("after{}:", pascal(op));
        if !self.handles(entity, &[&method]) {
            return Ok(());
        }
        let context = Context {
            payload: Some(payload),
            ..Context::new(entity, op, "write")
        };
        let receiver = Receiver::Record {
            base: "nil",
            mode: "payload",
        };
        let result = self.call(entity, &method, &context, &receiver)?;
        take_payload(result, payload)
    }

    pub fn before_read(
        &self,
        entity: &str,
        key: Option<serde_json::Value>,
        query: &mut serde_json::Value,
    ) -> Result<(), SmalltalkError> {
        if !self.handles(entity, BEFORE_READ) {
            return Ok(());
        }
        let kind = if key.is_some() { "entity" } else { "list" };
        let context = Context {
            key: key.as_ref(),
            query: Some(query),
            ..Context::new(entity, "read", kind)
        };
        let result = self.call(entity, "beforeRead:", &context, &Receiver::Class)?;
        take_query(result, query)
    }

    pub fn after_read(
        &self,
        entity: &str,
        kind: &str,
        key: Option<serde_json::Value>,
        property: Option<&str>,
        payload: &mut serde_json::Value,
    ) -> Result<(), SmalltalkError> {
        let methods: &[&str] = match kind {
            "list" => AFTER_READ_LIST,
            _ => &["afterRead:"],
        };
        if !self.handles(entity, methods) {
            return Ok(());
        }
        let context = Context {
            key: key.as_ref(),
            property,
            payload: Some(payload),
            ..Context::new(entity, "read", kind)
        };
        let receiver = match kind {
            "list" => Receiver::EachRecord,
            "property" => Receiver::Record {
                base: "ctx key",
                mode: "property",
            },
            _ => Receiver::Record {
                base: "nil",
                mode: "payload",
            },
        };
        let result = self.call(entity, "afterRead:", &context, &receiver)?;
        take_payload(result, payload)
    }

    pub fn action(
        &self,
        entity: &str,
        name: &str,
        record: serde_json::Value,
    ) -> Result<serde_json::Value, SmalltalkError> {
        if !self.inner.scripts.read().unwrap().contains_key(entity) {
            return Err(SmalltalkError::Script(format!("{entity}: Skript fehlt")));
        }
        let context = Context {
            record: Some(&record),
            ..Context::new(entity, "action", "entity")
        };
        let receiver = Receiver::Record {
            base: "ctx record",
            mode: "patch",
        };
        let result = self.call(entity, &format!("action_{name}:"), &context, &receiver)?;
        match context_object_value(result, "patch") {
            // Eine Aktion darf auch nur andere Datensaetze aendern.
            Some(serde_json::Value::Null) => Ok(serde_json::json!({})),
            Some(patch) if patch.is_object() => Ok(patch),
            _ => Err(SmalltalkError::Script(format!(
                "{entity}.action_{name}: ctx patch muss ein PjlJsonObject sein"
            ))),
        }
    }

    /// Pfad einer Weiterleitung aus `proxy_<name>:`. `ctx payload` enthaelt die weiteren
    /// Abschnitte der aufgerufenen Adresse als Texte.
    pub fn proxy_path(
        &self,
        entity: &str,
        name: &str,
        record: &serde_json::Value,
        parameters: &[&str],
    ) -> Result<String, SmalltalkError> {
        let parameters = serde_json::json!(parameters);
        let context = Context {
            record: Some(record),
            payload: Some(&parameters),
            ..Context::new(entity, "proxy", "entity")
        };
        let method = format!("proxy_{name}:");
        match self.call(entity, &method, &context, &Receiver::Reader)? {
            Value::String(path) => path.to_rust_string().map_err(SmalltalkError::Script),
            _ => Err(SmalltalkError::Script(format!(
                "{entity}.{method} muss den Pfad als Text liefern"
            ))),
        }
    }

    /// Reagiert das Skript vor bzw. nach dem Lesen von Listen?
    pub fn read_events(&self, entity: &str) -> (bool, bool) {
        (
            self.handles(entity, BEFORE_READ),
            self.handles(entity, AFTER_READ_LIST),
        )
    }

    /// Reagiert das Skript auf mindestens eine der Methoden?
    fn handles(&self, entity: &str, methods: &[&str]) -> bool {
        self.inner.scripts.read().unwrap().contains_key(entity)
            && self
                .inner
                .handlers
                .read()
                .unwrap()
                .get(entity)
                .is_none_or(|own| methods.iter().any(|method| own.contains(*method)))
    }

    fn call(
        &self,
        entity: &str,
        method: &str,
        context: &Context,
        receiver: &Receiver,
    ) -> Result<Value, SmalltalkError> {
        let class = entity;
        let mut source = String::from("| ctx | ctx := PjlContext pjlInput. ");
        source.push_str(&match receiver {
            Receiver::Record { base, mode } => format!(
                "^PjlEntity pjlResult: (({class} pjlFor: ctx base: {base} mode: '{mode}') {method} ctx) or: ctx"
            ),
            Receiver::Reader => format!(
                "^({class} pjlFor: ctx base: ctx record mode: 'none') {method} ctx"
            ),
            Receiver::Class => format!("^PjlEntity pjlResult: ({class} {method} ctx) or: ctx"),
            Receiver::EachRecord => format!("^{class} pjlReadList: ctx"),
        });
        // Ein Neuladen der Skripte muss nicht auf das Ende dieses Aufrufs warten.
        let runtime = self.inner.runtime.read().unwrap().clone();
        let records = match context.payload {
            Some(serde_json::Value::Array(items)) => items.len(),
            _ => 0,
        };
        context
            .build(&runtime)
            .and_then(|input| {
                run_limited(&runtime, &source, input, records, || {
                    LogSource::enter(entity, method)
                })
            })
            .map_err(|message| SmalltalkError::Script(format!("{entity}.{method}: {message}")))
    }
}

/// Fuehrt den Quelltext mit begrenzten Anweisungen und begrenzter Tiefe aus. Eigener Thread,
/// weil der Stack der Server-Threads schon bei geringer Tiefe ueberlaufen und damit den
/// ganzen Prozess beenden wuerde.
fn run_limited<G>(
    runtime: &Runtime,
    source: &str,
    input: Value,
    records: usize,
    enter: impl FnOnce() -> G + Send,
) -> Result<Value, String> {
    let limits = ExecutionLimits {
        max_instructions: Some(
            u64::try_from(records)
                .unwrap_or(u64::MAX)
                .saturating_mul(INSTRUCTIONS_PER_RECORD)
                .saturating_add(MAX_INSTRUCTIONS),
        ),
        max_call_depth: Some(MAX_CALL_DEPTH),
    };
    let call = store::Call {
        input: Some(input),
        json: runtime.json.clone(),
        store: store::current_store(),
    };
    let dispatch = dispatcher::get_default(Clone::clone);
    let span = Span::current();
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("smalltalk-script".into())
            .stack_size(SCRIPT_STACK)
            .spawn_scoped(scope, move || {
                dispatcher::with_default(&dispatch, || {
                    let _span = span.enter();
                    let _guard = enter();
                    store::enter(call);
                    runtime
                        .interpreter
                        .eval_with_limits(source, limits)
                        .map_err(|error| limit_message(&error).unwrap_or_else(|| error.to_string()))
                })
            })
            .map_err(|error| format!("Skript-Thread: {error}"))?
            .join()
            .unwrap_or_else(|_| Err("Skript unerwartet abgebrochen".into()))
    })
}

fn limit_message(error: &InterpreterError) -> Option<String> {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = cause {
        match error.downcast_ref::<RuntimeError>() {
            Some(RuntimeError::InstructionLimitExceeded) => {
                return Some("Skript abgebrochen, zu viele Anweisungen (Endlosschleife?)".into());
            }
            Some(RuntimeError::CallDepthLimitExceeded { .. }) => {
                return Some(
                    "Skript abgebrochen, zu viele verschachtelte Aufrufe (endlose Rekursion?)"
                        .into(),
                );
            }
            _ => cause = error.source(),
        }
    }
    None
}

/// Inhalt eines `PjlContext`.
#[derive(Default)]
struct Context<'a> {
    entity: &'a str,
    op: &'a str,
    kind: &'a str,
    key: Option<&'a serde_json::Value>,
    property: Option<&'a str>,
    payload: Option<&'a serde_json::Value>,
    current: Option<&'a serde_json::Value>,
    query: Option<&'a serde_json::Value>,
    record: Option<&'a serde_json::Value>,
}

/// Instanzvariablen von `PjlContext`, auf die Rust nach dem Aufruf zugreift.
const PAYLOAD: usize = 5;
const QUERY: usize = 7;
const PATCH: usize = 9;

impl<'a> Context<'a> {
    fn new(entity: &'a str, op: &'a str, kind: &'a str) -> Self {
        Self {
            entity,
            op,
            kind,
            ..Self::default()
        }
    }

    /// Die Reihenfolge entspricht den Instanzvariablen in `BRIDGE_SOURCE`.
    fn build(&self, runtime: &Runtime) -> Result<Value, String> {
        let text = |value: &str| to_smalltalk(&value.into(), &runtime.json);
        let data = |value: Option<&serde_json::Value>| match value {
            Some(value) => to_smalltalk(value, &runtime.json),
            None => Ok(Value::Nil),
        };
        let values = [
            text(self.entity)?,
            text(self.op)?,
            text(self.kind)?,
            data(self.key)?,
            self.property.map_or(Ok(Value::Nil), text)?,
            data(self.payload)?,
            data(self.current)?,
            data(self.query)?,
            data(self.record)?,
            Value::Nil,
        ];
        let context = SmalltalkObject::new(runtime.context.clone());
        for (index, value) in values.into_iter().enumerate() {
            context.set_instance_var(index, value)?;
        }
        Ok(Value::Object(context))
    }
}

fn script_change(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    )
}

fn pascal(value: &str) -> String {
    value
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect()
}

fn take_payload(result: Value, target: &mut serde_json::Value) -> Result<(), SmalltalkError> {
    let Some(payload) = context_object_value(result, "payload") else {
        return Err(SmalltalkError::Script(
            "Smalltalk-Hook muss ein PjlContext-Objekt zurueckgeben".into(),
        ));
    };
    *target = payload;
    Ok(())
}

fn take_query(result: Value, target: &mut serde_json::Value) -> Result<(), SmalltalkError> {
    let Some(query) = context_object_value(result, "query") else {
        return Err(SmalltalkError::Script(
            "Smalltalk-Hook muss ein PjlContext-Objekt zurueckgeben".into(),
        ));
    };
    *target = query;
    Ok(())
}

fn context_object_value(result: Value, field: &str) -> Option<serde_json::Value> {
    let Value::Object(object) = result else {
        return None;
    };
    let class = object.class().ok()?;
    let name = class.name().ok()?;
    if name != "PjlContext" {
        return None;
    }
    let vars = object.get_instance_vars().ok()?;
    let index = match field {
        "payload" => PAYLOAD,
        "query" => QUERY,
        "patch" => PATCH,
        _ => return None,
    };
    vars.get(index)
        .and_then(|value| smalltalk_value_to_json(value).ok())
}

fn smalltalk_value_to_json(value: &Value) -> Result<serde_json::Value, SmalltalkError> {
    match value {
        Value::Nil => Ok(serde_json::Value::Null),
        Value::Boolean(value) => Ok(serde_json::Value::Bool(*value)),
        Value::Integer(value) => Ok(serde_json::json!(value)),
        Value::Float(value) => serde_json::Number::from_f64(*value)
            .map(serde_json::Value::Number)
            .ok_or_else(|| SmalltalkError::Script("Ungueltige Floating-Point-Zahl".into())),
        Value::String(_) | Value::Symbol(_) => json::text(value)
            .map(serde_json::Value::from)
            .map_err(SmalltalkError::Script),
        Value::Array(items) => {
            let items = items
                .lock()
                .map_err(|error| SmalltalkError::Script(error.to_string()))?;
            let mut result = Vec::with_capacity(items.len());
            for item in items.iter() {
                result.push(smalltalk_value_to_json(item)?);
            }
            Ok(serde_json::Value::Array(result))
        }
        Value::Object(object) => {
            let class = object.class().map_err(SmalltalkError::Script)?;
            if class.name().map_err(SmalltalkError::Script)? != json::CLASS {
                return Err(SmalltalkError::Script(
                    "Unerwartetes Smalltalk-Objekt in JSON-Kontext".into(),
                ));
            }
            let vars = object.get_instance_vars().map_err(SmalltalkError::Script)?;
            let (Some(keys), Some(values), Some(Value::Integer(count))) =
                (vars.get(0), vars.get(1), vars.get(2))
            else {
                return Err(SmalltalkError::Script(
                    "PjlJsonObject hat ein ungueltiges Layout".into(),
                ));
            };
            let Value::Array(keys) = keys else {
                return Err(SmalltalkError::Script(
                    "PjlJsonObject.keys muss ein Array sein".into(),
                ));
            };
            let Value::Array(values) = values else {
                return Err(SmalltalkError::Script(
                    "PjlJsonObject.values muss ein Array sein".into(),
                ));
            };
            let keys = keys
                .lock()
                .map_err(|error| SmalltalkError::Script(error.to_string()))?;
            let values = values
                .lock()
                .map_err(|error| SmalltalkError::Script(error.to_string()))?;
            let mut map = serde_json::Map::new();
            for index in 0..usize::try_from(*count).unwrap_or(0).min(keys.len()) {
                let key = match &keys[index] {
                    Value::String(value) => {
                        value.to_rust_string().map_err(SmalltalkError::Script)?
                    }
                    _ => {
                        return Err(SmalltalkError::Script(
                            "PjlJsonObject-Schluessel muss ein String sein".into(),
                        ));
                    }
                };
                map.insert(key, smalltalk_value_to_json(&values[index])?);
            }
            Ok(serde_json::Value::Object(map))
        }
        other => Err(SmalltalkError::Script(format!(
            "Smalltalk-Wert kann nicht nach JSON konvertiert werden: {other:?}"
        ))),
    }
}

/// Ergaenzt `feld` und `feld:` in der Klasse der Entitaet. Vorhandene Methoden bleiben, auch
/// geerbte: Ein Feld `class` oder `size` ist nur ueber `at:` erreichbar.
fn define_accessors(
    interpreter: &Interpreter,
    entity: &str,
    fields: &[String],
) -> Result<(), String> {
    let class = |name: &str| {
        interpreter
            .eval(&format!("^{name}"))
            .map_err(|e| e.to_string())
    };
    let class_value = class(entity)?;
    let root = class("PjlEntity")?;
    if !matches!(class_value, Value::Class(_)) {
        return Err(format!("Klasse {entity} fehlt"));
    }
    if Execution::lookup_method(class_value.clone(), "pjlContext:base:mode:").is_err() {
        return Err(format!("{entity} muss von PjlEntity erben"));
    }
    let mut source = String::new();
    for field in fields.iter().filter(|field| is_identifier(field)) {
        let setter = format!("{field}:");
        for (selector, method) in [
            (field, format!("{field} [ ^self at: '{field}' ]\n")),
            (
                &setter,
                format!("{setter} value [ ^self at: '{field}' put: value ]\n"),
            ),
        ] {
            if Execution::lookup_method(root.clone(), selector).is_ok() {
                warn!(
                    "{entity}: Feld '{field}' ist nur ueber at: erreichbar, {selector} ist eine Methode von Object"
                );
            } else if Execution::lookup_method(class_value.clone(), selector).is_err() {
                source.push_str(&method);
            }
        }
    }
    if source.is_empty() {
        return Ok(());
    }
    interpreter
        .load_source(&format!("{entity} extend [\n{source}]\n"))
        .map_err(|e| e.to_string())
}

/// Legt Klassen fuer Entitaeten ohne eigenes Skript an, damit andere Skripte sie lesen und
/// schreiben koennen. Liefert die Entitaeten, deren Name in Smalltalk schon vergeben ist.
fn define_missing_classes(
    interpreter: &Interpreter,
    fields: &BTreeMap<String, Vec<String>>,
    sources: &BTreeMap<String, String>,
) -> anyhow::Result<BTreeSet<String>> {
    let mut unavailable = BTreeSet::new();
    let mut source = String::new();
    for entity in fields.keys().filter(|name| !sources.contains_key(*name)) {
        let usable = is_identifier(entity)
            && match interpreter.eval(&format!("^{entity}")) {
                // Ein Skript kann die Klasse unter anderem Dateinamen definieren.
                Ok(class @ Value::Class(_)) => {
                    Execution::lookup_method(class, "pjlContext:base:mode:").is_ok()
                }
                Ok(_) => false,
                Err(_) => {
                    source.push_str(&format!("PjlEntity subclass: {entity} [ ]\n"));
                    true
                }
            };
        if !usable {
            warn!(
                "{entity}: Skripte koennen nicht auf diese Entitaet zugreifen, der Name ist in Smalltalk vergeben oder unzulaessig"
            );
            unavailable.insert(entity.clone());
        }
    }
    interpreter.load_source(&source)?;
    Ok(unavailable)
}

/// Ereignismethoden, die nicht die leere Vorgabe aus `PjlEntity` sind. `None`, wenn sich
/// die Klasse nicht auswerten laesst; dann wird immer aufgerufen und der Fehler sichtbar.
fn own_handlers(interpreter: &Interpreter, entity: &str) -> Option<BTreeSet<String>> {
    if !is_identifier(entity) {
        return None;
    }
    let class = |name: &str| match interpreter.eval(&format!("^{name}")) {
        Ok(value @ Value::Class(_)) => Some(value),
        _ => None,
    };
    let own = |class: &Value, root: &Value, event: &str| {
        let method = |class: &Value| Execution::lookup_method(class.clone(), event).ok();
        match (method(class), method(root)) {
            (Some(Value::Method(own)), Some(Value::Method(default))) => {
                // Dieselbe Methode teilt sich denselben Code im Speicher.
                !std::ptr::eq(own.instructions(), default.instructions())
            }
            _ => true,
        }
    };
    let (instance, instance_root) = (class(entity)?, class("PjlEntity")?);
    let (meta, meta_root) = (
        class(&format!("{entity} class"))?,
        class("PjlEntity class")?,
    );
    let events = EVENTS
        .iter()
        .filter(|event| own(&instance, &instance_root, event))
        .map(|event| event.to_string());
    let class_events = CLASS_EVENTS
        .iter()
        .filter(|event| own(&meta, &meta_root, event))
        .map(|event| format!("{CLASS_SIDE}{event}"));
    Some(events.chain(class_events).collect())
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Ein Skript heisst wie seine Entitaet. Meldet Namen mit dem frueheren Zusatz `Set`.
fn outdated_name(name: &str, fields: &BTreeMap<String, Vec<String>>) -> Option<String> {
    let entity = name.strip_suffix("Set")?;
    (!fields.contains_key(name) && fields.contains_key(entity)).then(|| {
        format!(
            "{name}.st: Skript und Klasse heissen wie die Entitaet, bitte in {entity} umbenennen"
        )
    })
}

/// Meldet Skripte, die eine Klasse des Interpreters ersetzen wuerden, z. B. `Point`.
fn replaces_builtin(interpreter: &Interpreter, name: &str, source: &str) -> Option<String> {
    let words: Vec<&str> = source.split_whitespace().collect();
    let defines = words
        .windows(2)
        .any(|pair| pair[0] == "subclass:" && pair[1] == name);
    (defines && is_identifier(name) && matches!(interpreter.eval(&format!("^{name}")), Ok(Value::Class(_))))
        .then(|| {
            format!("{name}.st: {name} ist eine Klasse der Smalltalk-Umgebung, bitte die Entitaet umbenennen oder Rhai verwenden")
        })
}

impl Inner {
    fn load(repo: Arc<dyn FileRepository>) -> anyhow::Result<Arc<Self>> {
        let inner = Arc::new(Self {
            runtime: RwLock::new(Arc::new(Runtime::build()?)),
            scripts: RwLock::new(BTreeMap::new()),
            errors: RwLock::new(BTreeMap::new()),
            repo,
            fields: RwLock::new(BTreeMap::new()),
            handlers: RwLock::new(BTreeMap::new()),
        });
        inner.reload()?;
        Ok(inner)
    }

    /// Liefert die Meldungen zu unzulaessigen Skriptnamen; alle Fehler stehen im Status.
    fn reload(&self) -> anyhow::Result<Vec<String>> {
        let names = self
            .repo
            .list("")?
            .into_iter()
            .filter(|name| name.ends_with(".st"))
            .collect::<BTreeSet<_>>();

        let mut sources = BTreeMap::new();
        let mut errors = BTreeMap::new();
        for name in names {
            let entity = stem(&name).unwrap_or(&name);
            let source = self
                .repo
                .read(&name)
                .map_err(|error| error.to_string())
                .and_then(|data| {
                    String::from_utf8(data.to_vec()).map_err(|error| error.to_string())
                });
            match source {
                Ok(source) => {
                    sources.insert(entity.to_string(), source);
                }
                Err(error) => {
                    errors.insert(name, error);
                }
            }
        }

        let runtime = Runtime::build()?;
        let interpreter = &runtime.interpreter;
        let mut misnamed = Vec::new();
        for (entity, source) in &sources {
            let message = outdated_name(entity, &self.fields.read().unwrap())
                .or_else(|| replaces_builtin(interpreter, entity, source));
            if let Some(message) = message {
                errors.insert(format!("{entity}.st"), message.clone());
                misnamed.push(message);
                continue;
            }
            if let Err(error) = interpreter.load_source(source) {
                errors.insert(format!("{entity}.st"), error.to_string());
            }
        }
        if errors.is_empty() {
            let fields = self.fields.read().unwrap();
            let unavailable = define_missing_classes(interpreter, &fields, &sources)?;
            for (entity, fields) in fields.iter() {
                if unavailable.contains(entity) {
                    continue;
                }
                if let Err(error) = define_accessors(interpreter, entity, fields) {
                    errors.insert(format!("{entity}.st"), error);
                }
            }
        }
        if errors.is_empty() {
            *self.handlers.write().unwrap() = sources
                .keys()
                .filter_map(|entity| Some((entity.clone(), own_handlers(interpreter, entity)?)))
                .collect();
            *self.scripts.write().unwrap() = sources;
            self.errors.write().unwrap().clear();
            // The interpreter is replaced only after every script loads successfully.
            *self.runtime.write().unwrap() = Arc::new(runtime);
        } else {
            *self.errors.write().unwrap() = errors;
        }
        Ok(misnamed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn smalltalk_hook_mutates_payload_and_handles_action() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Account.st"),
            r#"
PjlEntity subclass: Account [
    beforeCreate: ctx [
        ctx payload at: 'Name' put: 'Firmenname'.
        ^ctx
    ]
    action_starten: ctx [
        ctx patch: (PjlJsonObject basicNew).
        ctx patch initialize.
        ctx patch at: 'status' put: 'In Bearbeitung'.
        ^ctx
    ]
]
"#,
        )
        .unwrap();

        let hooks = SmalltalkHooks::load(dir.path()).unwrap();
        let mut payload = serde_json::json!({"Name": "abc"});
        hooks.before("Account", "create", &mut payload).unwrap();
        assert_eq!(payload["Name"], "Firmenname");

        let record = serde_json::json!({"status": "Geplant"});
        let patch = hooks.action("Account", "starten", record).unwrap();
        assert_eq!(patch["status"], "In Bearbeitung");
    }

    #[derive(Clone, Default)]
    struct LogBuffer(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuffer {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn application_log_writes_level_source_and_value() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Log.st"),
            r#"
PjlEntity subclass: Log [
    beforeCreate: ctx [
        ApplicationLog info: 'Größe ', (ctx payload at: 'name').
        ApplicationLog warning: 9.5.
        ApplicationLog info: nil.
        ApplicationLog info: ctx payload.
        ApplicationLog info: ctx.
        Transcript show: 'eins'; cr; showCr: 'zwei'.
        ^ctx
    ]
    beforeDraftActivate: ctx [
        ApplicationLog error: 'abgelehnt'.
        self error: 'Stopp'
    ]
    action_starten: ctx [
        ApplicationLog info: 'Aktion'.
        ctx patch: PjlJsonObject basicNew initialize.
        ctx patch at: 'status' put: 'x'.
        ^ctx
    ]
]
"#,
        )
        .unwrap();
        let hooks = SmalltalkHooks::load(dir.path()).unwrap();
        assert_eq!(hooks.status()["errors"], serde_json::json!({}));
        let buffer = LogBuffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut payload = serde_json::json!({"name": "a\nb"});
            hooks.before("Log", "create", &mut payload).unwrap();
            // Protokollieren veraendert die Daten nicht.
            assert_eq!(payload, serde_json::json!({"name": "a\nb"}));
            // Eintraege vor einem Abbruch bleiben erhalten.
            hooks
                .before("Log", "draft_activate", &mut payload)
                .unwrap_err();
            hooks
                .action("Log", "starten", serde_json::json!({}))
                .unwrap();
        });
        let log = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<_> = log
            .lines()
            .filter_map(|line| line.trim().split_once(" smalltalk_hooks::script: "))
            .collect();
        assert_eq!(
            lines,
            [
                ("INFO", "Log.beforeCreate: Größe a\\nb"),
                ("WARN", "Log.beforeCreate: 9.5"),
                ("INFO", "Log.beforeCreate: null"),
                ("INFO", r#"Log.beforeCreate: {"name":"a\nb"}"#),
                ("INFO", "Log.beforeCreate: <nicht darstellbares Objekt>"),
                ("INFO", "Log.beforeCreate: eins"),
                ("INFO", "Log.beforeCreate: zwei"),
                ("ERROR", "Log.beforeDraftActivate: abgelehnt"),
                ("INFO", "Log.action_starten: Aktion"),
            ]
        );
        assert!(LOG_SOURCE.with(|source| source.borrow().is_empty()));
    }

    #[test]
    fn missing_script_is_no_hook() {
        let dir = tempfile::tempdir().unwrap();
        let hooks = SmalltalkHooks::load(dir.path()).unwrap();
        let mut payload = serde_json::json!({"a": 1});
        hooks.before("Other", "create", &mut payload).unwrap();
        assert_eq!(payload, serde_json::json!({"a": 1}));
    }

    #[test]
    fn watcher_ignores_read_and_access_events() {
        assert!(!script_change(&EventKind::Access(
            notify::event::AccessKind::Open(notify::event::AccessMode::Read)
        )));
        assert!(script_change(&EventKind::Modify(
            notify::event::ModifyKind::Data(notify::event::DataChange::Any)
        )));
    }

    #[test]
    fn poc_crm_scripts_load_without_errors() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../poc-crm/scripts");
        let hooks = SmalltalkHooks::load(dir).unwrap();
        assert_eq!(hooks.status()["errors"], serde_json::json!({}));
        assert!(hooks.has_script("Account"));
    }

    // Eigene Regeln statt des Demo-Skripts, damit Aenderungen dort den Test nicht brechen.
    #[test]
    fn account_rules_change_payload_and_validate_draft() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Account.st"),
            r#"
PjlEntity subclass: Account [
    beforeCreate: ctx [
        ctx payload at: 'name' put: 'Firmenname'.
        ^ctx
    ]

    beforeDraftActivate: ctx [
        | draft |
        draft := ctx current at: 'draft'.
        (draft at: 'city') = 'Hannover'
            ifFalse: [self error: 'Stadt ist nicht Hannover'].
        ^ctx
    ]
]
"#,
        )
        .unwrap();
        let hooks = SmalltalkHooks::load(dir.path()).unwrap();

        let mut payload = serde_json::json!({"name": "Alt"});
        hooks.before("Account", "create", &mut payload).unwrap();
        assert_eq!(payload["name"], "Firmenname");

        // Die Regel greift erst bei der Aktivierung, Prepare bleibt frei.
        let draft = serde_json::json!({"city": "Berlin"});
        let current = serde_json::json!({"draft": draft});
        let mut payload = serde_json::json!({});
        hooks
            .before_operation(
                "Account",
                "draft_prepare",
                &mut payload,
                None,
                Some(&current),
            )
            .unwrap();
        let activation_error = hooks
            .before_operation(
                "Account",
                "draft_activate",
                &mut payload,
                None,
                Some(&current),
            )
            .unwrap_err();
        assert!(
            activation_error
                .to_string()
                .contains("Stadt ist nicht Hannover")
        );

        let draft = serde_json::json!({"city": "Hannover"});
        let current = serde_json::json!({"draft": draft});
        hooks
            .before_operation(
                "Account",
                "draft_activate",
                &mut payload,
                None,
                Some(&current),
            )
            .unwrap();
    }

    const SELF_SCRIPT: &str = r#"
PjlEntity subclass: Offer [
    region [ ^'Region ', (self at: 'region') ]
    beforeCreate: ctx [ self title = nil ifTrue: [self title: 'Neu'] ]
    beforePatch: ctx [
        (self hasChanged: 'city') ifTrue: [self at: 'region' put: self city, '/', self title]
    ]
    beforeDraftActivate: ctx [
        self city = 'Köln' ifTrue: [self error: 'Köln geht nicht'].
        self title = 'fertig' ifFalse: [self title: self title, '!']
    ]
    beforeDelete: ctx [ self error: 'Gesperrt: ', self title ]
    beforeDraftEdit: ctx [ self title: 'x' ]
    afterRead: ctx [ self city: '***' ]
    Offer class >> beforeRead: ctx [ ctx query at: 'top' put: 5 ]
    action_close: ctx [ self title: self title, ' zu' ]
    action_nothing: ctx [ ]
]
"#;

    fn self_hooks(script: &str) -> (tempfile::TempDir, SmalltalkHooks) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Offer.st"), script).unwrap();
        let hooks = SmalltalkHooks::load(dir.path()).unwrap();
        let fields = ["ID", "title", "city", "region", "size"].map(String::from);
        hooks
            .set_fields(BTreeMap::from([("Offer".to_string(), fields.to_vec())]))
            .unwrap();
        assert_eq!(hooks.status()["errors"], serde_json::json!({}));
        (dir, hooks)
    }

    #[test]
    fn self_is_the_record() {
        let (_dir, hooks) = self_hooks(SELF_SCRIPT);
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();

        let mut payload = json("{}");
        hooks.before("Offer", "create", &mut payload).unwrap();
        assert_eq!(payload, json(r#"{"title":"Neu"}"#));

        // Patch: neue Werte vor gespeicherten, und zwar aus der adressierten Variante.
        let current = json(
            r#"{"active":{"title":"aktiv","city":"A"},"draft":{"title":"Entwurf","city":"B"}}"#,
        );
        let draft_key = json(r#"{"ID":"1","IsActiveEntity":false}"#);
        let mut payload = json(r#"{"city":"Ulm"}"#);
        let run = |op: &str, key: &serde_json::Value, payload: &mut serde_json::Value| {
            hooks.before_operation("Offer", op, payload, Some(key.clone()), Some(&current))
        };
        assert_eq!(run("patch", &draft_key, &mut payload).unwrap(), None);
        assert_eq!(payload, json(r#"{"city":"Ulm","region":"Ulm/Entwurf"}"#));

        // Aktivieren: Aenderungen kommen getrennt vom Schluessel-Payload zurueck.
        let mut payload = draft_key.clone();
        let patch = run("draft_activate", &draft_key, &mut payload).unwrap();
        assert_eq!(patch, Some(json(r#"{"title":"Entwurf!"}"#)));
        assert_eq!(payload, draft_key);

        let active_key = json(r#"{"ID":"1","IsActiveEntity":true}"#);
        let error = run("delete", &active_key, &mut active_key.clone()).unwrap_err();
        assert!(error.to_string().contains("Gesperrt: aktiv"), "{error}");
        let error = run("draft_edit", &active_key, &mut active_key.clone()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("kann hier nicht geaendert werden: title"),
            "{error}"
        );

        let patch = hooks
            .action("Offer", "close", json(r#"{"title":"A"}"#))
            .unwrap();
        assert_eq!(patch, json(r#"{"title":"A zu"}"#));
        assert_eq!(
            hooks.action("Offer", "nothing", json("{}")).unwrap(),
            json("{}")
        );
    }

    #[test]
    fn self_is_each_record_when_reading() {
        let (_dir, hooks) = self_hooks(SELF_SCRIPT);
        let mut query = serde_json::json!({"top": 1});
        hooks.before_read("Offer", None, &mut query).unwrap();
        assert_eq!(query["top"], 5);

        let mut list = serde_json::json!([{"ID": "1", "city": "A"}, {"ID": "2", "city": "B"}]);
        hooks
            .after_read("Offer", "list", None, None, &mut list)
            .unwrap();
        assert_eq!(
            list,
            serde_json::json!([{"ID": "1", "city": "***"}, {"ID": "2", "city": "***"}])
        );
        let mut empty = serde_json::json!([]);
        hooks
            .after_read("Offer", "list", None, None, &mut empty)
            .unwrap();
        assert_eq!(empty, serde_json::json!([]));

        // Einzelne Property: Nur die gelesene wird ersetzt.
        let key = serde_json::json!({"ID": "1", "IsActiveEntity": true});
        for (property, expected) in [("city", "***"), ("title", "B")] {
            let mut value = serde_json::json!("B");
            hooks
                .after_read(
                    "Offer",
                    "property",
                    Some(key.clone()),
                    Some(property),
                    &mut value,
                )
                .unwrap();
            assert_eq!(value, expected);
        }
    }

    #[test]
    fn list_hook_can_remove_records_and_old_before_read_still_works() {
        let (_dir, hooks) = self_hooks(
            r#"
PjlEntity subclass: Offer [
    Offer class >> afterReadList: ctx [
        ctx payload: (ctx payload select: [:satz | (satz at: 'city') = 'A'])
    ]
    beforeRead: ctx [ ctx query at: 'top' put: 7. ^ctx ]
]
"#,
        );
        let mut list = serde_json::json!([{"city": "A"}, {"city": "B"}]);
        hooks
            .after_read("Offer", "list", None, None, &mut list)
            .unwrap();
        assert_eq!(list, serde_json::json!([{"city": "A"}]));
        let mut query = serde_json::json!({});
        hooks.before_read("Offer", None, &mut query).unwrap();
        assert_eq!(query["top"], 7);
    }

    #[test]
    fn accessors_respect_script_and_object_methods() {
        let (_dir, hooks) = self_hooks(
            r#"
PjlEntity subclass: Offer [
    region [ ^'eigene' ]
    beforeCreate: ctx [
        self title: self region.
        self city: (self at: 'size')
    ]
]
"#,
        );
        let mut payload = serde_json::json!({"region": "Nord", "size": 3});
        hooks.before("Offer", "create", &mut payload).unwrap();
        assert_eq!(payload["title"], "eigene");
        assert_eq!(payload["city"], 3);
    }

    #[test]
    fn misnamed_scripts_are_reported() {
        let load = |name: &str| {
            let dir = tempfile::tempdir().unwrap();
            let source = format!("PjlEntity subclass: {name} [ beforeCreate: ctx [ ] ]");
            fs::write(dir.path().join(format!("{name}.st")), source).unwrap();
            let hooks = SmalltalkHooks::load(dir.path()).unwrap();
            let fields = ["Offer", "Point", "DataSet"].map(|name| (name.to_string(), vec![]));
            let result = hooks.set_fields(BTreeMap::from(fields));
            (result.map_err(|e| e.to_string()), hooks.status())
        };
        let (result, status) = load("OfferSet");
        assert!(result.unwrap_err().contains("bitte in Offer umbenennen"));
        assert!(status["errors"]["OfferSet.st"].is_string());
        let (result, _) = load("Point");
        assert!(
            result
                .unwrap_err()
                .contains("Klasse der Smalltalk-Umgebung")
        );
        // Eine Entitaet darf selbst auf Set enden, Hilfsklassen heissen beliebig.
        for name in ["Offer", "DataSet", "HelperSet"] {
            assert_eq!(load(name).0, Ok(()), "{name}");
        }
    }

    #[test]
    fn only_defined_events_are_called() {
        let dir = tempfile::tempdir().unwrap();
        for (file, source) in [
            (
                "00_Base.st",
                "PjlEntity subclass: Base [ beforePatch: ctx [ self at: 'by' put: 'Base' ] ]",
            ),
            ("Child.st", "Base subclass: Child [ afterRead: ctx [ ] ]"),
            ("Plain.st", "PjlEntity subclass: Plain [ helper [ ^1 ] ]"),
            (
                "Lists.st",
                "PjlEntity subclass: Lists [ Lists class >> afterReadList: ctx [ ctx payload: #() ] ]",
            ),
        ] {
            fs::write(dir.path().join(file), source).unwrap();
        }
        let hooks = SmalltalkHooks::load(dir.path()).unwrap();
        assert_eq!(hooks.status()["errors"], serde_json::json!({}));
        let handlers = hooks.inner.handlers.read().unwrap().clone();
        let own = |entity: &str| handlers[entity].iter().cloned().collect::<Vec<_>>();
        assert_eq!(own("Child"), ["afterRead:", "beforePatch:"]);
        assert_eq!(own("Plain"), Vec::<String>::new());
        assert_eq!(own("Lists"), ["class afterReadList:"]);

        // Geerbte Methoden wirken weiter, ebenso die Klassenseite bei Listen.
        let mut payload = serde_json::json!({});
        hooks.before("Child", "patch", &mut payload).unwrap();
        assert_eq!(payload["by"], "Base");
        let mut list = serde_json::json!([{"ID": "1"}]);
        hooks
            .after_read("Lists", "list", None, None, &mut list)
            .unwrap();
        assert_eq!(list, serde_json::json!([]));
    }

    #[test]
    fn nil_checks_work_in_scripts() {
        let (_dir, hooks) = self_hooks(
            "PjlEntity subclass: Offer [ beforeCreate: ctx [
                self title isNil ifTrue: [self title: 'Neu'].
                self city ifNotNil: [:city | self at: 'region' put: city] ] ]",
        );
        let mut payload = serde_json::json!({"city": "Ulm"});
        hooks.before("Offer", "create", &mut payload).unwrap();
        assert_eq!(payload["title"], "Neu");
        assert_eq!(payload["region"], "Ulm");
    }

    #[test]
    fn endless_scripts_are_stopped() {
        let (_dir, hooks) = self_hooks(
            "PjlEntity subclass: Offer [
                down: n [ ^self down: n + 1 ]
                deep: n [ n = 0 ifTrue: [^'unten']. ^self deep: n - 1 ]
                beforeCreate: ctx [ self title: (self deep: 300) ]
                beforePatch: ctx [ self down: 1 ]
                beforeDelete: ctx [ [true] whileTrue: [] ] ]",
        );
        let mut payload = serde_json::json!({});
        hooks.before("Offer", "create", &mut payload).unwrap();
        assert_eq!(payload["title"], "unten");
        let error = hooks.before("Offer", "patch", &mut payload).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Offer.beforePatch:: Skript abgebrochen, zu viele verschachtelte Aufrufe (endlose Rekursion?)"
        );
        // Kleine Grenze, damit der Test im Debug-Build nicht Sekunden dauert.
        let interpreter = build_interpreter().unwrap();
        let limits = ExecutionLimits {
            max_instructions: Some(1_000),
            max_call_depth: None,
        };
        let error = interpreter
            .eval_with_limits("[true] whileTrue: []", limits)
            .unwrap_err();
        assert!(limit_message(&error).unwrap().contains("Endlosschleife"));
    }

    #[test]
    fn urls_are_parsed_changed_and_built() {
        let interpreter = build_interpreter().unwrap();
        interpreter.load_source(BRIDGE_SOURCE).unwrap();
        let eval = |url: &str, expression: &str| {
            let source = format!("| u | u := PjlUrl parse: '{url}'. {expression}");
            smalltalk_value_to_json(&interpreter.eval(&source).unwrap()).unwrap()
        };
        let url = "https://www.Example.com:8443/a%20b/M%C3%BCller?v=x%26y&t=3+4&leer&v=2#Teil%201";
        for (expression, expected) in [
            ("^u scheme", serde_json::json!("https")),
            ("^u host", serde_json::json!("www.example.com")),
            ("^u port", serde_json::json!(8443)),
            ("^u path", serde_json::json!(["a b", "Müller"])),
            (
                "^u parameterNames",
                serde_json::json!(["v", "t", "leer", "v"]),
            ),
            ("^u parameter: 'v'", serde_json::json!("x&y")),
            ("^u parameter: 't'", serde_json::json!("3 4")),
            ("^u parameter: 'leer'", serde_json::json!("")),
            ("^u parameter: 'x'", serde_json::json!(null)),
            ("^u fragment", serde_json::json!("Teil 1")),
            (
                "| n | n := ''. u parametersDo: [:k :w | n := n, k, '=', w, ';']. ^n",
                serde_json::json!("v=x&y;t=3 4;leer=;v=2;"),
            ),
            (
                "u removeParameter: 'leer'; parameter: 'v' put: 'ä/b'; parameter: 'n' put: 7.
                 u path: #('x y'); fragment: nil. ^u asString",
                serde_json::json!("https://www.example.com:8443/x%20y?v=%C3%A4%2Fb&t=3+4&n=7"),
            ),
        ] {
            // Temporaere Variablen stehen in Smalltalk am Anfang.
            let (declared, expression) = match expression.strip_prefix("| n | ") {
                Some(rest) => ("| u n | u := PjlUrl parse: ", rest),
                None => ("| u | u := PjlUrl parse: ", expression),
            };
            let source = format!("{declared}'{url}'. {expression}");
            let value = interpreter.eval(&source).unwrap();
            assert_eq!(
                smalltalk_value_to_json(&value).unwrap(),
                expected,
                "{expression}"
            );
        }
        // Unveraendert zusammengesetzt bleibt die Adresse gleich.
        for url in [
            "https://example.com/",
            "https://example.com/a/b/",
            "https://example.com/a?b=1#c",
        ] {
            assert_eq!(eval(url, "^u asString"), url);
        }
        assert_eq!(eval("https://example.com", "^u path size"), 0);
        assert_eq!(
            eval("https://user:geheim@example.com/a", "^u asString"),
            "https://example.com/a"
        );
        for invalid in ["", "kein link", "/pfad", "mailto:a@example.com"] {
            assert_eq!(eval(invalid, "^u isNil"), true, "{invalid}");
        }
        let emoji = "https://example.com/%F0%9F%98%80";
        assert_eq!(eval(emoji, "^u path"), serde_json::json!(["😀"]));
        assert_eq!(eval(emoji, "^u asString"), emoji);
    }

    #[test]
    fn json_objects_and_records_without_a_store() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Log.st"),
            r#"
PjlEntity subclass: Log [
    beforeCreate: ctx [
        | json |
        json := PjlJsonObject basicNew.
        (json includesKey: 'a') ifTrue: [self error: 'nicht leer'].
        json at: 'a' put: 1; at: #b put: 2.5; at: 'a' put: 3.
        self name: (Other new title: 'neu'; yourself) title.
        self data: json.
        self count: json count + json keys size
    ]
    beforePatch: ctx [ Other all ]
]
"#,
        )
        .unwrap();
        let hooks = SmalltalkHooks::load(dir.path()).unwrap();
        let fields = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        hooks
            .set_fields(BTreeMap::from([
                ("Log".into(), fields(&["name", "data"])),
                ("Other".into(), fields(&["title"])),
                // Name einer Klasse der Umgebung: ohne Skript kein Fehler.
                ("Point".into(), fields(&["x"])),
            ]))
            .unwrap();
        assert_eq!(hooks.status()["errors"], serde_json::json!({}));
        let mut payload = serde_json::json!({"count": null, "list": [1, {"x": -1.5}]});
        let error = hooks.before("Log", "create", &mut payload).unwrap_err();
        assert!(error.to_string().contains("count:"), "{error}");
        let error = hooks.before("Log", "patch", &mut payload).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Hier ist kein Datenzugriff moeglich"),
            "{error}"
        );

        hooks
            .inner
            .fields
            .write()
            .unwrap()
            .get_mut("Log")
            .unwrap()
            .push("count".into());
        hooks.reload().unwrap();
        hooks.before("Log", "create", &mut payload).unwrap();
        assert_eq!(
            payload,
            serde_json::json!({
                "count": 4, "list": [1, {"x": -1.5}], "name": "neu", "data": {"a": 3, "b": 2.5}
            })
        );
    }
}
