//! App Express beyond the spec's cases: every step and clause form, the
//! decompiler's layout, refusals with positions, screens.

use a2ui_express::app::{AppOptions, compile_app, decompile_app};
use serde_json::{Value, json};

fn kinds() -> Value {
    let path = format!(
        "{}/../../vendor/exponential/port-kinds.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap()["portKinds"]
        .clone()
}

fn round_trip(source: &str) -> Value {
    let k = kinds();
    let options = AppOptions {
        port_kinds: Some(&k),
        ..Default::default()
    };
    let ir = compile_app(source, &options).unwrap_or_else(|e| panic!("{e}"));
    let back = decompile_app(&ir, &options).unwrap();
    let again = compile_app(&back, &options).unwrap_or_else(|e| panic!("{e}\n{back}"));
    assert_eq!(again, ir, "round trip:\n{back}");
    ir
}

const FULL: &str = r#"
app "rechnungen" { name: "Rechnungen", version: "1.2.0-beta.1", requires: [seq, test.mail], description: "Invoices" }

record Contact @sync(mergeable) @labels("pii") { name: Text, email: Text? @unique @labels("pii:email") }
record Settings @singleton { greeting: Text = "Hallo", rate: Dec = 19.00, tags: List<Text> @max(5) = [] }
record Invoice {
  buyer: Ref<Contact>
  total: Money = computed sum(lines.map(l, l.price))
  lines: List<Line> @max(500)
  status: enum(draft, sent) = draft
}
record Line { price: Money }

fn double(x: Int): Int = x
  * 2

port outbox: test.mail(fetch, move, send, account: "Versand") why "Sends invoices"
port hook: test.files(write)

action send(inv: Ref<Invoice>, to: Text @max(3))
  requires inv.status == draft
    && size(inv.lines) > 0
  uses [outbox, hook]
  on schedule("0 8 * * *")
  on event("invoice.created", debounce: "5m")
  on record(Invoice, update)
  on hook
  expose "Sends one invoice"
{
  let s = singleton(Settings)
  let subject: Text = s.greeting + " " + to
  let pick = if size(to) > 3 {
    let x = 1
    outbox.fetch("INBOX", 5)
  } else { [] }
  if inv.status == draft {
    set inv.status = sent
  } else if inv.status == sent {
    require false else "already sent"
  } else {
    delete inv
  }
  for m in pick where m.unseen {
    outbox.move(m.id, "Done")
  }
  declassify plain = to drop("pii", "pii:email")
  outbox.send(plain, subject)
  let c = insert Contact { name: "x" }
  call archive(c)
}
ensures inv.status == sent

action archive(c: Ref<Contact>) uses [] expose {
  update c with { name: "archived", email: null }
}

test "sends" {
  given Contact { name: "Ada", email: "ada@example.org" }
  given Invoice { status: draft, lines: [{price: "1.00"}] }
  run send("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", to: "Ada")
  port outbox.fetch -> [{"id": "m1", "unseen": true}]
  expect rollback "require"
}

test "runs as a trigger at a time" {
  given Invoice { id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", status: sent, lines: [] }
  run send("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", to: "Ada") at "2026-12-02T10:00:00.000Z" as trigger rand "0101010101010101010101010101010101010101010101010101010101010101"
  expect refused "origin"
}

test "sends a mail" {
  run send("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", to: "Ada")
  expect effect outbox.send {to: "Ada"}
  expect inv.status == sent
}
"#;

#[test]
fn every_form_round_trips() {
    let ir = round_trip(FULL);
    assert_eq!(ir["id"], "rechnungen");
    assert_eq!(ir["packageVersion"], "1.2.0-beta.1");
    assert_eq!(ir["requires"], json!(["seq", "test.mail"]));
    let body = &ir["body"];
    assert_eq!(body["records"]["Contact"]["sync"], "mergeable");
    assert_eq!(
        body["records"]["Contact"]["fields"]["email"],
        json!({"type": "Text?", "unique": "all", "labels": ["pii:email"]})
    );
    assert_eq!(
        body["records"]["Settings"]["fields"]["rate"]["default"],
        "19.00"
    );
    assert_eq!(
        body["records"]["Settings"]["fields"]["tags"],
        json!({"type": "List<Text>", "max": 5, "default": []})
    );
    assert_eq!(
        body["records"]["Invoice"]["fields"]["total"]["computed"],
        "sum(lines.map(l, l.price))"
    );
    assert_eq!(body["fns"]["double"]["expr"], "x\n  * 2");
    let send = &body["actions"]["send"];
    assert_eq!(
        send["requires"],
        "inv.status == draft\n    && size(inv.lines) > 0"
    );
    assert_eq!(
        send["params"][1],
        json!({"name": "to", "type": "Text", "max": 3})
    );
    assert_eq!(
        send["on"],
        json!([
            {"schedule": "0 8 * * *"},
            {"event": "invoice.created", "debounce": "5m"},
            {"record": {"kind": "Invoice", "change": "update"}},
            {"webhook": "hook"}
        ])
    );
    assert_eq!(send["expose"], json!({"description": "Sends one invoice"}));
    let steps = send["steps"].as_array().unwrap();
    assert_eq!(
        steps[1],
        json!({"op": "let", "name": "subject", "type": "Text", "expr": "s.greeting + \" \" + to"})
    );
    assert_eq!(
        steps[2]["if"]["then"],
        json!({"steps": [
            {"op": "let", "name": "x", "expr": "1"},
            {"op": "port", "port": "outbox", "call": "fetch", "args": {"folder": "\"INBOX\"", "limit": "5"}, "let": "_0"}
        ], "value": "_0"})
    );
    assert_eq!(steps[3]["else"][0]["op"], "if");
    assert_eq!(
        steps[3]["else"][0]["else"],
        json!([{"op": "delete", "target": "inv"}])
    );
    assert_eq!(steps[4]["in"], "pick");
    assert_eq!(
        steps[4]["steps"][0]["args"],
        json!({"id": "m.id", "to": "\"Done\""})
    );
    assert_eq!(
        steps[5],
        json!({"op": "declassify", "name": "plain", "expr": "to", "drop": ["pii", "pii:email"]})
    );
    assert_eq!(
        steps[6]["args"],
        json!({"to": "plain", "subject": "subject"})
    );
    assert_eq!(
        steps[8],
        json!({"op": "call", "action": "archive", "args": {"c": "c"}})
    );
    assert_eq!(send["ensures"], "inv.status == sent");
    assert_eq!(body["actions"]["archive"]["expose"], json!({}));
    let t1 = &body["tests"][1];
    assert_eq!(t1["run"]["now"], "2026-12-02T10:00:00.000Z");
    assert_eq!(t1["run"]["origin"], "trigger");
    assert_eq!(
        t1["run"]["rand"],
        "0101010101010101010101010101010101010101010101010101010101010101"
    );
    assert_eq!(
        t1["expect"],
        json!({"outcome": "refused", "code": "origin"})
    );
    let t2 = &body["tests"][2];
    assert_eq!(
        t2["expect"],
        json!({"outcome": "committed", "checks": ["inv.status == sent"], "effects": [{"port": "outbox", "op": "send", "args": {"to": "Ada"}}]})
    );
    let t = &body["tests"][0];
    assert_eq!(
        t["given"]["state"]["Invoice"],
        json!([{"id": "00000000000000000000000000000002", "status": "draft", "lines": [{"price": "1.00"}]}])
    );
    assert_eq!(
        t["run"]["args"],
        json!({"inv": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "to": "Ada"})
    );
    assert_eq!(
        t["run"]["inputs"],
        json!([{"port": "outbox", "op": "fetch", "result": [{"id": "m1", "unseen": true}]}])
    );
}

#[test]
fn decompiled_source_reads_like_the_spec() {
    let ir = round_trip(FULL);
    let k = kinds();
    let src = decompile_app(
        &ir,
        &AppOptions {
            port_kinds: Some(&k),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(src.starts_with("app \"rechnungen\" { name: \"Rechnungen\", version: \"1.2.0-beta.1\", description: \"Invoices\", requires: [seq, test.mail] }\n"), "{src}");
    assert!(src.contains("  let pick = if size(to) > 3 {\n    let x = 1\n    outbox.fetch(folder: \"INBOX\", limit: 5)\n  } else { [] }\n"), "{src}");
    assert!(src.contains("  } else if inv.status == sent {\n"), "{src}");
}

fn refused(source: &str) -> (String, u32, u32) {
    let k = kinds();
    let e = compile_app(
        source,
        &AppOptions {
            port_kinds: Some(&k),
            ..Default::default()
        },
    )
    .expect_err("compiled");
    (e.code, e.line, e.column)
}

#[test]
fn refusals_name_their_place() {
    assert_eq!(
        refused("record T { a: Int }\nrecord T { b: Int }"),
        ("duplicate".into(), 2, 8)
    );
    assert_eq!(
        refused("record T { a: Int?? }"),
        ("typeSyntax".into(), 1, 15)
    );
    assert_eq!(
        refused("record T { a: Ref<List<T>> }"),
        ("typeSyntax".into(), 1, 15)
    );
    assert_eq!(
        refused("record T { a: Int = \"x\" }"),
        ("literal".into(), 1, 21)
    );
    assert_eq!(
        refused("record T { a: enum(x, y) = z }"),
        ("literal".into(), 1, 28)
    );
    assert_eq!(
        refused("record T { s: Text }\ninvariant T.flow: transition(a -> b)"),
        ("transitionField".into(), 2, 19)
    );
    assert_eq!(
        refused("action a() uses [p] {\n  p.go(1)\n}"),
        ("portArgs".into(), 2, 8)
    );
    assert_eq!(
        refused("port m: test.mail(move)\naction a() uses [m] {\n  m.move(1, 2, 3)\n}"),
        ("portArgs".into(), 3, 16)
    );
    assert_eq!(
        refused("uses-app \"other\" @1 (go)"),
        ("unresolvedApp".into(), 1, 10)
    );
    assert_eq!(
        refused("action a() uses [] {\n  let x = (1 + 2\n}"),
        ("syntax".into(), 2, 11)
    );
    assert_eq!(
        refused("action a() uses [] {\n  let q = query(T, where: x)\n}"),
        ("syntax".into(), 2, 28)
    );
    assert_eq!(
        refused("fn f(): Int = 1\nroot = Text(\"x\")"),
        ("screens".into(), 2, 1)
    );
    assert_eq!(
        refused("test \"t\" { expect true }"),
        ("syntax".into(), 1, 1)
    );
}

#[test]
fn named_args_need_no_profile() {
    let ir = compile_app(
        "action a() uses [p] {\n  let r = p.op.sub(x: 1)\n}",
        &AppOptions::default(),
    )
    .unwrap();
    assert_eq!(
        ir["body"]["actions"]["a"]["steps"][0],
        json!({"op": "port", "port": "p", "call": "op.sub", "args": {"x": "1"}, "let": "r"})
    );
}

#[test]
fn a_member_chain_on_a_port_name_stays_cel() {
    let ir = compile_app(
        "port p: seq(next)\naction a() uses [p] {\n  let r = p.next(\"n\").size()\n}",
        &AppOptions::default(),
    )
    .unwrap();
    assert_eq!(
        ir["body"]["actions"]["a"]["steps"][0],
        json!({"op": "let", "name": "r", "expr": "p.next(\"n\").size()"})
    );
}

fn eui() -> a2ui_express::compile::Compiler {
    let path = format!(
        "{}/../../vendor/eui/catalog/core.schema.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let catalog =
        a2ui_express::schema::Catalog::from_json_str(&std::fs::read_to_string(path).unwrap())
            .unwrap();
    a2ui_express::compile::Compiler::new(vec![catalog], None).unwrap()
}

#[test]
fn screens_compile_beside_declarations_and_round_trip() {
    let compiler = eui();
    let options = AppOptions {
        screens: Some(&compiler),
        ..Default::default()
    };
    let source = "app \"notes\" { name: \"Notes\", version: \"1.0.0\" }\nroot = Page(title=\"Notes\", children=[Button(label=\"Add\", on={press: Event(\"add\")})])\nrecord Note { title: Text }\naction add() uses [] {\n  insert Note { title: \"new\" }\n}\n";
    let ir = compile_app(source, &options).unwrap_or_else(|e| panic!("{e}"));
    let body = &ir["body"];
    assert_eq!(
        body["screens"],
        json!([{"template": "main", "title": "Notes"}])
    );
    assert_eq!(
        body["templates"]["main"]["components"][0]["component"],
        "Page"
    );
    assert!(body["actions"]["add"].is_object());
    let back = decompile_app(&ir, &options).unwrap();
    let again = compile_app(&back, &options).unwrap_or_else(|e| panic!("{e}\n{back}"));
    assert_eq!(again, ir, "{back}");
}

#[test]
fn grammar_names_the_package() {
    use a2ui_express::app::grammar::{GrammarContext, lark};
    let k = kinds();
    let ir = compile_app(
        FULL,
        &AppOptions {
            port_kinds: Some(&k),
            ..Default::default()
        },
    )
    .unwrap();
    let ctx = GrammarContext::from_ir(&ir, Some(&k));
    assert_eq!(
        ctx.records[0],
        ("Contact".into(), vec!["name".into(), "email".into()])
    );
    assert_eq!(
        ctx.ports[0].1[2],
        (
            "send".into(),
            vec!["to".into(), "subject".into(), "attachments".into()]
        )
    );
    let g = lark(&ctx);
    assert!(
        g.contains("kind: \"Contact\" | \"Settings\" | \"Invoice\" | \"Line\"\n"),
        "{g}"
    );
    assert!(g.contains("f0: \"name\" | \"email\"\n"), "{g}");
    assert!(
        g.contains("(\"outbox\" \".\" \"send\" \"(\" p0_2_args? \")\")"),
        "{g}"
    );
    // The llguidance check (scripts/check-app-grammar.py) reads these.
    if let Ok(dir) = std::env::var("APP_GRAMMAR_OUT") {
        std::fs::write(format!("{dir}/full.lark"), &g).unwrap();
        let src = decompile_app(
            &ir,
            &AppOptions {
                port_kinds: Some(&k),
                ..Default::default()
            },
        )
        .unwrap();
        // The grammar covers code over the package: drop app, record and port lines.
        let code: Vec<&str> = src
            .split("\n\n")
            .filter(|d| {
                !d.starts_with("app ") && !d.starts_with("record ") && !d.starts_with("port ")
            })
            .collect();
        let code: Vec<String> = code
            .iter()
            .map(|d| {
                d.lines()
                    .filter(|l| {
                        !l.starts_with("record ")
                            && !l.starts_with("port ")
                            && !l.starts_with("app ")
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        std::fs::write(format!("{dir}/full.express"), code.join("\n\n")).unwrap();
    }
}

#[test]
fn the_docs_example_compiles_and_round_trips() {
    let path = format!("{}/../../docs/app-express.md", env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(path).unwrap();
    let source = doc
        .split("```express\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    let ir = round_trip(source);
    assert_eq!(ir["body"]["invariants"][0]["transition"]["field"], "status");
}

/// The builtin `ui` port's ops take positional arguments without a host
/// profile, named in the order Exponential's `express-check.json` gives
/// (#VAPP-326).
#[test]
fn builtin_ui_ops_take_positional_args() {
    let source = r#"port ui: ui(toast, navigate, setSurface)
action a() uses [ui] {
  ui.toast("Saved", "success")
  ui.navigate("detail", {id: "x"})
  ui.setSurface("/busy", false)
}"#;
    let bare = AppOptions::default();
    let ir = compile_app(source, &bare).unwrap_or_else(|e| panic!("{e}"));
    let steps = ir["body"]["actions"]["a"]["steps"].as_array().unwrap();
    let args: Vec<&Value> = steps.iter().map(|s| &s["args"]).collect();
    assert_eq!(
        args,
        [
            &json!({"message": "\"Saved\"", "tone": "\"success\""}),
            &json!({"screen": "\"detail\"", "params": "{id: \"x\"}"}),
            &json!({"path": "\"/busy\"", "value": "false"}),
        ]
    );
    let back = decompile_app(&ir, &bare).unwrap();
    assert_eq!(
        compile_app(&back, &bare).unwrap(),
        ir,
        "round trip:\n{back}"
    );

    // The same names as with the vendored host profile, op by op.
    let k = kinds();
    let profiled = AppOptions {
        port_kinds: Some(&k),
        ..Default::default()
    };
    assert_eq!(compile_app(source, &profiled).unwrap(), ir);
    let ops = k["ui"]["ops"].as_object().unwrap();
    assert_eq!(ops.len(), 3);
    for (op, sig) in ops {
        let params = sig["params"].as_array().unwrap();
        let call: Vec<String> = (0..params.len()).map(|i| i.to_string()).collect();
        let src = format!(
            "port ui: ui({op})\naction a() uses [ui] {{\n  ui.{op}({})\n}}",
            call.join(", ")
        );
        let ir = compile_app(&src, &bare).unwrap_or_else(|e| panic!("{op}: {e}"));
        let named: Vec<&str> = ir["body"]["actions"]["a"]["steps"][0]["args"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut want: Vec<&str> = params.iter().map(|p| p["name"].as_str().unwrap()).collect();
        want.sort();
        let mut named = named;
        named.sort();
        assert_eq!(named, want, "ui.{op}");
    }
}
