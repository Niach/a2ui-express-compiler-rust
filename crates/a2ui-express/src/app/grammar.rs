//! A Lark grammar of App Express for constrained generation (llguidance).
//!
//! [`lark`] writes the grammar of the code a model adds to an existing
//! package: `fn`, `invariant`, `action` and `test` declarations, every
//! step, and CEL (broken only before a binary operator). The identifiers that name the package are
//! closed sets taken from its IR ([`GrammarContext::from_ir`]): record
//! kinds, each kind's fields (per kind where the kind is known: `insert`,
//! `upsert … by`, `query … orderBy`, `given`), ports and their declared
//! ops, the ops' param names (from the host profile), `app` ports'
//! imported actions. Local names (lets, params, new actions) stay free.
//!
//! Every sentence of the grammar is a source [`super::compile_app`] reads:
//! line breaks separate steps and declarations.

use serde_json::Value;

/// A port op with its param names (empty = unknown).
pub type PortOp = (String, Vec<String>);

/// The closed name sets of one package.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrammarContext {
    /// Record kinds with their field names, in declaration order.
    pub records: Vec<(String, Vec<String>)>,
    /// Ports (non-`app`) with their ops; each op with its param names
    /// (empty = unknown: named arguments stay free).
    pub ports: Vec<(String, Vec<PortOp>)>,
    /// `app` ports with their imported actions.
    pub apps: Vec<(String, Vec<String>)>,
}

