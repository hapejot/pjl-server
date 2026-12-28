//! Laufzeitkonfiguration der beiden Server.
//!
//! Der Laufzeitserver (`pjl-runtime`, optional `--designer`) nutzt denselben
//! Code; sie unterscheiden sich ausschliesslich ueber [`ServerMode`] und die
//! daraus abgeleiteten Defaults. Alles ist per CLI-Flag oder Umgebungsvariable
//! ueberschreibbar - vorher waren Port, Datenverzeichnis, Schemadatei und
//! Web-Root hart verdrahtet, was insbesondere im Container nicht funktioniert
//! hat (`ENV PORT=8080` wurde ignoriert).

use std::net::IpAddr;
use std::path::PathBuf;

use clap::Parser;

/// Betriebsart. Es gibt nur den Laufzeitserver; der Designer ist ein Flag
/// (`--designer`), das dieselbe Laufzeit auf `ddic.json` schreibend betreibt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerMode {
    Runtime,
}

impl ServerMode {
    /// Prozessname fuer Logs und Status.
    pub fn label(self) -> &'static str {
        match self {
            ServerMode::Runtime => "runtime",
        }
    }

    /// `(Port, Datenverzeichnis)` fuer den Laufzeitserver.
    fn defaults(self) -> (u16, &'static str) {
        match self {
            ServerMode::Runtime => (3034, "rel-data"),
        }
    }
}

/// Rohe Kommandozeile. Alle Werte sind optional, damit modusabhaengige
/// Defaults erst in [`Cli::into_config`] greifen koennen - clap kann nur
/// statische Defaults.
#[derive(Debug, Parser)]
#[command(about, long_about = None)]
pub struct Cli {
    /// TCP-Port des HTTP-Servers.
    #[arg(long, env = "PORT")]
    pub port: Option<u16>,

    /// Interface, auf dem gelauscht wird.
    #[arg(long, env = "BIND", default_value = "0.0.0.0")]
    pub bind: IpAddr,

    /// Verzeichnis der SQLite-Datenbank (`<dir>/data.sqlite`).
    #[arg(long, env = "DATA_DIR")]
    pub data_dir: Option<PathBuf>,

    /// Optionales Verzeichnis mit zusaetzlichen oder ueberschreibenden Web-Assets.
    #[arg(long, env = "WEB_ROOT")]
    pub web_root: Option<PathBuf>,

    /// Optionales Overlay zur `ddic.json` (nur Laufzeit). Ergaenzt oder
    /// ueberschreibt Eigenschaften einzelner Entitaeten, siehe `overlay.rs`.
    #[arg(long, env = "DDIC_OVERLAY")]
    pub ddic_overlay: Option<PathBuf>,

    /// Vorgegebenes Speicher-Schema (JSON). Ohne Angabe wird das Schema aus
    /// dem Dictionary abgeleitet, inklusive Migration neuer Tabellen.
    #[arg(long, env = "SCHEMA")]
    pub schema: Option<PathBuf>,

    /// Designer-Modus: pflegt `ddic.json` ueber die Metamodell-Oberflaeche.
    /// Ohne Skripte und ohne Datenbank; jede Aenderung wird sofort geschrieben.
    #[arg(long, env = "DESIGNER", value_parser = clap::builder::BoolishValueParser::new())]
    pub designer: bool,

    /// Header, den ein vorgeschalteter Auth-Proxy (z. B. oauth2-proxy) mit dem
    /// angemeldeten Benutzer setzt. Der Proxy muss diesen Header von Clients
    /// entfernen bzw. ueberschreiben, sonst kann ihn jeder selbst setzen.
    #[arg(long, env = "AUTH_USER_HEADER", default_value = "X-Forwarded-User")]
    pub auth_user_header: String,

    /// Ohne Benutzer-Header antwortet der Server mit 401. Standard: aus, damit
    /// Entwicklung ohne Proxy moeglich bleibt.
    #[arg(long, env = "AUTH_REQUIRED")]
    pub auth_required: bool,

    /// JSON-Import ueber die Systementitaet `JsonImport`. Standard: aus, denn ohne `ROLES`
    /// kann jeder Benutzer Skripte aendern und Daten importieren. Nicht im Designer.
    #[arg(long, env = "JSON_IMPORT", value_parser = clap::builder::BoolishValueParser::new())]
    pub json_import: bool,

    /// Rollen und Rechte (`docs/konzept-rollen-de.md`). Standard: aus. Braucht
    /// `ADMIN_USERS`. Nicht im Designer.
    #[arg(long, env = "ROLES", value_parser = clap::builder::BoolishValueParser::new())]
    pub roles: bool,

    /// Benutzernamen, die immer Administrator sind, mehrere mit Komma getrennt. Wirkt nur
    /// mit `ROLES`.
    #[arg(long, env = "ADMIN_USERS", value_delimiter = ',')]
    pub admin_users: Vec<String>,

    /// PostgreSQL-Verbindung fuer den Store (`postgres://user:pw@host/db`).
    /// Ohne Angabe laeuft der SQLite-Store in `DATA_DIR`.
    #[arg(long, env = "STORE_PG_URL")]
    pub store_pg_url: Option<String>,

    /// Port der 3270-Terminal-Schnittstelle (Statusansichten). Ohne Angabe aus.
    #[arg(long, env = "TERM3270_PORT")]
    pub term3270_port: Option<u16>,

