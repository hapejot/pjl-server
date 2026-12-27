//! Primitives der Smalltalk-Klasse `PjlUrl`. Zerlegen und Zusammensetzen uebernimmt die
//! Bibliothek `url`; die Smalltalk-Seite sieht nur dekodierte Texte.

use std::error::Error;
use std::sync::{Arc, Mutex};

use percent_encoding::percent_decode_str;
use st::memory::{SmalltalkString, Value};
use url::Url;

type ResultValue = Result<Value, Box<dyn Error + Send + Sync>>;

pub(crate) fn base64(_: &Value, args: &[Value]) -> ResultValue {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let [Value::String(text)] = args else {
        return Err("PjlBase64 encode: Text erwartet".into());
    };
    string(&STANDARD.encode(text.to_rust_string()?))
}

/// `{scheme. host. port. path. parameters. fragment}` oder nil, wenn der Text keine
/// absolute URL mit Host ist. Benutzer und Kennwort werden verworfen.
pub(crate) fn parse(_: &Value, args: &[Value]) -> ResultValue {
    let text = match args {
        [Value::Nil] => return Ok(Value::Nil),
        [Value::String(text)] => text.to_rust_string()?,
        _ => return Err("PjlUrl parse: Text erwartet".into()),
    };
    let Ok(url) = Url::parse(text.trim()) else {
        return Ok(Value::Nil);
    };
    let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
        return Ok(Value::Nil);
    };
    let mut path = url
        .path_segments()
        .into_iter()
        .flatten()
        .map(decoded)
        .collect::<Result<Vec<_>, _>>()?;
    // Die Wurzel "/" besteht aus einem leeren Abschnitt.
    if url.path() == "/" {
        path.clear();
    }
    let parameters = url
        .query_pairs()
        .map(|(name, value)| Ok(array(vec![string(&name)?, string(&value)?])))
        .collect::<Result<Vec<_>, Box<dyn Error + Send + Sync>>>()?;
    Ok(array(vec![
        string(url.scheme())?,
        string(host)?,
        url.port()
            .map_or(Value::Nil, |port| Value::Integer(port.into())),
        array(path),
        array(parameters),
        url.fragment()
            .map(decoded)
            .transpose()?
            .unwrap_or(Value::Nil),
    ]))
}

/// Gegenstueck zu [`parse`].
pub(crate) fn build(_: &Value, args: &[Value]) -> ResultValue {
    let [Value::Array(parts)] = args else {
        return Err("PjlUrl: Teile erwartet".into());
    };
    let parts = items(parts)?;
    let [
        scheme,
        host,
        port,
        Value::Array(path),
        Value::Array(parameters),
        fragment,
    ] = parts.as_slice()
    else {
        return Err("PjlUrl: path und parameters muessen Arrays sein".into());
    };
    let mut url = Url::parse(&format!("{}://{}", text(scheme)?, text(host)?))
        .map_err(|error| format!("PjlUrl: {error}"))?;
    if let Value::Integer(port) = port {
        url.set_port(Some(u16::try_from(*port)?))
            .map_err(|()| "PjlUrl: Port nicht erlaubt")?;
    }
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| "PjlUrl: Pfad nicht erlaubt")?;
        segments.clear();
        for segment in items(path)? {
            segments.push(&text(&segment)?);
        }
    }
    let parameters = items(parameters)?;
    if !parameters.is_empty() {
        let mut query = url.query_pairs_mut();
        for parameter in &parameters {
            let Value::Array(pair) = parameter else {
                return Err("PjlUrl: Parameter muss aus Name und Wert bestehen".into());
            };
            let pair = items(pair)?;
            let [name, value] = pair.as_slice() else {
                return Err("PjlUrl: Parameter muss aus Name und Wert bestehen".into());
            };
            query.append_pair(&text(name)?, &text(value)?);
        }
    }
    if !matches!(fragment, Value::Nil) {
        url.set_fragment(Some(&text(fragment)?));
    }
    string(url.as_str())
}

fn decoded(part: &str) -> ResultValue {
    string(
        &percent_decode_str(part)
            .decode_utf8()
            .map_err(|_| "Die URL enthaelt ungueltig kodierte Zeichen")?,
    )
}

fn string(value: &str) -> ResultValue {
    Ok(Value::String(SmalltalkString::new(value)?))
}

fn array(items: Vec<Value>) -> Value {
    Value::Array(Arc::new(Mutex::new(items)))
}

fn items(array: &Mutex<Vec<Value>>) -> Result<Vec<Value>, String> {
    Ok(array.lock().map_err(|error| error.to_string())?.clone())
}

fn text(value: &Value) -> Result<String, String> {
    match value {
        Value::String(value) => value.to_rust_string(),
        Value::Integer(value) => Ok(value.to_string()),
        _ => Err("PjlUrl: Text oder ganze Zahl erwartet".into()),
    }
}
