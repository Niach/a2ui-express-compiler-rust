//! App Express (#VAPP-314): the Exponential spec's `express-grammar.json`
//! cases (source -> IR), their round trip through the decompiler, and the
//! refused sources with their positions.

use a2ui_express::app::{AppOptions, compile_app, decompile_app};
use serde_json::Value;

fn load(name: &str) -> Value {
    let path = format!(
        "{}/../../vendor/exponential/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

/// The case's `ir` against the compiled envelope: `body` whole, every other
/// key of `ir` as an envelope key.
fn assert_matches(id: &str, ir: &Value, got: &Value) {
    for (key, want) in ir.as_object().unwrap() {
        assert_eq!(
            &got[key],
            want,
            "case {id}: `{key}`\n got: {}",
            serde_json::to_string_pretty(&got[key]).unwrap()
        );
    }
    assert_eq!(got["format"], "exponential-app");
    assert_eq!(got["version"], 7);
    assert_eq!(got["kind"], "app");
    assert_eq!(got["engine"], 1);
}

#[test]
fn grammar_cases_lower_and_round_trip() {
    let fixture = load("express-grammar.json");
    let kinds = load("port-kinds.json")["portKinds"].clone();
    for case in fixture["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let options = AppOptions {
            port_kinds: Some(&kinds),
            resolved: case.get("resolved"),
            screens: None,
        };
        let got = compile_app(case["source"].as_str().unwrap(), &options)
            .unwrap_or_else(|e| panic!("case {id}: {e}"));
        assert_matches(id, &case["ir"], &got);
        let source =
            decompile_app(&got, &options).unwrap_or_else(|e| panic!("case {id} decompile: {e}"));
        let again = compile_app(&source, &options)
            .unwrap_or_else(|e| panic!("case {id} recompile: {e}\n{source}"));
        assert_eq!(again, got, "case {id}: round trip\n{source}");
    }
}

#[test]
fn error_cases_are_refused_at_their_position() {
    let fixture = load("express-grammar.json");
    for case in fixture["errorCases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let err = compile_app(case["source"].as_str().unwrap(), &AppOptions::default())
            .expect_err(&format!("case {id} compiled"));
        let want = &case["error"];
        assert_eq!(
            (err.code.as_str(), err.line, err.column),
            (
                want["code"].as_str().unwrap(),
                want["line"].as_u64().unwrap() as u32,
                want["column"].as_u64().unwrap() as u32
            ),
            "case {id}: {err}"
        );
    }
}
