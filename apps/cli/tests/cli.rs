//! The command line's offline contract: exit codes, the JSON documents, and the film commands
//! that need no Google account. Each test runs the built binary with its own empty home.

#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "a test harness driving the binary synchronously"
)]

use std::{path::Path, process::Command};

use serde_json::Value;

fn gf(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_gf"))
        .args(args)
        .env("GF_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("GF_PROFILE")
        .current_dir(home)
        .output()
        .expect("run gf");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json(stdout: &str) -> Value {
    serde_json::from_str(stdout).unwrap_or_else(|e| panic!("not JSON ({e}): {stdout}"))
}

#[test]
fn test_should_report_usage_errors_as_json() {
    let home = tempfile::tempdir().expect("tempdir");
    let (code, stdout, _) = gf(home.path(), &["--json", "video", "status", "not-an-id"]);
    assert_eq!(code, 2);
    let doc = json(&stdout);
    assert_eq!(doc["status"], "fail");
    assert_eq!(doc["error"]["class"], "usage");
    assert_eq!(doc["error"]["nextAction"], "fixInput");
    assert_eq!(doc["error"]["charged"], "no");
}

#[test]
fn test_should_print_help_with_examples() {
    let home = tempfile::tempdir().expect("tempdir");
    let (code, stdout, _) = gf(home.path(), &["film", "run", "--help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("--through clips --yes"), "{stdout}");
}

#[test]
fn test_should_init_lint_and_show_a_film_offline() {
    let home = tempfile::tempdir().expect("tempdir");
    let (code, _, stderr) = gf(home.path(), &["film", "init"]);
    assert_eq!(code, 0, "{stderr}");
    let (code, _, _) = gf(home.path(), &["film", "init"]);
    assert_eq!(code, 2, "init never overwrites without --force");
    let (code, stdout, _) = gf(home.path(), &["--json", "film", "lint"]);
    assert_eq!(code, 0);
    assert!(json(&stdout)["findings"].is_array());
    let (code, stdout, _) = gf(home.path(), &["--json", "film", "status"]);
    assert_eq!(code, 0);
    let doc = json(&stdout);
    let nodes = doc["nodes"].as_array().expect("nodes");
    assert!(
        nodes
            .iter()
            .any(|n| n["node"] == "cast:mara" && n["status"] == "missing")
    );
    assert!(
        doc["workDir"]
            .as_str()
            .is_some_and(|d| d.ends_with("film.film"))
    );
}

#[test]
fn test_should_keep_lint_findings_in_the_failure_document() {
    let home = tempfile::tempdir().expect("tempdir");
    gf(home.path(), &["film", "init"]);
    let manifest = home.path().join("film.yaml");
    let text = std::fs::read_to_string(&manifest).expect("read");
    let long = "very ".repeat(300);
    std::fs::write(
        &manifest,
        text.replace(
            "Mara wipes the counter slowly",
            &format!("Mara wipes the {long}counter"),
        ),
    )
    .expect("write");
    let (code, stdout, _) = gf(home.path(), &["--json", "film", "lint"]);
    assert_eq!(code, 2);
    let doc = json(&stdout);
    assert_eq!(doc["status"], "fail");
    assert!(
        doc["findings"]
            .as_array()
            .is_some_and(|f| f.iter().any(|x| x["severity"] == "error"))
    );
}

#[test]
fn test_should_refuse_missing_inputs_as_usage() {
    let home = tempfile::tempdir().expect("tempdir");
    let (code, stdout, _) = gf(home.path(), &["--json", "film", "status", "nope.yaml"]);
    assert_eq!(code, 2, "{stdout}");
    let (code, _, stderr) = gf(home.path(), &["qa", "missing.mp4"]);
    // 2 when ffmpeg is installed (the missing file), 15 when it is not.
    assert!(code == 2 || code == 15, "{code} {stderr}");
}

#[test]
fn test_should_need_yes_before_deleting() {
    let home = tempfile::tempdir().expect("tempdir");
    let (code, _, stderr) = gf(
        home.path(),
        &["project", "rm", "22222222-2222-4222-8222-222222222222"],
    );
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--yes"), "{stderr}");
}

#[test]
fn test_should_summarize_recent_writes_offline() {
    let home = tempfile::tempdir().expect("tempdir");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let line = |at: u64, outcome: &str| {
        format!(
            r#"{{"at":{at},"profile":"default","rpcid":"ogiZ0b","action":"IMAGE_GENERATION","attempt":0,"outcome":"{outcome}","visibility":"headless","chrome":158,"proxy":false,"mint":{{"freshPage":true,"pageMs":900,"mintMs":700,"polls":2,"pageMints":0,"browserAgeS":3}}}}"#
        )
    };
    let data = home.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let log = [
        line(now - 100, "accepted"),
        line(now - 10, "refused"),
        "torn".into(),
    ]
    .join("\n");
    std::fs::write(data.join("writes.jsonl"), log).expect("write log");
    let (code, stdout, stderr) = gf(home.path(), &["--json", "dev", "writes"]);
    assert_eq!(code, 0, "{stderr}");
    let doc = json(&stdout);
    assert_eq!(doc["summary"]["attempts"], 2);
    assert_eq!(doc["summary"]["refused"], 1);
    assert_eq!(doc["summary"]["refusalStreak"], 1);
    assert_eq!(doc["writes"].as_array().map(Vec::len), Some(2));
    let (code, stdout, _) = gf(home.path(), &["dev", "writes"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("1 refused as unusual activity"), "{stdout}");
}
