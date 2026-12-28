//! Skripte im echten Kindprozess: Ergebnis, Fehler und die Grenzen der Abschottung.

use std::time::{Duration, Instant};

use jq_sandbox::{JqError, Limits, Sandbox};
use serde_json::{Value, json};

fn sandbox(limits: Limits) -> Sandbox {
    Sandbox::new(env!("CARGO_BIN_EXE_jq-sandbox-worker"), limits)
}

async fn run(script: &str, input: &Value) -> Result<Vec<Value>, JqError> {
    sandbox(Limits::default())
        .run(script, input.to_string().as_bytes())
        .await
}

fn list() -> Value {
    json!({"Kunden": {"columns": ["Firma", "Name"], "rows": [
        {"Firma": "Müller & Söhne", "Name": "Jörg Groß"},
        {"Firma": "A/B GmbH", "Name": null},
        {"Firma": "A/B GmbH", "Name": "Anna Test"},
        {"Firma": null, "Name": "Ohne Firma"},
    ]}})
}

#[tokio::test]
async fn scripts_from_the_concept_work() {
    let accounts = "[.Kunden.rows[] | select(.Firma) | {name: .Firma}] | unique";
    assert_eq!(
        run(accounts, &list()).await.unwrap(),
        [json!([{"name": "A/B GmbH"}, {"name": "Müller & Söhne"}])]
    );
    let contacts =
        "# Kommentar\n[.Kunden.rows[] | select(.Name) | {name: .Name, account_ID: .Firma}]";
    assert_eq!(
        run(contacts, &list()).await.unwrap(),
        [json!([
            {"name": "Jörg Groß", "account_ID": "Müller & Söhne"},
            {"name": "Anna Test", "account_ID": "A/B GmbH"},
            {"name": "Ohne Firma", "account_ID": null},
        ])]
    );
}

#[tokio::test]
async fn all_outputs_are_returned() {
    assert_eq!(run(".[]", &json!([1, "a", null])).await.unwrap().len(), 3);
    assert!(run("empty", &json!(1)).await.unwrap().is_empty());
}

#[tokio::test]
async fn large_input_and_output_do_not_block() {
    let rows: Vec<Value> = (0..50_000)
        .map(|n| json!({"n": n, "text": "x".repeat(40)}))
        .collect();
    let result = run("map(.n)", &json!(rows)).await.unwrap();
    assert_eq!(result[0].as_array().unwrap().len(), 50_000);
    let result = run(".", &json!(rows)).await.unwrap();
    assert_eq!(result, [json!(rows)]);
}

#[tokio::test]
async fn check_reports_position_without_running() {
    let sandbox = sandbox(Limits::default());
    sandbox
        .check("error(\"laeuft beim Pruefen nicht\")")
        .await
        .unwrap();
    let error = sandbox.check(".a |\n | .b").await.unwrap_err();
    assert!(matches!(error, JqError::Compile(_)), "{error}");
    let error = sandbox.check(".a |\n gibtsnicht").await.unwrap_err();
    assert!(error.to_string().contains("gibtsnicht"), "{error}");
}

#[tokio::test]
async fn script_and_data_errors_are_distinguished() {
    let error = run("error(\"Spalte fehlt\")", &json!({}))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, JqError::Script(m) if m == "Spalte fehlt"),
        "{error}"
    );
    let error = run(".[]", &json!(5)).await.unwrap_err();
    assert!(matches!(error, JqError::Script(_)), "{error}");
    let error = sandbox(Limits::default())
        .run(".", b"kein json")
        .await
        .unwrap_err();
    assert!(matches!(error, JqError::Input(_)), "{error}");
    let error = run("nan", &json!(1)).await.unwrap_err();
    assert!(matches!(error, JqError::Output(_)), "{error}");
}

#[tokio::test]
async fn environment_and_files_are_not_reachable() {
    for script in [
        "env",
        "$ENV",
        "env.PATH",
        "input",
        "import \"a\" as a; a::f",
        "include \"a\"; f",
        "import \"a\" as $a; $a",
    ] {
        let error = run(script, &json!(null)).await.unwrap_err();
        assert!(matches!(error, JqError::Compile(_)), "{script}: {error}");
    }
}

#[tokio::test]
async fn halt_is_an_error() {
    for script in ["halt", "halt_error", "1, halt"] {
        let error = run(script, &json!("x")).await.unwrap_err();
        assert!(
            matches!(&error, JqError::Script(m) if m.contains("halt")),
            "{script}: {error}"
        );
    }
}

#[tokio::test]
async fn endless_script_is_stopped() {
    let limits = Limits {
        time: Duration::from_millis(700),
        ..Limits::default()
    };
    let start = Instant::now();
    let error = sandbox(limits)
        .run("def f: f; f", b"null")
        .await
        .unwrap_err();
    assert!(matches!(error, JqError::Timeout(_)), "{error}");
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn endless_output_is_stopped() {
    let limits = Limits {
        output: 100_000,
        ..Limits::default()
    };
    let error = sandbox(limits).run("repeat(1)", b"null").await.unwrap_err();
    assert!(matches!(error, JqError::TooLarge(100_000)), "{error}");
}

#[tokio::test]
async fn deep_nesting_does_not_reach_the_server() {
    let script = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
    let error = sandbox(Limits::default()).check(&script).await.unwrap_err();
    assert!(matches!(error, JqError::Crashed), "{error}");
}

/// Nur unter Linux: Unter Windows gibt es keine Speichergrenze.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn memory_is_limited() {
    let limits = Limits {
        memory: 256 * 1024 * 1024,
        ..Limits::default()
    };
    let start = Instant::now();
    let error = sandbox(limits)
        .run("[range(1000000000)] | length", b"null")
        .await
        .unwrap_err();
    assert!(matches!(error, JqError::Crashed), "{error}");
    assert!(start.elapsed() < Duration::from_secs(20));
}
