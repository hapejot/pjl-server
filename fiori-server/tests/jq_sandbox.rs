//! Das Server-Binary dient sich selbst als Kindprozess fuer JQ-Skripte.

use jq_sandbox::{Limits, Sandbox};
use serde_json::json;

#[tokio::test]
async fn runtime_binary_runs_jq_scripts() {
    let sandbox = Sandbox::new(env!("CARGO_BIN_EXE_pjl-runtime"), Limits::default());
    let result = sandbox.run("map(.a)", br#"[{"a": 1}, {"a": 2}]"#).await;
    assert_eq!(result.unwrap(), [json!([1, 2])]);
}
