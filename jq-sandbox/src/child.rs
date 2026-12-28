//! Seite des Kindprozesses: liest Skript und Eingabe von stdin, schreibt ein
//! Kennzeichen und das Ergebnis (oder eine Meldung) nach stdout.

use std::io::{Read, Write};
use std::process::ExitCode;
use std::time::Duration;

use jaq_all::jaq_core::{self, Ctx, Vars, data::JustLut};
use jaq_all::json::{self, Val};
use jaq_all::load::FileReportsDisp;

pub(crate) const MODE_CHECK: u8 = b'c';
pub(crate) const MODE_RUN: u8 = b'r';

pub(crate) const OK: u8 = b'O';
pub(crate) const ERR_COMPILE: u8 = b'C';
pub(crate) const ERR_SCRIPT: u8 = b'S';
pub(crate) const ERR_INPUT: u8 = b'I';
pub(crate) const ERR_TOO_LARGE: u8 = b'L';

/// Fehlermeldungen koennen Daten enthalten und werden gekuerzt.
const MAX_MESSAGE: usize = 2000;
/// Fester Stapel, damit sich alle Plattformen gleich verhalten (Windows: sonst 1 MB).
const STACK: usize = 16 * 1024 * 1024;
/// So lange nach dem Zeitlimit beendet sich der Prozess selbst, falls der Server ihn
/// nicht mehr beenden kann (z. B. weil er selbst abgestuerzt ist).
const GRACE: Duration = Duration::from_secs(5);

type Failure = (u8, String);

/// Am Anfang von `main` aufrufen, vor Logging und Tokio. Liefert `Some`, wenn dieser
/// Prozess ein JQ-Kindprozess war; das Programm muss dann mit diesem Code enden.
pub fn run_if_child() -> Option<ExitCode> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(crate::CHILD_ARG) {
        return None;
    }
    let mut number = || args.next().and_then(|a| a.parse::<u64>().ok());
    let (Some(time), Some(memory), Some(output)) = (number(), number(), number()) else {
        return Some(ExitCode::FAILURE);
    };
    let done = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || serve(Duration::from_millis(time), memory, output as usize))
        .is_ok_and(|worker| matches!(worker.join(), Ok(Ok(()))));
    Some(if done {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn serve(time: Duration, memory: u64, max_output: usize) -> std::io::Result<()> {
    std::thread::Builder::new().spawn(move || {
        std::thread::sleep(time + GRACE);
        std::process::exit(1);
    })?;
    limit_memory(memory)?;

    let mut stdin = std::io::stdin().lock();
    let mut mode = [0u8; 1];
    let mut len = [0u8; 8];
    stdin.read_exact(&mut mode)?;
    stdin.read_exact(&mut len)?;
    let mut script = String::new();
    (&mut stdin)
        .take(u64::from_le_bytes(len))
        .read_to_string(&mut script)?;
    let mut input = Vec::new();
    stdin.read_to_end(&mut input)?;

    let input = (mode[0] == MODE_RUN).then_some(input);
    let (tag, body) = match execute(&script, input, max_output) {
        Ok(body) => (OK, body),
        Err((tag, message)) => (
            tag,
            message
                .chars()
                .take(MAX_MESSAGE)
                .collect::<String>()
                .into_bytes(),
        ),
    };
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&[tag])?;
    stdout.write_all(&body)?;
    stdout.flush()
}

#[cfg(unix)]
fn limit_memory(bytes: u64) -> std::io::Result<()> {
    rlimit::Resource::AS.set(bytes, bytes)
}

#[cfg(not(unix))]
fn limit_memory(_bytes: u64) -> std::io::Result<()> {
    Ok(())
}

/// Uebersetzt das Skript und fuehrt es aus, wenn es eine Eingabe gibt.
fn execute(script: &str, input: Option<Vec<u8>>, max_output: usize) -> Result<Vec<u8>, Failure> {
    // `env` gibt die Umgebung preis. `input` und `inputs` fehlen: Es gibt genau eine Eingabe.
    let functions = jaq_core::funs::<JustLut<Val>>()
        .chain(jaq_all::jaq_std::funs())
        .chain(json::funs())
        .filter(|(name, _, _)| *name != "env");
    // `compile_with` laedt keine Dateien, `import` und `include` sind damit Fehler.
    let filter =
        jaq_all::compile_with(script, jaq_all::defs(), functions, &[]).map_err(|reports| {
            let text: String = reports
                .iter()
                .map(|r| FileReportsDisp::new(r).to_string())
                .collect();
            (ERR_COMPILE, text.trim_end().to_string())
        })?;
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let value = json::read::parse_single(&input).map_err(|e| (ERR_INPUT, e.to_string()))?;
    drop(input);

    let mut output = Vec::new();
    let format = json::write::Pp::default();
    let context = Ctx::<JustLut<Val>>::new(&filter.lut, Vars::new([]));
    for result in filter.id.run((context, value)) {
        // Nicht `unwrap_valr`: das beendet bei `halt` den Prozess mit dem Code des Skripts.
        let value = result.map_err(|exception| {
            let message = match exception.get_err().map(|e| e.into_val()) {
                Ok(Val::TStr(text)) => String::from_utf8_lossy(&text).into_owned(),
                Ok(other) => other.to_string(),
                Err(_) => "halt ist nicht erlaubt".to_string(),
            };
            (ERR_SCRIPT, message)
        })?;
        json::write::write(&mut output, &format, 0, &value)
            .map_err(|e| (ERR_SCRIPT, e.to_string()))?;
        output.push(b'\n');
        if output.len() > max_output {
            return Err((ERR_TOO_LARGE, String::new()));
        }
    }
    Ok(output)
}