impl GrammarContext {
    /// Reads the names from a format 7 envelope (or a bare body). With
    /// `port_kinds` (the host profile), port-call argument names are
    /// constrained to each op's params.
    pub fn from_ir(ir: &Value, port_kinds: Option<&Value>) -> Self {
        let body = ir.get("body").unwrap_or(ir);
        let mut ctx = GrammarContext::default();
        for (kind, rec) in body
            .get("records")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let fields = rec["fields"]
                .as_object()
                .map(|f| f.keys().cloned().collect())
                .unwrap_or_default();
            ctx.records.push((kind.clone(), fields));
        }
        let builtin = super::builtin_port_kinds();
        for (name, port) in body
            .get("ports")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let kind = port["kind"].as_str().unwrap_or("");
            if kind == "app" {
                let actions = port["imports"]["actions"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                ctx.apps.push((name.clone(), actions));
                continue;
            }
            let profile = port_kinds
                .and_then(|k| k.get(kind))
                .or_else(|| builtin.get(kind));
            let ops = port["ops"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|op| {
                    let params = profile
                        .and_then(|p| p["ops"][op]["params"].as_array())
                        .map(|ps| {
                            ps.iter()
                                .filter_map(|p| p["name"].as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    (op.to_string(), params)
                })
                .collect();
            ctx.ports.push((name.clone(), ops));
        }
        ctx
    }
}

fn lit(s: &str) -> String {
    format!("\"{s}\"")
}

fn alts<I: IntoIterator<Item = String>>(items: I) -> String {
    items.into_iter().collect::<Vec<_>>().join(" | ")
}

/// Writes the Lark grammar (llguidance's `lark` format).
pub fn lark(ctx: &GrammarContext) -> String {
    let mut g = String::new();
    let mut rule = |name: &str, body: String| {
        g.push_str(name);
        g.push_str(": ");
        g.push_str(&body);
        g.push('\n');
    };
    rule("start", "NL? (decl (NL decl)*)? NL?".into());
    rule(
        "decl",
        "fn_decl | invariant_decl | action_decl | test_decl".into(),
    );

    // Names.
    let kinds: Vec<&(String, Vec<String>)> = ctx.records.iter().collect();
    let have_kinds = !kinds.is_empty();
    if have_kinds {
        rule("kind", alts(kinds.iter().map(|(k, _)| lit(k))));
    }
    let all_fields: Vec<String> = {
        let mut f: Vec<String> = Vec::new();
        for (_, fields) in &ctx.records {
            for x in fields {
                if !f.contains(x) {
                    f.push(x.clone());
                }
            }
        }
        f
    };
    let have_fields = !all_fields.is_empty();
    if have_fields {
        rule("field", alts(all_fields.iter().map(|f| lit(f))));
    }

    // Types.
    let mut base = "\"Int\" | \"Dec\" | \"Money\" | \"Text\" | \"Bool\" | \"Date\" | \"DateTime\" | \"File\" | \"enum\" \"(\" IDENT (\",\" IDENT)* \")\" | \"List\" \"<\" base \"?\"? \">\"".to_string();
    if have_kinds {
        base.push_str(" | \"Ref\" \"<\" kind \">\" | kind");
    }
    rule("type", "base \"?\"?".into());
    rule("base", base);
    rule("params", "param (\",\" param)*".into());
    rule(
        "param",
        "IDENT \":\" type (\"@\" \"max\" \"(\" INT \")\")?".into(),
    );

    // Declarations.
    rule(
        "fn_decl",
        "\"fn\" IDENT \"(\" params? \")\" \":\" type \"=\" cel".into(),
    );
    if have_kinds {
        rule(
            "invariant_decl",
            "\"invariant\" kind \".\" IDENT \":\" (cel | \"transition\" \"(\" edge (\",\" edge)* \")\")".into(),
        );
    } else {
        rule(
            "invariant_decl",
            "\"invariant\" KIND \".\" IDENT \":\" cel".into(),
        );
    }
    rule("edge", "IDENT \"->\" IDENT".into());
    rule(
        "action_decl",
        "\"action\" IDENT \"(\" params? \")\" (NL? clause)* NL? block (NL \"ensures\" cel)?".into(),
    );
    let port_names: Vec<String> = ctx
        .ports
        .iter()
        .map(|(p, _)| lit(p))
        .chain(ctx.apps.iter().map(|(a, _)| lit(a)))
        .collect();
    let uses = if port_names.is_empty() {
        "\"uses\" \"[\" \"]\"".to_string()
    } else {
        rule("port_name", alts(port_names.iter().cloned()));
        "\"uses\" \"[\" (port_name (\",\" port_name)*)? \"]\"".to_string()
    };
    rule(
        "clause",
        format!("\"requires\" cel | {uses} | \"on\" trigger | \"expose\" STRING?"),
    );
    let mut trigger = "\"schedule\" \"(\" STRING \")\" | \"event\" \"(\" STRING (\",\" \"debounce\" \":\" STRING)? \")\"".to_string();
    if have_kinds {
        trigger.push_str(
            " | \"record\" \"(\" kind \",\" (\"insert\" | \"update\" | \"delete\") \")\"",
        );
    }
    if !ctx.ports.is_empty() {
        trigger.push_str(&format!(
            " | {}",
            alts(ctx.ports.iter().map(|(p, _)| lit(p)))
        ));
    }
    rule("trigger", trigger);

    // Steps.
    rule("block", "\"{\" NL (step NL)* \"}\"".into());
    let mut steps: Vec<String> = [
        "let_step",
        "\"require\" cel (\"else\" cel)?",
        "\"delete\" IDENT",
        "\"call\" IDENT \"(\" args? \")\"",
        "\"for\" IDENT \"in\" (cel | port_call) (\"where\" cel)? block",
        "if_step",
        "\"declassify\" IDENT \"=\" cel \"drop\" \"(\" STRING (\",\" STRING)* \")\"",
    ]
    .map(String::from)
    .to_vec();
    if have_fields {
        steps.push("\"set\" IDENT \".\" field \"=\" cel".into());
        steps.push(
            "\"update\" IDENT \"with\" \"{\" field \":\" cel (\",\" field \":\" cel)* \"}\"".into(),
        );
    }
    let have_ports = ctx.ports.iter().any(|(_, ops)| !ops.is_empty());
    if have_ports {
        steps.push("port_call".into());
    }
    if have_kinds {
        steps.push("insert".into());
    }
    let app_calls: Vec<String> = ctx
        .apps
        .iter()
        .flat_map(|(a, acts)| {
            acts.iter()
                .map(move |x| format!("{} \".\" {}", lit(a), lit(x)))
        })
        .collect();
    if !app_calls.is_empty() {
        rule(
            "app_action",
            alts(app_calls.iter().map(|c| format!("({c})"))),
        );
        steps.push("\"call\" app_action \"(\" args? \")\"".into());
    }
    rule("step", steps.join(" | "));
    let mut rhs = vec![
        "cel".to_string(),
        "\"if\" cel branch \"else\" branch".into(),
    ];
    if have_kinds {
        rhs.push("\"query\" \"(\" query_body \")\"".into());
        rhs.push("\"singleton\" \"(\" kind \")\"".into());
    }
    if have_ports {
        rhs.push("port_call".into());
    }
    let mut let_step = format!("\"let\" IDENT (\":\" type)? \"=\" ({})", rhs.join(" | "));
    if have_kinds {
        let_step.push_str(" | \"let\" IDENT \"=\" insert");
    }
    rule("let_step", let_step);
    rule(
        "if_step",
        "\"if\" cel block (\"else\" (block | if_step))?".into(),
    );
    let value = if have_ports {
        "(cel | port_call)"
    } else {
        "cel"
    };
    rule(
        "branch",
        format!("\"{{\" NL? (step NL)* {value} NL? \"}}\""),
    );
    rule("args", "arg (\",\" arg)*".into());
    rule("arg", "cel | IDENT \":\" cel".into());

    // Per kind: insert/upsert fields, query orderBy.
    if have_kinds {
        let mut inserts = Vec::new();
        let mut queries = Vec::new();
        for (i, (kind, fields)) in kinds.iter().enumerate() {
            let k = lit(kind);
            if fields.is_empty() {
                inserts.push(format!("\"insert\" {k} \"{{\" \"}}\""));
                queries.push(format!(
                    "{k} (\",\" \"where\" \":\" cel)? \",\" \"limit\" \":\" INT"
                ));
                continue;
            }
            let f = format!("f{i}");
            rule(&f, alts(fields.iter().map(|x| lit(x))));
            let list = format!("(f{i} \":\" cel (\",\" f{i} \":\" cel)*)?");
            inserts.push(format!("\"insert\" {k} \"{{\" {list} \"}}\""));
            inserts.push(format!(
                "\"upsert\" {k} \"by\" f{i} (\",\" f{i})* \"{{\" {list} \"}}\""
            ));
            queries.push(format!(
                "{k} (\",\" \"where\" \":\" cel)? (\",\" \"orderBy\" \":\" f{i} \"desc\"?)* \",\" \"limit\" \":\" INT"
            ));
            rule(
                &format!("given{i}"),
                format!("\"given\" {k} \"{{\" (f{i} \":\" json (\",\" f{i} \":\" json)*)? \"}}\""),
            );
        }
        rule("insert", inserts.join(" | "));
        rule("query_body", queries.join(" | "));
    }

    // Port calls: one alternative per declared op.
    if have_ports {
        let mut calls = Vec::new();
        let mut refs = Vec::new();
        for (i, (port, ops)) in ctx.ports.iter().enumerate() {
            for (j, (op, params)) in ops.iter().enumerate() {
                let dotted = op.split('.').map(lit).collect::<Vec<_>>().join(" \".\" ");
                let head = format!("{} \".\" {dotted}", lit(port));
                refs.push(format!("({head})"));
                if params.is_empty() {
                    calls.push(format!("{head} \"(\" args? \")\""));
                } else {
                    let p = format!("p{i}_{j}");
                    rule(&p, alts(params.iter().map(|x| lit(x))));
                    rule(
                        &format!("{p}_args"),
                        format!(
                            "(cel (\",\" cel)* (\",\" {p} \":\" cel)* | {p} \":\" cel (\",\" {p} \":\" cel)*)"
                        ),
                    );
                    calls.push(format!("{head} \"(\" {p}_args? \")\""));
                }
            }
        }
        rule(
            "port_call",
            alts(calls.into_iter().map(|c| format!("({c})"))),
        );
        rule("port_ref", alts(refs));
    }

    // Tests.
    rule(
        "test_decl",
        "\"test\" STRING \"{\" NL (test_item NL)* \"}\"".into(),
    );
    let mut items = vec![
        "\"run\" IDENT \"(\" (targ (\",\" targ)*)? \")\" (\"at\" STRING)? (\"as\" (\"gesture\" | \"trigger\" | \"agent\"))? (\"rand\" STRING)?".to_string(),
        "\"expect\" \"rollback\" STRING".into(),
        "\"expect\" \"refused\" STRING".into(),
        "\"expect\" cel".into(),
    ];
    if have_kinds {
        items.extend((0..kinds.len()).map(|i| format!("given{i}")));
    }
    if have_ports {
        items.push("\"port\" port_ref \"->\" json".into());
        items.push("\"expect\" \"effect\" port_ref json".into());
    }
    rule("test_item", items.join(" | "));
    rule("targ", "json | IDENT \":\" json".into());
    rule(
        "json",
        "STRING | NUMBER | \"-\" NUMBER | \"true\" | \"false\" | \"null\" | IDENT | \"[\" (json (\",\" json)*)? \"]\" | \"{\" (jkey \":\" json (\",\" jkey \":\" json)*)? \"}\"".into(),
    );
    rule("jkey", "IDENT | STRING".into());

    // CEL: a line break only before a binary operator (as the compiler reads it).
    rule("cel", "or_expr (\"?\" or_expr \":\" or_expr)?".into());
    rule("or_expr", "and_expr (NL? \"||\" and_expr)*".into());
    rule("and_expr", "rel_expr (NL? \"&&\" rel_expr)*".into());
    rule(
        "rel_expr",
        "add_expr (NL? (\"==\" | \"!=\" | \"<\" | \"<=\" | \">\" | \">=\" | \"in\") add_expr)*"
            .into(),
    );
    rule(
        "add_expr",
        "mul_expr (NL? (\"+\" | \"-\") mul_expr)*".into(),
    );
    rule(
        "mul_expr",
        "unary (NL? (\"*\" | \"/\" | \"%\") unary)*".into(),
    );
    rule("unary", "(\"!\" | \"-\")* member".into());
    rule(
        "member",
        "primary (\".\" IDENT (\"(\" cel_args? \")\")? | \"[\" cel \"]\")*".into(),
    );
    rule(
        "primary",
        "IDENT (\"(\" cel_args? \")\")? | \"(\" cel \")\" | \"[\" cel_args? \"]\" | \"{\" (cel \":\" cel (\",\" cel \":\" cel)*)? \"}\" | STRING | NUMBER | KIND".into(),
    );
    rule("cel_args", "cel (\",\" cel)*".into());

    // Terminals.
    g.push_str("IDENT: /[a-z][A-Za-z0-9_]*/\n");
    g.push_str("KIND: /[A-Z][A-Za-z0-9_]*/\n");
    g.push_str("INT: /[0-9]+/\n");
    g.push_str("NUMBER: /[0-9]+(\\.[0-9]+)?/\n");
    g.push_str("STRING: /\"([^\"\\\\\\n]|\\\\.)*\"/\n");
    g.push_str("NL: /(\\r?\\n[ \\t]*)+/\n");
    g.push_str("%ignore /[ \\t]+/\n");
    g
}