    /// Interface der 3270-Schnittstelle. Im Container `0.0.0.0` setzen und
    /// den Zugriff ueber das Port-Mapping steuern.
    #[arg(long, env = "TERM3270_BIND", default_value = "127.0.0.1")]
    pub term3270_bind: IpAddr,

    /// Zieldienste der Weiterleitungen aus der `ddic.json`: `name=http://host/pfad`,
    /// mehrere mit Komma getrennt.
    #[arg(long = "proxy-upstream", env = "PROXY_UPSTREAMS", value_delimiter = ',',
          value_parser = crate::proxy::parse_upstream)]
    pub proxy_upstreams: Vec<(String, reqwest::Url)>,

    /// Optionale Quelle zusaetzlicher oder ueberschreibender Web-Assets:
    /// `file://<pfad>` oder `zip://<pfad>`. Die Standardressourcen sind eingebettet.
    #[arg(long, env = "FIORI_ROOT")]
    pub fiori_root: Option<String>,

    /// Quelle fuer Modell, Skripte und Extensions: `file://<pfad>` oder `zip://<pfad>`.
    /// Layout: `ddic.json`, `packages/`, `scripts/`, `ext/` im Wurzelverzeichnis.
    /// `DDIC_OVERLAY` ist relativ zur Wurzel. Der Designer benoetigt ein Verzeichnis.
    #[arg(long, env = "MODEL_ROOT")]
    pub model_root: String,
}

impl Cli {
    pub fn into_config(self, mode: ServerMode) -> ServerConfig {
        let (default_port, default_data_dir) = mode.defaults();
        // Overlay gilt nur fuer die Laufzeit; der Designer schreibt die Datei selbst.
        let ddic_overlay = if self.designer {
            None
        } else {
            self.ddic_overlay
        };
        ServerConfig {
            mode,
            port: self.port.unwrap_or(default_port),
            bind: self.bind,
            data_dir: self.data_dir.unwrap_or_else(|| default_data_dir.into()),
            web_root: self.web_root,
            ddic_overlay,
            schema: self.schema,
            designer: self.designer,
            auth_user_header: self.auth_user_header,
            auth_required: self.auth_required,
            json_import: self.json_import && !self.designer,
            roles: self.roles && !self.designer,
            admin_users: self
                .admin_users
                .iter()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect(),
            store_pg_url: self.store_pg_url,
            term3270_port: self.term3270_port,
            term3270_bind: self.term3270_bind,
            proxy_upstreams: self.proxy_upstreams.into_iter().collect(),
            fiori_root: self.fiori_root,
            model_root: Some(self.model_root),
        }
    }
}

/// Aufgeloeste Konfiguration; ab hier gibt es keine Optionen mehr, die der
/// Server erst noch interpretieren muesste.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub mode: ServerMode,
    pub port: u16,
    pub bind: IpAddr,
    pub data_dir: PathBuf,
    pub web_root: Option<PathBuf>,
    /// Overlay zur `ddic.json`; nur im Laufzeitmodus wirksam.
    pub ddic_overlay: Option<PathBuf>,
    pub schema: Option<PathBuf>,
    /// Designer-Modus (siehe `Cli::designer`).
    pub designer: bool,
    pub auth_user_header: String,
    pub auth_required: bool,
    /// JSON-Import eingeschaltet (siehe `Cli::json_import`).
    pub json_import: bool,
    /// Rollen eingeschaltet (siehe `Cli::roles`).
    pub roles: bool,
    /// Benutzer, die immer Administrator sind.
    pub admin_users: Vec<String>,
    /// Ziel-Datenbank des Stores. `None`: SQLite in `data_dir`.
    pub store_pg_url: Option<String>,
    /// 3270-Schnittstelle nur aktiv, wenn gesetzt.
    pub term3270_port: Option<u16>,
    pub term3270_bind: IpAddr,
    /// Zieldienste der Weiterleitungen, siehe `proxy.rs`.
    pub proxy_upstreams: crate::proxy::Upstreams,
    /// Optionale Quelle zusaetzlicher Web-Assets (`file://` oder `zip://`).
    pub fiori_root: Option<String>,
    /// Quelle fuer Modell, Skripte und Extensions; muss beim Serverstart gesetzt sein.
    pub model_root: Option<String>,
}

impl ServerConfig {
    /// Konfiguration fuer das angegebene Binary aus der Kommandozeile lesen.
    pub fn parse(mode: ServerMode) -> Self {
        Cli::parse().into_config(mode)
    }

    /// Reine Defaults, ohne Kommandozeile und ohne Umgebung.
    ///
    /// Fuer Tests und eingebettete Verwendung; die Modellquelle muss der
    /// Aufrufer vor dem Serverstart setzen.
    pub fn defaults(mode: ServerMode) -> Self {
        let (port, data_dir) = mode.defaults();
        Self {
            mode,
            port,
            bind: IpAddr::from([0, 0, 0, 0]),
            data_dir: data_dir.into(),
            web_root: None,
            ddic_overlay: None,
            schema: None,
            designer: false,
            auth_user_header: "X-Forwarded-User".into(),
            auth_required: false,
            json_import: false,
            roles: false,
            admin_users: Vec::new(),
            store_pg_url: None,
            term3270_port: None,
            term3270_bind: IpAddr::from([127, 0, 0, 1]),
            proxy_upstreams: Default::default(),
            fiori_root: None,
            model_root: None,
        }
    }
}

#[cfg(test)]
mod tests;
