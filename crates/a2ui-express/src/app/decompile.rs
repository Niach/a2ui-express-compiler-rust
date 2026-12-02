//! Format 7 IR back to `.express` source: the inverse of the lowering, so
//! `compile_app(decompile_app(ir))` gives `ir` again. Port and action
//! arguments are written named (no param order needed); a hoisted
//! temporary (`_n` bound right before the `for` or the branch value that
//! reads it) is written back inline.

use serde_json::{Map, Value};

use super::lex::quote;
use super::{AppError, AppOptions};
use crate::decompile::{DecompileOptions, decompile};

type Obj = Map<String, Value>;

/// Writes a format 7 envelope (or a bare `{body}`) as one `.express` file.
/// Screens (`templates`) need `options.screens` for their catalogs.
pub fn decompile_app(ir: &Value, options: &AppOptions<'_>) -> Result<String, AppError> {
    let env = ir
        .as_object()
        .ok_or_else(|| AppError::ir("the IR is a JSON object"))?;
    let empty = Obj::new();
    let body = match env.get("body") {
        Some(Value::Object(b)) => b,
        Some(_) => return Err(AppError::ir("`body` is an object")),
        None => &empty,
    };
    let mut out = Vec::<String>::new();
    if let Some(id) = env.get("id").and_then(Value::as_str) {
        let mut props = Vec::new();
        for (key, word) in [
            ("name", "name"),
            ("packageVersion", "version"),
            ("description", "description"),
            ("requires", "requires"),
            ("icon", "icon"),
        ] {
            if let Some(v) = env.get(key) {
                props.push(format!("{word}: {}", literal(v, true)));
            }
        }
        out.push(format!("app {} {{ {} }}", quote(id), props.join(", ")));
    }
    if let Some(records) = obj(body, "records")? {
        for (kind, rec) in records {
            out.push(record(kind, rec)?);
        }
    }
    if let Some(fns) = obj(body, "fns")? {
        for (name, f) in fns {
            out.push(format!(
                "fn {name}({}): {} = {}",
                params(&f["params"])?,
                s(&f["result"])?,
                s(&f["expr"])?
            ));
        }
    }
    if let Some(invs) = body.get("invariants").and_then(Value::as_array) {
        for inv in invs {
            let name = s(&inv["name"])?;
            if let Some(tr) = inv.get("transition") {
                let edges: Vec<String> = tr["edges"]
                    .as_array()
                    .ok_or_else(|| AppError::ir("transition edges are a list"))?
                    .iter()
                    .map(|e| Ok(format!("{} -> {}", s(&e[0])?, s(&e[1])?)))
                    .collect::<Result<_, AppError>>()?;
                out.push(format!(
                    "invariant {name}: transition({})",
                    edges.join(", ")
                ));
            } else {
                out.push(format!("invariant {name}: {}", s(&inv["expr"])?));
            }
        }
    }
    if let Some(ports) = obj(body, "ports")? {
        for (name, p) in ports {
            if p["kind"] == "app" && p.get("target").is_some() {
                let t = &p["target"];
                let mut names: Vec<String> = Vec::new();
                for key in ["records", "actions"] {
                    for n in p["imports"][key].as_array().into_iter().flatten() {
                        names.push(s(n)?.to_string());
                    }
                }
                out.push(format!(
                    "uses-app {} @{} ({})",
                    quote(s(&t["id"])?),
                    t["major"],
                    names.join(", ")
                ));
                continue;
            }
            let mut items: Vec<String> = Vec::new();
            for op in p["ops"].as_array().into_iter().flatten() {
                items.push(s(op)?.to_string());
            }
            for (k, v) in p
                .get("scope")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                items.push(format!("{k}: {}", literal(v, false)));
            }
            let opt = if p["optional"] == true { "?" } else { "" };
            let mut line = format!("port {name}{opt}: {}({})", s(&p["kind"])?, items.join(", "));
            if let Some(why) = p.get("why").and_then(Value::as_str) {
                line.push_str(&format!(" why {}", quote(why)));
            }
            out.push(line);
        }
    }
    if let Some(actions) = obj(body, "actions")? {
        for (name, a) in actions {
            out.push(action(name, a)?);
        }
    }
    if let Some(tests) = body.get("tests").and_then(Value::as_array) {
        for t in tests {
            out.push(test(t)?);
        }
    }
    if let Some(templates) = obj(body, "templates")? {
        let compiler = options
            .screens
            .ok_or_else(|| AppError::ir("templates need the catalogs to decompile against"))?;
        let catalog_id = compiler
            .catalogs()
            .surface_catalog_id()
            .unwrap_or_default()
            .to_string();
        for (id, t) in templates {
            let mut cs = Obj::new();
            cs.insert("surfaceId".into(), Value::String(id.clone()));
            cs.insert("catalogId".into(), Value::String(catalog_id.clone()));
            cs.insert("components".into(), t["components"].clone());
            if let Some(d) = t.get("data") {
                cs.insert("dataModel".into(), d.clone());
            }
            let msg = serde_json::json!({"version": "1.0", "createSurface": cs});
            let text = decompile(
                compiler.catalogs(),
                &[msg],
                &DecompileOptions {
                    keyword_args: true,
                    ..Default::default()
                },
            )
            .map_err(|e| AppError::ir(e.to_string()))?;
            out.push(text.trim_end().to_string());
        }
    }
    // One-line declarations stay together; a multi-line one stands apart.
    let mut text = String::new();
    for (i, piece) in out.iter().enumerate() {
        if i > 0 {
            let apart = piece.contains('\n') || out[i - 1].contains('\n');
            text.push_str(if apart { "\n\n" } else { "\n" });
        }
        text.push_str(piece);
    }
    text.push('\n');
    Ok(text)
}

