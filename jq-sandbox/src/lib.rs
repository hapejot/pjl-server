//! Fuehrt JQ-Skripte in einem abgeschotteten Kindprozess aus.
//!
//! Die Skripte kommen von Benutzern. Damit sie den Server weder ausspaehen noch
//! blockieren, startet er sein eigenes Binary ein zweites Mal ([`run_if_child`]):
//!
//! * leere Umgebung, `env` und `$ENV` gibt es im Skript nicht,
//! * `import` und `include` sind gesperrt, es werden keine Dateien gelesen,
//! * nach Ablauf der Zeit wird der Prozess beendet,
//! * Stapelueberlauf, Speichermangel und `halt` treffen nur den Kindprozess.
//!
//! Auch das Pruefen eines Skripts laeuft im Kindprozess: Schon ein tief
//! verschachteltes Skript kann den Parser zum Absturz bringen.

mod child;

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

pub use child::run_if_child;

/// Erstes Argument, an dem das Binary den Kindprozess erkennt.
const CHILD_ARG: &str = "__jq-sandbox";

/// Grenzen fuer einen Lauf.
#[derive(Debug, Clone)]
pub struct Limits {
    pub time: Duration,
    /// Adressraum des Kindprozesses in Byte. Wirkt nur unter Unix; unter Windows
    /// begrenzt allein die Laufzeit den Verbrauch.
    pub memory: u64,
    /// Groesse des Ergebnisses als JSON-Text in Byte.
    pub output: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(30),
            memory: 1024 * 1024 * 1024,
            output: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum JqError {
    /// Das Skript ist nicht lesbar oder benutzt etwas Unbekanntes bzw. Gesperrtes.
    #[error("JQ-Skript fehlerhaft:\n{0}")]
    Compile(String),
    /// Fehler waehrend der Ausfuehrung, auch aus `error(...)`.
    #[error("JQ-Skript abgebrochen: {0}")]
    Script(String),
    #[error("Eingabe ist kein gueltiges JSON: {0}")]
    Input(String),
    #[error("JQ-Skript liefert kein gueltiges JSON: {0}")]
    Output(String),
    #[error("Ergebnis des JQ-Skripts ist zu gross (mehr als {0} Byte)")]
    TooLarge(usize),
    #[error("JQ-Skript nach {0:?} abgebrochen, Zeitlimit ueberschritten")]
    Timeout(Duration),
    #[error("JQ-Skript abgestuerzt (zu viel Speicher oder zu tiefe Rekursion)")]
    Crashed,
    #[error("JQ-Prozess nicht ausfuehrbar: {0}")]
    Process(#[from] std::io::Error),
}

/// Startet Kindprozesse. `program` muss am Anfang von `main` [`run_if_child`] aufrufen.
#[derive(Debug, Clone)]
pub struct Sandbox {
    program: PathBuf,
    limits: Limits,
}

impl Sandbox {
    pub fn new(program: impl Into<PathBuf>, limits: Limits) -> Self {
        Self {
            program: program.into(),
            limits,
        }
    }

    /// Kindprozess ist das laufende Programm selbst.
    pub fn current_exe(limits: Limits) -> std::io::Result<Self> {
        Ok(Self::new(std::env::current_exe()?, limits))
    }

    /// Prueft nur, ob das Skript lesbar ist.
    pub async fn check(&self, script: &str) -> Result<(), JqError> {
        self.spawn(script, None).await.map(|_| ())
    }

    /// Fuehrt das Skript auf dem JSON-Text `input` aus und liefert alle Ausgaben.
    pub async fn run(&self, script: &str, input: &[u8]) -> Result<Vec<Value>, JqError> {
        let output = self.spawn(script, Some(input)).await?;
        serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<Result<_, _>>()
            .map_err(|e| JqError::Output(e.to_string()))
    }

    async fn spawn(&self, script: &str, input: Option<&[u8]>) -> Result<Vec<u8>, JqError> {
        let Limits {
            time,
            memory,
            output,
        } = self.limits;
        let mut child = Command::new(&self.program)
            .arg(CHILD_ARG)
            .arg(time.as_millis().to_string())
            .arg(memory.to_string())
            .arg(output.to_string())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().expect("stdin ist eine Pipe");
        let stdout = child.stdout.take().expect("stdout ist eine Pipe");

        let talk = async {
            let mut request = vec![if input.is_some() {
                child::MODE_RUN
            } else {
                child::MODE_CHECK
            }];
            request.extend((script.len() as u64).to_le_bytes());
            request.extend(script.as_bytes());
            // Stirbt der Kindprozess vorher, schlaegt das Schreiben fehl. Was passiert
            // ist, sagen dann Antwort und Exit-Code.
            if stdin.write_all(&request).await.is_ok()
                && let Some(input) = input
            {
                let _ = stdin.write_all(input).await;
            }
            drop(stdin);

            let mut response = Vec::new();
            // Der Kindprozess haelt die Grenze selbst ein, das hier ist die zweite Sicherung.
            stdout
                .take(output as u64 + 64 * 1024)
                .read_to_end(&mut response)
                .await?;
            Ok::<_, std::io::Error>((response, child.wait().await?))
        };
        let (mut response, status) = tokio::time::timeout(time, talk)
            .await
            .map_err(|_| JqError::Timeout(time))??;

        if !status.success() || response.is_empty() {
            return Err(JqError::Crashed);
        }
        let body = response.split_off(1);
        let message = || String::from_utf8_lossy(&body).into_owned();
        match response[0] {
            child::OK => Ok(body),
            child::ERR_COMPILE => Err(JqError::Compile(message())),
            child::ERR_SCRIPT => Err(JqError::Script(message())),
            child::ERR_INPUT => Err(JqError::Input(message())),
            child::ERR_TOO_LARGE => Err(JqError::TooLarge(output)),
            _ => Err(JqError::Crashed),
        }
    }
}
