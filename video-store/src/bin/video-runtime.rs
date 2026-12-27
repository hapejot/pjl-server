//! Laufzeitserver fuer die Video-Datenbank: `pjl-runtime` plus die Trefferzahlen der
//! Tag-Suche. Alles andere liefert der fiori-server aus dem Modell.

use fiori_server::config::{ServerConfig, ServerMode};
use fiori_server::server;
use tracing::{error, info};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};
use video_store::tags::VideoTagFacets;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    tracing_subscriber::registry()
        .with(fmt::layer())
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(fiori_server::status::log_layer())
        .init();

    let config = ServerConfig::parse(ServerMode::Runtime);
    let extensions: fiori_server::extension::Extensions =
        vec![std::sync::Arc::new(VideoTagFacets::new())];
    match server::run_with(config, extensions).await {
        Ok(()) => {
            info!("runtime finished");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            error!("runtime shutdown with error: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