fn obj<'a>(body: &'a Obj, key: &str) -> Result<Option<&'a Obj>, AppError> {
    match body.get(key) {
        None => Ok(None),
        Some(Value::Object(m)) => Ok(Some(m)),
        Some(_) => Err(AppError::ir(format!("`{key}` is an object"))),
    }
}

fn s(v: &Value) -> Result<&str, AppError> {
    v.as_str()
        .ok_or_else(|| AppError::ir(format!("expected a string, found {v}")))
}

/// A JSON value as a source literal. `bare` writes plain identifier
/// strings without quotes (lists of port kinds, enum names).
fn literal(v: &Value, bare: bool) -> String {
    match v {
        Value::String(t) if bare && is_ident(t) => t.clone(),
        Value::String(t) => quote(t),
        Value::Array(a) => format!(
            "[{}]",
            a.iter()
                .map(|x| literal(x, bare))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, x)| format!(
                    "{}: {}",
                    if is_name(k) { k.clone() } else { quote(k) },
                    literal(x, false)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => other.to_string(),
    }
}

/// A bare (dotted) name the lexer reads back as the same string.
fn is_ident(t: &str) -> bool {
    !matches!(t, "true" | "false" | "null")
        && t.split('.').all(|part| {
            let mut c = part.chars();
            c.next().is_some_and(|f| f.is_ascii_lowercase())
                && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
        })
}

fn is_name(t: &str) -> bool {
    let mut c = t.chars();
    c.next().is_some_and(|f| f.is_alphabetic() || f == '_')
        && c.all(|x| x.is_alphanumeric() || x == '_')
}

/// A field default in source form: by its type.
fn default_literal(ty: &str, v: &Value) -> String {
    let base = ty.strip_suffix('?').unwrap_or(ty);
    match v {
        Value::String(t) if base == "Dec" || base == "Money" => t.clone(),
        Value::String(t) if base.starts_with("enum(") => t.clone(),
        Value::Array(items) => {
            let inner = base
                .strip_prefix("List<")
                .and_then(|x| x.strip_suffix('>'))
                .unwrap_or("");
            format!(
                "[{}]",
                items
                    .iter()
                    .map(|i| default_literal(inner, i))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        other => literal(other, false),
    }
}

fn labels(v: &Value) -> Result<String, AppError> {
    let items: Vec<String> = v
        .as_array()
        .ok_or_else(|| AppError::ir("labels are a list"))?
        .iter()
        .map(|l| s(l).map(quote))
        .collect::<Result<_, _>>()?;
    Ok(format!("@labels({})", items.join(", ")))
}

fn record(kind: &str, rec: &Value) -> Result<String, AppError> {
    let mut head = format!("record {kind}");
    if let Some(sync) = rec.get("sync").and_then(Value::as_str) {
        head.push_str(&format!(" @sync({sync})"));
    }
    if rec["singleton"] == true {
        head.push_str(" @singleton");
    }
    if let Some(l) = rec.get("labels") {
        head.push(' ');
        head.push_str(&labels(l)?);
    }
    let fields = rec["fields"]
        .as_object()
        .ok_or_else(|| AppError::ir(format!("record {kind} has no fields object")))?;
    let mut items = Vec::new();
    for (name, f) in fields {
        let ty = s(&f["type"])?;
        let mut item = format!("{name}: {ty}");
        match f.get("unique").and_then(Value::as_str) {
            Some("all") => item.push_str(" @unique"),
            Some(_) => item.push_str(" @unique?"),
            None => {}
        }
        if let Some(m) = f.get("max") {
            item.push_str(&format!(" @max({m})"));
        }
        if let Some(l) = f.get("labels") {
            item.push(' ');
            item.push_str(&labels(l)?);
        }
        if let Some(c) = f.get("computed") {
            item.push_str(&format!(" = computed {}", s(c)?));
        } else if let Some(d) = f.get("default") {
            item.push_str(&format!(" = {}", default_literal(ty, d)));
        }
        items.push(item);
    }
    let one = format!("{head} {{ {} }}", items.join(", "));
    if one.len() <= 100 {
        return Ok(one);
    }
    Ok(format!("{head} {{\n  {}\n}}", items.join(",\n  ")))
}

fn params(v: &Value) -> Result<String, AppError> {
    let mut out = Vec::new();
    for p in v
        .as_array()
        .ok_or_else(|| AppError::ir("params are a list"))?
    {
        let mut item = format!("{}: {}", s(&p["name"])?, s(&p["type"])?);
        if let Some(m) = p.get("max") {
            item.push_str(&format!(" @max({m})"));
        }
        out.push(item);
    }
    Ok(out.join(", "))
}

fn action(name: &str, a: &Value) -> Result<String, AppError> {
    let mut out = format!("action {name}({})", params(&a["params"])?);
    if let Some(r) = a.get("requires") {
        out.push_str(&format!("\n  requires {}", s(r)?));
    }
    let uses: Vec<&str> = a["uses"]
        .as_array()
        .into_iter()
        .flatten()
        .map(s)
        .collect::<Result<_, _>>()?;
    out.push_str(&format!("\n  uses [{}]", uses.join(", ")));
    for t in a.get("on").and_then(Value::as_array).into_iter().flatten() {
        let trig = if let Some(x) = t.get("schedule") {
            format!("schedule({})", quote(s(x)?))
        } else if let Some(x) = t.get("event") {
            match t.get("debounce") {
                Some(d) => format!("event({}, debounce: {})", quote(s(x)?), quote(s(d)?)),
                None => format!("event({})", quote(s(x)?)),
            }
        } else if let Some(x) = t.get("webhook") {
            s(x)?.to_string()
        } else if let Some(r) = t.get("record") {
            format!("record({}, {})", s(&r["kind"])?, s(&r["change"])?)
        } else {
            return Err(AppError::ir(format!("action {name}: unknown trigger {t}")));
        };
        out.push_str(&format!("\n  on {trig}"));
    }
    if let Some(e) = a.get("expose") {
        match e.get("description").and_then(Value::as_str) {
            Some(d) => out.push_str(&format!("\n  expose {}", quote(d))),
            None => out.push_str("\n  expose"),
        }
    }
    out.push_str("\n{\n");
    steps(&a["steps"], 1, &mut out)?;
    out.push('}');
    if let Some(e) = a.get("ensures") {
        out.push_str(&format!("\nensures {}", s(e)?));
    }
    Ok(out)
}

fn args(v: &Value) -> Result<String, AppError> {
    let m = v
        .as_object()
        .ok_or_else(|| AppError::ir("args are an object"))?;
    let items: Vec<String> = m
        .iter()
        .map(|(k, e)| Ok(format!("{k}: {}", s(e)?)))
        .collect::<Result<_, AppError>>()?;
    Ok(items.join(", "))
}

fn port_call(step: &Value) -> Result<String, AppError> {
    Ok(format!(
        "{}.{}({})",
        s(&step["port"])?,
        s(&step["call"])?,
        args(&step["args"])?
    ))
}

fn cel_fields(v: &Value) -> Result<String, AppError> {
    let m = v
        .as_object()
        .ok_or_else(|| AppError::ir("fields are an object"))?;
    if m.is_empty() {
        return Ok("{}".into());
    }
    let items: Vec<String> = m
        .iter()
        .map(|(k, e)| Ok(format!("{k}: {}", s(e)?)))
        .collect::<Result<_, AppError>>()?;
    Ok(format!("{{ {} }}", items.join(", ")))
}

/// Whether `step` is a hoisted temporary read only by `next` (a `for` over it).
fn hoisted_into_for(step: &Value, next: Option<&Value>) -> bool {
    let (Some(tmp), Some(next)) = (step.get("let").and_then(Value::as_str), next) else {
        return false;
    };
    step["op"] == "port" && tmp.starts_with('_') && next["op"] == "for" && next["in"] == tmp
}

fn steps(list: &Value, depth: usize, out: &mut String) -> Result<(), AppError> {
    let items = list
        .as_array()
        .ok_or_else(|| AppError::ir("steps are a list"))?;
    let pad = "  ".repeat(depth);
    let mut i = 0;
    while i < items.len() {
        let st = &items[i];
        if hoisted_into_for(st, items.get(i + 1)) {
            let f = &items[i + 1];
            out.push_str(&format!("{pad}{}\n", for_head(f, &port_call(st)?)?));
            steps(&f["steps"], depth + 1, out)?;
            out.push_str(&format!("{pad}}}\n"));
            i += 2;
            continue;
        }
        out.push_str(&pad);
        out.push_str(&step(st, depth)?);
        out.push('\n');
        i += 1;
    }
    Ok(())
}

fn for_head(f: &Value, source: &str) -> Result<String, AppError> {
    let mut head = format!("for {} in {source}", s(&f["var"])?);
    if let Some(w) = f.get("where") {
        head.push_str(&format!(" where {}", s(w)?));
    }
    head.push_str(" {");
    Ok(head)
}

fn step(st: &Value, depth: usize) -> Result<String, AppError> {
    let pad = "  ".repeat(depth);
    let op = s(&st["op"])?;
    Ok(match op {
        "let" => {
            let mut head = format!("let {}", s(&st["name"])?);
            if let Some(t) = st.get("type") {
                head.push_str(&format!(": {}", s(t)?));
            }
            if let Some(e) = st.get("expr") {
                format!("{head} = {}", s(e)?)
            } else if let Some(q) = st.get("query") {
                let mut parts = vec![s(&q["kind"])?.to_string()];
                if let Some(w) = q.get("where") {
                    parts.push(format!("where: {}", s(w)?));
                }
                for o in q
                    .get("orderBy")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let desc = if o["desc"] == true { " desc" } else { "" };
                    parts.push(format!("orderBy: {}{desc}", s(&o["field"])?));
                }
                parts.push(format!("limit: {}", q["limit"]));
                format!("{head} = query({})", parts.join(", "))
            } else if let Some(k) = st.get("singleton") {
                format!("{head} = singleton({})", s(k)?)
            } else if let Some(c) = st.get("if") {
                format!(
                    "{head} = if {} {} else {}",
                    s(&c["cond"])?,
                    branch(&c["then"], depth)?,
                    branch(&c["else"], depth)?
                )
            } else {
                return Err(AppError::ir("a let binds expr, query, singleton or if"));
            }
        }
        "require" => match st.get("else") {
            Some(e) => format!("require {} else {}", s(&st["expr"])?, s(e)?),
            None => format!("require {}", s(&st["expr"])?),
        },
        "set" => format!(
            "set {}.{} = {}",
            s(&st["target"])?,
            s(&st["field"])?,
            s(&st["expr"])?
        ),
        "insert" => {
            let bind = match st.get("let") {
                Some(l) => format!("let {} = ", s(l)?),
                None => String::new(),
            };
            let head = match st.get("by").and_then(Value::as_array) {
                Some(by) => {
                    let by: Vec<&str> = by.iter().map(s).collect::<Result<_, _>>()?;
                    format!("upsert {} by {}", s(&st["kind"])?, by.join(", "))
                }
                None => format!("insert {}", s(&st["kind"])?),
            };
            format!("{bind}{head} {}", cel_fields(&st["fields"])?)
        }
        "update" => format!(
            "update {} with {}",
            s(&st["target"])?,
            cel_fields(&st["fields"])?
        ),
        "delete" => format!("delete {}", s(&st["target"])?),
        "port" => match st.get("let") {
            Some(l) => format!("let {} = {}", s(l)?, port_call(st)?),
            None => port_call(st)?,
        },
        "call" => {
            let callee = match st.get("port") {
                Some(p) => format!("{}.{}", s(p)?, s(&st["action"])?),
                None => s(&st["action"])?.to_string(),
            };
            format!("call {callee}({})", args(&st["args"])?)
        }
        "for" => {
            let mut text = for_head(st, s(&st["in"])?)?;
            text.push('\n');
            steps(&st["steps"], depth + 1, &mut text)?;
            text.push_str(&format!("{pad}}}"));
            text
        }
        "if" => {
            let mut text = format!("if {} {{\n", s(&st["cond"])?);
            steps(&st["then"], depth + 1, &mut text)?;
            text.push_str(&format!("{pad}}}"));
            if let Some(e) = st.get("else") {
                let list = e.as_array().ok_or_else(|| AppError::ir("else is a list"))?;
                if list.len() == 1 && list[0]["op"] == "if" {
                    text.push_str(&format!(" else {}", step(&list[0], depth)?));
                } else {
                    text.push_str(" else {\n");
                    steps(e, depth + 1, &mut text)?;
                    text.push_str(&format!("{pad}}}"));
                }
            }
            text
        }
        "declassify" => {
            let drop: Vec<String> = st["drop"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| s(l).map(quote))
                .collect::<Result<_, _>>()?;
            format!(
                "declassify {} = {} drop({})",
                s(&st["name"])?,
                s(&st["expr"])?,
                drop.join(", ")
            )
        }
        other => return Err(AppError::ir(format!("unknown step op `{other}`"))),
    })
}

fn branch(b: &Value, depth: usize) -> Result<String, AppError> {
    let list = b["steps"]
        .as_array()
        .ok_or_else(|| AppError::ir("a branch has steps"))?;
    let value = s(&b["value"])?;
    let (body, value) = match list.last() {
        Some(last) if last["op"] == "port" && last["let"] == value && value.starts_with('_') => {
            (&list[..list.len() - 1], port_call(last)?)
        }
        _ => (&list[..], value.to_string()),
    };
    if body.is_empty() {
        return Ok(format!("{{ {value} }}"));
    }
    let pad = "  ".repeat(depth + 1);
    let mut text = String::from("{\n");
    steps(&Value::Array(body.to_vec()), depth + 1, &mut text)?;
    text.push_str(&format!("{pad}{value}\n{}}}", "  ".repeat(depth)));
    Ok(text)
}

fn test(t: &Value) -> Result<String, AppError> {
    let mut out = format!("test {} {{\n", quote(s(&t["name"])?));
    for (kind, recs) in t
        .get("given")
        .and_then(|g| g.get("state"))
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        for r in recs.as_array().into_iter().flatten() {
            out.push_str(&format!("  given {kind} {}\n", literal(r, false)));
        }
    }
    let run = &t["run"];
    let a: Vec<String> = run["args"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| format!("{k}: {}", literal(v, false)))
        .collect();
    let mut mods = String::new();
    if let Some(now) = run.get("now").and_then(Value::as_str) {
        mods.push_str(&format!(" at {}", quote(now)));
    }
    if let Some(o) = run.get("origin").and_then(Value::as_str) {
        mods.push_str(&format!(" as {o}"));
    }
    if let Some(r) = run.get("rand").and_then(Value::as_str) {
        mods.push_str(&format!(" rand {}", quote(r)));
    }
    out.push_str(&format!(
        "  run {}({}){mods}\n",
        s(&run["action"])?,
        a.join(", ")
    ));
    for i in run
        .get("inputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        out.push_str(&format!(
            "  port {}.{} -> {}\n",
            s(&i["port"])?,
            s(&i["op"])?,
            literal(&i["result"], false)
        ));
    }
    let e = &t["expect"];
    if e["outcome"] == "rolledBack" {
        out.push_str(&format!("  expect rollback {}\n", quote(s(&e["code"])?)));
    }
    if e["outcome"] == "refused" {
        out.push_str(&format!("  expect refused {}\n", quote(s(&e["code"])?)));
    }
    for f in e
        .get("effects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        out.push_str(&format!(
            "  expect effect {}.{} {}\n",
            s(&f["port"])?,
            s(&f["op"])?,
            literal(&f["args"], false)
        ));
    }
    for c in e
        .get("checks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        out.push_str(&format!("  expect {}\n", s(c)?));
    }
    out.push('}');
    Ok(out)
}
