use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_files(&path, files)?;
        } else if kind.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            files.push(path);
        } else {
            panic!("unsupported web asset: {}", path.display());
        }
    }
    Ok(())
}

/// Serverversion `MAJOR.MINOR.PATCH`:
/// - `MAJOR.MINOR` kommt aus `VERSION` (von Hand gepflegt, z. B. `1.0`).
/// - `PATCH` ist die Anzahl der Git-Commits (`git rev-list --count HEAD`), wird
///   also bei jedem Commit automatisch hochgezaehlt.
/// - Gibt es uncommittete Aenderungen, wird `-dirty` angehaengt.
/// - Ohne Git (z. B. im Docker-Kontext, da `.git` ausgeschlossen ist) wird die
///   Umgebungsvariable `PJL_BUILD_NUMBER` verwendet, sonst `0`.
fn server_version(manifest: &Path) -> String {
    let base = fs::read_to_string(manifest.join("VERSION"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "1.0".to_string());
    println!("cargo:rerun-if-changed=VERSION");
    println!("cargo:rerun-if-env-changed=PJL_BUILD_NUMBER");

    // Bei neuem Commit / Branch-Wechsel neu bauen.
    let repo = manifest.join("..");
    println!("cargo:rerun-if-changed={}", repo.join(".git/HEAD").display());
    println!("cargo:rerun-if-changed={}", repo.join(".git/refs").display());
    println!("cargo:rerun-if-changed={}", repo.join(".git/index").display());
    // Geaenderte Dateien veraendern den Index nicht; daher die Quellen direkt beobachten.
    for dir in ["src", "static"] {
        watch_dir(&manifest.join(dir));
    }

    let patch = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["rev-list", "--count", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("PJL_BUILD_NUMBER").ok())
        .unwrap_or_else(|| "0".to_string());

    // Uncommittete Aenderungen (geaendert oder neu, nicht ignoriert) -> Suffix "-dirty".
    let dirty = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !o.stdout.iter().all(|b| b.is_ascii_whitespace()))
        .unwrap_or(false);

    if dirty {
        format!("{base}.{patch}-dirty")
    } else {
        format!("{base}.{patch}")
    }
}

fn watch_dir(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            watch_dir(&path);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}


fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rustc-env=PJL_SERVER_VERSION={}", server_version(&manifest));
    let web_root = manifest.join("../web");
    if !web_root.is_dir() {
        panic!(
            "default web assets directory not found: {}",
            web_root.display()
        );
    }

    let mut files = Vec::new();
    collect_files(&web_root, &mut files).expect("cannot enumerate default web assets");
    files.sort();

    let mut generated = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    for path in files {
        let relative = path
            .strip_prefix(&web_root)
            .expect("asset is under web root")
            .to_string_lossy()
            .replace('\\', "/");
        generated.push_str(&format!(
            "    ({relative:?}, include_bytes!({:?})),\n",
            path.to_string_lossy()
        ));
    }
    generated.push_str("];\n");

    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("embedded_web.rs");
    fs::write(out, generated).expect("cannot write embedded web asset index");
}
