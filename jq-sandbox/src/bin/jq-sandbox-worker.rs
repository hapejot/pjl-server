//! Nur der Kindprozess, ohne Server. Dient den Tests dieser Crate.

fn main() -> std::process::ExitCode {
    jq_sandbox::run_if_child().unwrap_or(std::process::ExitCode::FAILURE)
}
