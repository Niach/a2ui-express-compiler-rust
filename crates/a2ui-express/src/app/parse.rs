//! The `.express` declarations and steps, lowered straight to the IR.
//!
//! One recursive-descent pass over the tokens builds the JSON; what needs
//! the whole file (positional arguments named by a callee declared further
//! down, a transition's enum field) is fixed up at the end.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::lex::{Lines, Tok, Token, lex};
use super::{AppError, AppOptions, ENGINE, FORMAT, FORMAT_VERSION, builtin_port_kinds};

type Obj = Map<String, Value>;

/// The key a pending argument list is parked under until fixup.
const FIX: &str = "\u{0}fix";

const STEP_WORDS: &[&str] = &[
    "let",
    "require",
    "set",
    "insert",
    "upsert",
    "update",
    "delete",
    "call",
    "for",
    "if",
    "declassify",
];

/// A callee whose positional arguments are named at the end.
enum Callee {
    Port {
        port: String,
        op: String,
    },
    Action {
        app: Option<String>,
        action: String,
    },
    /// A test's `run` (the values are JSON, not CEL).
    TestRun {
        action: String,
    },
}

struct PendingArg {
    name: Option<String>,
    value: Value,
    line: u32,
    column: u32,
}

struct Fixup {
    callee: Callee,
    args: Vec<PendingArg>,
}

struct Transition {
    index: usize,
    kind: String,
    states: Vec<String>,
    line: u32,
    column: u32,
}

/// A literal as written (typed only once the field's type is known).
#[derive(Debug, Clone)]
enum Lit {
    Str(String),
    Num(String),
    Bool(bool),
    Null,
    Name(String),
    List(Vec<Lit>),
    Obj(Vec<(String, Lit)>),
}

pub(crate) struct Parser<'s> {
    src: &'s str,
    toks: Vec<Token>,
    pos: usize,
    lines: Lines,
    options: AppOptions<'s>,
    kinds: Value,
    /// Port names declared anywhere in the file (pre-scanned).
    file_ports: HashSet<String>,
    /// The current action's `uses`.
    action_uses: Vec<String>,
    /// Port name -> port kind.
    port_kind: HashMap<String, String>,
    /// Local action name -> its param names.
    action_params: HashMap<String, Vec<String>>,
    fixups: Vec<Fixup>,
    transitions: Vec<Transition>,
    hoist: usize,
    envelope: Obj,
    records: Obj,
    fns: Obj,
    invariants: Vec<Value>,
    ports: Obj,
    actions: Obj,
    tests: Vec<Value>,
    uses: Vec<Value>,
    screens: Vec<(usize, usize)>,
}

impl<'s> Parser<'s> {
    pub fn new(src: &'s str, options: &AppOptions<'s>) -> Result<Self, AppError> {
        let toks = lex(src)?;
        let mut kinds = builtin_port_kinds();
        if let (Some(Value::Object(extra)), Value::Object(all)) = (options.port_kinds, &mut kinds) {
            for (k, v) in extra {
                all.insert(k.clone(), v.clone());
            }
        }
        let mut p = Parser {
            src,
            toks,
            pos: 0,
            lines: Lines::new(src),
            options: *options,
            kinds,
            file_ports: HashSet::new(),
            action_uses: Vec::new(),
            port_kind: HashMap::new(),
            action_params: HashMap::new(),
            fixups: Vec::new(),
            transitions: Vec::new(),
            hoist: 0,
            envelope: Obj::new(),
            records: Obj::new(),
            fns: Obj::new(),
            invariants: Vec::new(),
            ports: Obj::new(),
            actions: Obj::new(),
            tests: Vec::new(),
            uses: Vec::new(),
            screens: Vec::new(),
        };
        p.prescan();
        Ok(p)
    }

    // ---- tokens -------------------------------------------------------

    fn tok(&self) -> &Token {
        &self.toks[self.pos]
    }

    fn peek(&self, n: usize) -> &Token {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn err_at(&self, t: &Token, code: &str, message: impl Into<String>) -> AppError {
        AppError::new(code, message, t.line, t.column)
    }

    fn syntax(&self, message: impl Into<String>) -> AppError {
        let t = self.tok();
        let what = describe(t);
        self.err_at(t, "syntax", format!("{}, found {what}", message.into()))
    }

    fn at_punct(&self, p: &str) -> bool {
        self.tok().is_punct(p)
    }

    fn at_word(&self, w: &str) -> bool {
        self.tok().is_ident(w)
    }

    fn eat_punct(&mut self, p: &str) -> bool {
        if self.at_punct(p) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_word(&mut self, w: &str) -> bool {
        if self.at_word(w) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, p: &str) -> Result<Token, AppError> {
        if self.at_punct(p) {
            Ok(self.bump())
        } else {
            Err(self.syntax(format!("expected `{p}`")))
        }
    }

    fn expect_word(&mut self, w: &str) -> Result<Token, AppError> {
        if self.at_word(w) {
            Ok(self.bump())
        } else {
            Err(self.syntax(format!("expected `{w}`")))
        }
    }

    fn ident(&mut self) -> Result<String, AppError> {
        match &self.tok().tok {
            Tok::Ident(w) => {
                let w = w.clone();
                self.bump();
                Ok(w)
            }
            _ => Err(self.syntax("expected a name")),
        }
    }

    fn kind(&mut self) -> Result<String, AppError> {
        match &self.tok().tok {
            Tok::Kind(w) => {
                let w = w.clone();
                self.bump();
                Ok(w)
            }
            _ => Err(self.syntax("expected a record kind")),
        }
    }

    fn string(&mut self) -> Result<String, AppError> {
        match &self.tok().tok {
            Tok::Str(s) => {
                let s = s.clone();
                self.bump();
                Ok(s)
            }
            _ => Err(self.syntax("expected a string")),
        }
    }

    fn int(&mut self) -> Result<u64, AppError> {
        let t = self.tok().clone();
        match &t.tok {
            Tok::Num(n) => {
                let v = n
                    .parse::<u64>()
                    .map_err(|_| self.err_at(&t, "syntax", "expected an integer"))?;
                self.bump();
                Ok(v)
            }
            _ => Err(self.syntax("expected an integer")),
        }
    }

    /// `a.b.c` (an op name or a port kind).
    fn dotted(&mut self) -> Result<String, AppError> {
        let mut s = self.ident()?;
        while self.at_punct(".") && matches!(self.peek(1).tok, Tok::Ident(_)) {
            self.bump();
            s.push('.');
            s.push_str(&self.ident()?);
        }
        Ok(s)
    }

    fn first_on_line(&self, i: usize) -> bool {
        i == 0 || self.toks[i].line > self.toks[i - 1].line
    }

    /// Whether a declaration starts at token `i`.
    fn decl_at(&self, i: usize) -> bool {
        let t = &self.toks[i];
        let Tok::Ident(w) = &t.tok else { return false };
        if !self.first_on_line(i) {
            return false;
        }
        let next = &self.toks[(i + 1).min(self.toks.len() - 1)];
        match w.as_str() {
            "uses" => {
                next.is_punct("-")
                    && next.start == t.end
                    && self.toks.get(i + 2).is_some_and(|a| a.is_ident("app"))
            }
            "app" | "record" | "fn" | "invariant" | "port" | "action" | "test" => {
                !next.is_punct("=") && !matches!(next.tok, Tok::Eof)
            }
            _ => false,
        }
    }

    fn prescan(&mut self) {
        for i in 0..self.toks.len() {
            if !self.decl_at(i) {
                continue;
            }
            let next = self.toks.get(i + 1).map(|t| t.tok.clone());
            if self.toks[i].is_ident("port") {
                if let Some(Tok::Ident(name)) = next {
                    self.file_ports.insert(name);
                }
            } else if self.toks[i].is_ident("uses") {
                if let Some(Tok::Str(id)) = self.toks.get(i + 3).map(|t| t.tok.clone()) {
                    self.file_ports.insert(id);
                }
            }
        }
    }

    // ---- CEL ----------------------------------------------------------

    /// Reads one CEL expression up to the token that closes it: an
    /// unmatched closer, a `,`, a `{` after an operand, a stop word after an
    /// operand, or a line break after a complete expression.
    fn cel(&mut self, stops: &[&str]) -> Result<String, AppError> {
        let start = self.pos;
        let mut open: Vec<usize> = Vec::new();
        loop {
            let depth = open.len();
            let t = &self.toks[self.pos];
            if matches!(t.tok, Tok::Eof) {
                break;
            }
            let prev = (self.pos > start).then(|| &self.toks[self.pos - 1]);
            let after_operand = prev.is_some_and(Token::ends_operand);
            if depth == 0 {
                if t.is_punct(")") || t.is_punct("]") || t.is_punct("}") || t.is_punct(",") {
                    break;
                }
                if t.is_punct("{") && after_operand {
                    break;
                }
                if after_operand && stops.iter().any(|w| t.is_ident(w)) {
                    break;
                }
                if after_operand && prev.is_some_and(|p| t.line > p.line) && !continues(t) {
                    break;
                }
                if !after_operand
                    && prev.is_some_and(|p| t.line > p.line)
                    && (self.decl_at(self.pos) || STEP_WORDS.iter().any(|w| t.is_ident(w)))
                {
                    break;
                }
            }
            match &t.tok {
                Tok::Punct("(" | "[" | "{") => open.push(self.pos),
                Tok::Punct(c @ (")" | "]" | "}")) => {
                    let opener = open.pop().unwrap_or(start);
                    let want = match self.toks[opener].tok {
                        Tok::Punct("(") => ")",
                        Tok::Punct("[") => "]",
                        _ => "}",
                    };
                    if *c != want {
                        let o = self.toks[opener].clone();
                        return Err(self.err_at(&o, "syntax", "unclosed bracket in expression"));
                    }
                }
                _ => {}
            }
            self.pos += 1;
        }
        if let Some(&o) = open.last() {
            let o = self.toks[o].clone();
            return Err(self.err_at(&o, "syntax", "unclosed bracket in expression"));
        }
        if self.pos == start {
            return Err(self.syntax("expected an expression"));
        }
        let last = &self.toks[self.pos - 1];
        if !last.ends_operand() {
            let (line, column) = self.lines.position(self.src, last.end);
            return Err(AppError::new(
                "syntax",
                "incomplete expression",
                line,
                column,
            ));
        }
        Ok(self.src[self.toks[start].start..last.end]
            .trim()
            .to_string())
    }

    // ---- types and literals --------------------------------------------

    fn ty(&mut self) -> Result<String, AppError> {
        let start = self.tok().clone();
        let bad = |p: &Self| {
            p.err_at(&start, "typeSyntax", "not a type (Int, Dec, Money, Text, Bool, Date, DateTime, File, enum(…), Ref<Kind>, List<T>, Kind, T?)")
        };
        let mut s = self.base_type().map_err(|_| bad(self))?;
        if self.eat_punct("?") {
            s.push('?');
            if self.at_punct("?") {
                return Err(bad(self));
            }
        }
        Ok(s)
    }

    fn base_type(&mut self) -> Result<String, ()> {
        match self.tok().tok.clone() {
            Tok::Kind(k) => {
                self.bump();
                match k.as_str() {
                    "Ref" => {
                        if !self.eat_punct("<") {
                            return Err(());
                        }
                        let Tok::Kind(inner) = self.tok().tok.clone() else {
                            return Err(());
                        };
                        if matches!(inner.as_str(), "Ref" | "List") {
                            return Err(());
                        }
                        self.bump();
                        if !self.eat_punct(">") {
                            return Err(());
                        }
                        Ok(format!("Ref<{inner}>"))
                    }
                    "List" => {
                        if !self.eat_punct("<") {
                            return Err(());
                        }
                        let mut inner = self.base_type()?;
                        if self.eat_punct("?") {
                            inner.push('?');
                        }
                        if !self.eat_punct(">") {
                            return Err(());
                        }
                        Ok(format!("List<{inner}>"))
                    }
                    _ if self.at_punct("<") => Err(()),
                    _ => Ok(k),
                }
            }
            Tok::Ident(w) if w == "enum" => {
                self.bump();
                if !self.eat_punct("(") {
                    return Err(());
                }
                let mut names = Vec::new();
                loop {
                    let Tok::Ident(n) = self.tok().tok.clone() else {
                        return Err(());
                    };
                    self.bump();
                    names.push(n);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                if !self.eat_punct(")") {
                    return Err(());
                }
                Ok(format!("enum({})", names.join(",")))
            }
            _ => Err(()),
        }
    }

    fn literal(&mut self) -> Result<Lit, AppError> {
        let t = self.tok().clone();
        let lit = match &t.tok {
            Tok::Str(s) => Lit::Str(s.clone()),
            Tok::Num(n) => Lit::Num(n.clone()),
            Tok::Punct("-") if matches!(self.peek(1).tok, Tok::Num(_)) => {
                self.bump();
                let Tok::Num(n) = &self.tok().tok else {
                    unreachable!()
                };
                Lit::Num(format!("-{n}"))
            }
            Tok::Ident(w) if w == "true" => Lit::Bool(true),
            Tok::Ident(w) if w == "false" => Lit::Bool(false),
            Tok::Ident(w) if w == "null" => Lit::Null,
            Tok::Ident(_) => return Ok(Lit::Name(self.dotted()?)),
            Tok::Kind(w) => Lit::Name(w.clone()),
            Tok::Punct("[") => {
                self.bump();
                let mut items = Vec::new();
                while !self.at_punct("]") {
                    items.push(self.literal()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct("]")?;
                return Ok(Lit::List(items));
            }
            Tok::Punct("{") => {
                self.bump();
                let mut items = Vec::new();
                while !self.at_punct("}") {
                    let key = match self.tok().tok.clone() {
                        Tok::Ident(k) | Tok::Kind(k) | Tok::Str(k) => {
                            self.bump();
                            k
                        }
                        _ => return Err(self.syntax("expected a key")),
                    };
                    self.expect_punct(":")?;
                    items.push((key, self.literal()?));
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct("}")?;
                return Ok(Lit::Obj(items));
            }
            _ => return Err(self.syntax("expected a literal")),
        };
        self.bump();
        Ok(lit)
    }

    fn json_literal(&mut self) -> Result<Value, AppError> {
        let t = self.tok().clone();
        let lit = self.literal()?;
        lit_json(&lit).ok_or_else(|| self.err_at(&t, "literal", "not a JSON number"))
    }

    // ---- the file -----------------------------------------------------

    pub fn file(mut self) -> Result<Value, AppError> {
        while !matches!(self.tok().tok, Tok::Eof) {
            if self.decl_at(self.pos) {
                self.decl()?;
                if !matches!(self.tok().tok, Tok::Eof) && !self.first_on_line(self.pos) {
                    return Err(self.syntax("expected a line break after the declaration"));
                }
            } else {
                self.screen_statement();
            }
        }
        self.finish()
    }

    fn screen_statement(&mut self) {
        let start = self.tok().start;
        let mut depth = 0i64;
        loop {
            match &self.tok().tok {
                Tok::Punct("(" | "[" | "{") => depth += 1,
                Tok::Punct(")" | "]" | "}") => depth -= 1,
                _ => {}
            }
            self.bump();
            if matches!(self.tok().tok, Tok::Eof) || (depth <= 0 && self.decl_at(self.pos)) {
                break;
            }
        }
        let end = self.toks[self.pos - 1].end;
        self.screens.push((start, end));
    }

    fn decl(&mut self) -> Result<(), AppError> {
        let t = self.tok().clone();
        let Tok::Ident(w) = &t.tok else {
            unreachable!()
        };
        match w.as_str() {
            "app" => self.app(),
            "record" => self.record(),
            "fn" => self.function(),
            "invariant" => self.invariant(),
            "port" => self.port(),
            "uses" => self.uses_app(),
            "action" => self.action(),
            "test" => self.test(),
            _ => unreachable!(),
        }
    }

    fn duplicate(&self, t: &Token, what: &str, name: &str) -> AppError {
        self.err_at(t, "duplicate", format!("{what} `{name}` is declared twice"))
    }

    fn app(&mut self) -> Result<(), AppError> {
        let t = self.bump();
        if self.envelope.contains_key("id") {
            return Err(self.err_at(&t, "duplicate", "one `app` declaration per file"));
        }
        let id = self.string()?;
        self.envelope.insert("id".into(), json!(id));
        self.expect_punct("{")?;
        while !self.at_punct("}") {
            let kt = self.tok().clone();
            let key = self.ident()?;
            self.expect_punct(":")?;
            let target =
                match key.as_str() {
                    "name" | "description" => key.clone(),
                    "version" => "packageVersion".into(),
                    "requires" | "icon" => key.clone(),
                    _ => return Err(self.err_at(
                        &kt,
                        "syntax",
                        format!(
                            "unknown app key `{key}` (name, version, requires, description, icon)"
                        ),
                    )),
                };
            let value = self.json_literal()?;
            if self.envelope.insert(target, value).is_some() {
                return Err(self.duplicate(&kt, "app key", &key));
            }
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct("}")?;
        Ok(())
    }

    fn labels(&mut self) -> Result<Value, AppError> {
        self.expect_punct("(")?;
        let mut out = Vec::new();
        loop {
            out.push(json!(self.string()?));
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(")")?;
        Ok(Value::Array(out))
    }

    fn record(&mut self) -> Result<(), AppError> {
        self.bump();
        let kt = self.tok().clone();
        let kind = self.kind()?;
        let mut rec = Obj::new();
        let mut fields = Obj::new();
        let mut sync = None;
        let mut singleton = false;
        let mut labels = None;
        while self.eat_punct("@") {
            let at = self.tok().clone();
            match self.ident()?.as_str() {
                "sync" => {
                    self.expect_punct("(")?;
                    let ct = self.tok().clone();
                    let class = self.ident()?;
                    if !matches!(class.as_str(), "local" | "mergeable" | "coordinated") {
                        return Err(self.err_at(
                            &ct,
                            "syntax",
                            "sync is local, mergeable or coordinated",
                        ));
                    }
                    self.expect_punct(")")?;
                    sync = Some(class);
                }
                "singleton" => singleton = true,
                "labels" => labels = Some(self.labels()?),
                other => {
                    return Err(self.err_at(
                        &at,
                        "syntax",
                        format!("unknown record annotation `@{other}`"),
                    ));
                }
            }
        }
        self.expect_punct("{")?;
        while !self.at_punct("}") {
            let ft = self.tok().clone();
            let name = self.ident()?;
            self.expect_punct(":")?;
            let ty = self.ty()?;
            let mut field = Obj::new();
            field.insert("type".into(), json!(ty));
            while self.eat_punct("@") {
                let at = self.tok().clone();
                match self.ident()?.as_str() {
                    "unique" => {
                        let mode = if self.eat_punct("?") {
                            "nonNull"
                        } else {
                            "all"
                        };
                        field.insert("unique".into(), json!(mode));
                    }
                    "max" => {
                        self.expect_punct("(")?;
                        field.insert("max".into(), json!(self.int()?));
                        self.expect_punct(")")?;
                    }
                    "labels" => {
                        let l = self.labels()?;
                        field.insert("labels".into(), l);
                    }
                    other => {
                        return Err(self.err_at(
                            &at,
                            "syntax",
                            format!("unknown field annotation `@{other}`"),
                        ));
                    }
                }
            }
            if self.eat_punct("=") {
                if self.eat_word("computed") {
                    field.insert("computed".into(), json!(self.cel(&[])?));
                } else {
                    let lt = self.tok().clone();
                    let lit = self.literal()?;
                    let value = default_json(&ty, &lit).ok_or_else(|| {
                        self.err_at(&lt, "literal", format!("not a `{ty}` literal"))
                    })?;
                    field.insert("default".into(), value);
                }
            }
            if fields.insert(name.clone(), Value::Object(field)).is_some() {
                return Err(self.duplicate(&ft, "field", &name));
            }
            if !self.eat_punct(",") && !self.first_on_line(self.pos) {
                break;
            }
        }
        self.expect_punct("}")?;
        rec.insert("fields".into(), Value::Object(fields));
        if let Some(s) = sync {
            rec.insert("sync".into(), json!(s));
        }
        if singleton {
            rec.insert("singleton".into(), json!(true));
        }
        if let Some(l) = labels {
            rec.insert("labels".into(), l);
        }
        if self
            .records
            .insert(kind.clone(), Value::Object(rec))
            .is_some()
        {
            return Err(self.duplicate(&kt, "record", &kind));
        }
        Ok(())
    }

    fn params(&mut self) -> Result<Vec<Value>, AppError> {
        self.expect_punct("(")?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        while !self.at_punct(")") {
            let pt = self.tok().clone();
            let name = self.ident()?;
            if !seen.insert(name.clone()) {
                return Err(self.duplicate(&pt, "param", &name));
            }
            self.expect_punct(":")?;
            let ty = self.ty()?;
            let mut p = Obj::new();
            p.insert("name".into(), json!(name));
            p.insert("type".into(), json!(ty));
            if self.eat_punct("@") {
                self.expect_word("max")?;
                self.expect_punct("(")?;
                p.insert("max".into(), json!(self.int()?));
                self.expect_punct(")")?;
            }
            out.push(Value::Object(p));
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(")")?;
        Ok(out)
    }

    fn function(&mut self) -> Result<(), AppError> {
        self.bump();
        let nt = self.tok().clone();
        let name = self.ident()?;
        let params = self.params()?;
        self.expect_punct(":")?;
        let result = self.ty()?;
        self.expect_punct("=")?;
        let expr = self.cel(&[])?;
        let f = json!({"params": params, "result": result, "expr": expr});
        if self.fns.insert(name.clone(), f).is_some() {
            return Err(self.duplicate(&nt, "fn", &name));
        }
        Ok(())
    }

    fn invariant(&mut self) -> Result<(), AppError> {
        self.bump();
        let kind = self.kind()?;
        self.expect_punct(".")?;
        let rule = self.ident()?;
        self.expect_punct(":")?;
        let name = format!("{kind}.{rule}");
        let t = self.tok().clone();
        if t.is_ident("transition") && self.peek(1).is_punct("(") {
            self.bump();
            self.bump();
            let mut edges = Vec::new();
            let mut states = Vec::new();
            loop {
                let a = self.ident()?;
                self.expect_punct("->")?;
                let b = self.ident()?;
                for s in [&a, &b] {
                    if !states.contains(s) {
                        states.push(s.clone());
                    }
                }
                edges.push(json!([a, b]));
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.expect_punct(")")?;
            self.transitions.push(Transition {
                index: self.invariants.len(),
                kind: kind.clone(),
                states,
                line: t.line,
                column: t.column,
            });
            self.invariants.push(
                json!({"name": name, "kind": kind, "transition": {"field": "", "edges": edges}}),
            );
        } else {
            let expr = self.cel(&[])?;
            self.invariants
                .push(json!({"name": name, "kind": kind, "expr": expr}));
        }
        Ok(())
    }

    fn port(&mut self) -> Result<(), AppError> {
        self.bump();
        let nt = self.tok().clone();
        let name = self.ident()?;
        let optional = self.eat_punct("?");
        self.expect_punct(":")?;
        let kind = self.dotted()?;
        self.expect_punct("(")?;
        let mut ops = Vec::new();
        let mut scope = Obj::new();
        while !self.at_punct(")") {
            if matches!(self.tok().tok, Tok::Ident(_)) && self.peek(1).is_punct(":") {
                let kt = self.tok().clone();
                let key = self.ident()?;
                self.bump();
                let v = self.json_literal()?;
                if scope.insert(key.clone(), v).is_some() {
                    return Err(self.duplicate(&kt, "scope key", &key));
                }
            } else {
                if !scope.is_empty() {
                    return Err(self.syntax("ops come before scope keys"));
                }
                let op = self.dotted()?;
                if !ops.contains(&json!(op)) {
                    ops.push(json!(op));
                }
            }
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(")")?;
        let mut p = Obj::new();
        p.insert("kind".into(), json!(kind));
        p.insert("ops".into(), Value::Array(ops));
        p.insert("scope".into(), Value::Object(scope));
        if optional {
            p.insert("optional".into(), json!(true));
        }
        if self.eat_word("why") {
            p.insert("why".into(), json!(self.string()?));
        }
        self.port_kind.insert(name.clone(), kind);
        if self.ports.insert(name.clone(), Value::Object(p)).is_some() {
            return Err(self.duplicate(&nt, "port", &name));
        }
        Ok(())
    }

    fn uses_app(&mut self) -> Result<(), AppError> {
        self.bump();
        self.bump();
        self.bump();
        let it = self.tok().clone();
        let id = self.string()?;
        let major_src = if self.eat_punct("@") {
            Some(self.int()?)
        } else {
            None
        };
        self.expect_punct("(")?;
        let mut records = Vec::new();
        let mut actions = Vec::new();
        loop {
            match self.tok().tok.clone() {
                Tok::Kind(k) => records.push(json!(k)),
                Tok::Ident(a) => actions.push(json!(a)),
                _ => return Err(self.syntax("expected a record kind or an action")),
            }
            self.bump();
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(")")?;
        if !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(self.err_at(
                &it,
                "unresolvedApp",
                format!("`{id}` is no port name: an app used here needs an id without `-`"),
            ));
        }
        let resolved = self.options.resolved.and_then(|r| r.get(&id));
        let Some(hash) = resolved.and_then(|r| r.get("hash")).and_then(Value::as_str) else {
            return Err(self.err_at(
                &it,
                "unresolvedApp",
                format!("app `{id}` is not installed or resolved (its hash pins it)"),
            ));
        };
        let major = match (
            major_src,
            resolved
                .and_then(|r| r.get("major"))
                .and_then(Value::as_u64),
        ) {
            (Some(a), Some(b)) if a != b => {
                return Err(self.err_at(
                    &it,
                    "unresolvedApp",
                    format!("app `{id}` resolves to major {b}, not {a}"),
                ));
            }
            (Some(a), _) | (None, Some(a)) => a,
            (None, None) => 0,
        };
        let target = json!({"id": id, "major": major, "hash": hash});
        self.uses
            .push(json!({"kind": "app", "id": id, "major": major, "hash": hash}));
        self.port_kind.insert(id.clone(), "app".into());
        let p = json!({"kind": "app", "ops": [], "target": target, "imports": {"records": records, "actions": actions}});
        if self.ports.insert(id.clone(), p).is_some() {
            return Err(self.duplicate(&it, "port", &id));
        }
        Ok(())
    }

    fn action(&mut self) -> Result<(), AppError> {
        self.bump();
        let nt = self.tok().clone();
        let name = self.ident()?;
        let params = self.params()?;
        let param_names: Vec<String> = params
            .iter()
            .filter_map(|p| p["name"].as_str().map(String::from))
            .collect();
        if self
            .action_params
            .insert(name.clone(), param_names)
            .is_some()
        {
            return Err(self.duplicate(&nt, "action", &name));
        }
        let mut requires = None;
        let mut uses: Option<Vec<String>> = None;
        let mut on = Vec::new();
        let mut expose = None;
        loop {
            if self.eat_word("requires") {
                requires = Some(self.cel(&["uses", "on", "expose", "requires"])?);
            } else if self.eat_word("uses") {
                self.expect_punct("[")?;
                let mut list: Vec<String> = Vec::new();
                while !self.at_punct("]") {
                    let n = self.ident()?;
                    if !list.contains(&n) {
                        list.push(n);
                    }
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct("]")?;
                uses.get_or_insert_with(Vec::new).extend(list);
            } else if self.eat_word("on") {
                on.push(self.trigger()?);
            } else if self.eat_word("expose") {
                let mut e = Obj::new();
                if let Tok::Str(d) = self.tok().tok.clone() {
                    self.bump();
                    e.insert("description".into(), json!(d));
                }
                expose = Some(Value::Object(e));
            } else {
                break;
            }
        }
        self.action_uses = uses.clone().unwrap_or_default();
        self.hoist = 0;
        let steps = self.block()?;
        let mut a = Obj::new();
        a.insert("params".into(), Value::Array(params));
        if let Some(r) = requires {
            a.insert("requires".into(), json!(r));
        }
        a.insert("uses".into(), json!(uses.unwrap_or_default()));
        if !on.is_empty() {
            a.insert("on".into(), Value::Array(on));
        }
        if let Some(e) = expose {
            a.insert("expose".into(), e);
        }
        a.insert("steps".into(), Value::Array(steps));
        if self.eat_word("ensures") {
            a.insert("ensures".into(), json!(self.cel(&[])?));
        }
        self.action_uses.clear();
        self.actions.insert(name, Value::Object(a));
        Ok(())
    }

    fn trigger(&mut self) -> Result<Value, AppError> {
        let t = self.tok().clone();
        let word = self.ident()?;
        if !self.at_punct("(") {
            return Ok(json!({"webhook": word}));
        }
        self.bump();
        let out = match word.as_str() {
            "schedule" => json!({"schedule": self.string()?}),
            "event" => {
                let mut e = Obj::new();
                e.insert("event".into(), json!(self.string()?));
                if self.eat_punct(",") {
                    self.expect_word("debounce")?;
                    self.expect_punct(":")?;
                    e.insert("debounce".into(), json!(self.string()?));
                }
                Value::Object(e)
            }
            "record" => {
                let kind = self.kind()?;
                self.expect_punct(",")?;
                let ct = self.tok().clone();
                let change = self.ident()?;
                if !matches!(change.as_str(), "insert" | "update" | "delete") {
                    return Err(self.err_at(
                        &ct,
                        "syntax",
                        "a record trigger is insert, update or delete",
                    ));
                }
                json!({"record": {"kind": kind, "change": change}})
            }
            _ => {
                return Err(self.err_at(
                    &t,
                    "syntax",
                    "a trigger is schedule(…), event(…), record(…) or a webhook port",
                ));
            }
        };
        self.expect_punct(")")?;
        Ok(out)
    }

    // ---- steps --------------------------------------------------------

    fn block(&mut self) -> Result<Vec<Value>, AppError> {
        self.expect_punct("{")?;
        let mut steps = Vec::new();
        while !self.at_punct("}") {
            if matches!(self.tok().tok, Tok::Eof) {
                return Err(self.syntax("expected `}`"));
            }
            self.step(&mut steps)?;
        }
        self.bump();
        Ok(steps)
    }

    fn is_port(&self, name: &str) -> bool {
        self.file_ports.contains(name) || self.action_uses.iter().any(|u| u == name)
    }

    /// Whether `port.op(…)` starts here and is a whole expression.
    fn port_call_ahead(&self) -> bool {
        let Tok::Ident(name) = &self.tok().tok else {
            return false;
        };
        if !self.is_port(name) || !self.peek(1).is_punct(".") {
            return false;
        }
        let mut i = self.pos + 2;
        loop {
            if !matches!(self.toks[i].tok, Tok::Ident(_)) {
                return false;
            }
            i += 1;
            if self.toks[i].is_punct(".") {
                i += 1;
                continue;
            }
            break;
        }
        if !self.toks[i].is_punct("(") {
            return false;
        }
        let mut depth = 0;
        while i < self.toks.len() - 1 {
            match &self.toks[i].tok {
                Tok::Punct("(" | "[" | "{") => depth += 1,
                Tok::Punct(")" | "]" | "}") => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let close = &self.toks[i];
        let after = &self.toks[(i + 1).min(self.toks.len() - 1)];
        !(after.line == close.line && (continues(after) || after.is_punct("[")))
    }

    fn args(&mut self) -> Result<Vec<PendingArg>, AppError> {
        self.expect_punct("(")?;
        let mut out: Vec<PendingArg> = Vec::new();
        while !self.at_punct(")") {
            let t = self.tok().clone();
            let name = if matches!(t.tok, Tok::Ident(_)) && self.peek(1).is_punct(":") {
                let n = self.ident()?;
                self.bump();
                Some(n)
            } else {
                if out.iter().any(|a| a.name.is_some()) {
                    return Err(self.err_at(
                        &t,
                        "syntax",
                        "positional arguments come before named ones",
                    ));
                }
                None
            };
            let value = json!(self.cel(&[])?);
            out.push(PendingArg {
                name,
                value,
                line: t.line,
                column: t.column,
            });
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(")")?;
        Ok(out)
    }

    fn fixup(&mut self, callee: Callee, args: Vec<PendingArg>) -> Value {
        self.fixups.push(Fixup { callee, args });
        let mut m = Obj::new();
        m.insert(FIX.into(), json!(self.fixups.len() - 1));
        Value::Object(m)
    }

    /// `port.op(args)` as a step (without `let`).
    fn port_call(&mut self) -> Result<Obj, AppError> {
        let port = self.ident()?;
        self.expect_punct(".")?;
        let op = self.dotted()?;
        let args = self.args()?;
        let args = self.fixup(
            Callee::Port {
                port: port.clone(),
                op: op.clone(),
            },
            args,
        );
        let mut s = Obj::new();
        s.insert("op".into(), json!("port"));
        s.insert("port".into(), json!(port));
        s.insert("call".into(), json!(op));
        s.insert("args".into(), args);
        Ok(s)
    }

    /// Hoists a port call into `steps` and returns the temporary's name.
    fn hoisted(&mut self, steps: &mut Vec<Value>) -> Result<String, AppError> {
        let mut s = self.port_call()?;
        let name = format!("_{}", self.hoist);
        self.hoist += 1;
        s.insert("let".into(), json!(name));
        steps.push(Value::Object(s));
        Ok(name)
    }

    fn cel_fields(&mut self) -> Result<Obj, AppError> {
        self.expect_punct("{")?;
        let mut fields = Obj::new();
        while !self.at_punct("}") {
            let t = self.tok().clone();
            let name = self.ident()?;
            self.expect_punct(":")?;
            let e = self.cel(&[])?;
            if fields.insert(name.clone(), json!(e)).is_some() {
                return Err(self.duplicate(&t, "field", &name));
            }
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct("}")?;
        Ok(fields)
    }

    fn insert_step(&mut self, bind: Option<String>) -> Result<Value, AppError> {
        let upsert = self.at_word("upsert");
        self.bump();
        let kind = self.kind()?;
        let mut s = Obj::new();
        s.insert("op".into(), json!("insert"));
        s.insert("kind".into(), json!(kind));
        if upsert {
            self.expect_word("by")?;
            let mut by = vec![json!(self.ident()?)];
            while self.eat_punct(",") {
                by.push(json!(self.ident()?));
            }
            s.insert("by".into(), Value::Array(by));
        }
        s.insert("fields".into(), Value::Object(self.cel_fields()?));
        if let Some(b) = bind {
            s.insert("let".into(), json!(b));
        }
        Ok(Value::Object(s))
    }

    fn step(&mut self, steps: &mut Vec<Value>) -> Result<(), AppError> {
        let t = self.tok().clone();
        let Tok::Ident(word) = &t.tok else {
            return Err(self.syntax("expected a step"));
        };
        match word.as_str() {
            "let" => {
                self.bump();
                let name = self.ident()?;
                let ty = if self.eat_punct(":") {
                    Some(self.ty()?)
                } else {
                    None
                };
                self.expect_punct("=")?;
                if self.at_word("insert") || self.at_word("upsert") {
                    if ty.is_some() {
                        return Err(self.err_at(&t, "syntax", "an insert binding takes no type"));
                    }
                    let s = self.insert_step(Some(name))?;
                    steps.push(s);
                    return Ok(());
                }
                if self.port_call_ahead() {
                    if ty.is_some() {
                        return Err(self.err_at(
                            &t,
                            "syntax",
                            "a port result binding takes no type",
                        ));
                    }
                    let mut s = self.port_call()?;
                    s.insert("let".into(), json!(name));
                    steps.push(Value::Object(s));
                    return Ok(());
                }
                let mut s = Obj::new();
                s.insert("op".into(), json!("let"));
                s.insert("name".into(), json!(name));
                if let Some(ty) = ty {
                    s.insert("type".into(), json!(ty));
                }
                if self.at_word("query") && self.peek(1).is_punct("(") {
                    s.insert("query".into(), self.query()?);
                } else if self.at_word("singleton") && self.peek(1).is_punct("(") {
                    self.bump();
                    self.bump();
                    s.insert("singleton".into(), json!(self.kind()?));
                    self.expect_punct(")")?;
                } else if self.at_word("if") {
                    self.bump();
                    let cond = self.cel(&[])?;
                    let then = self.branch()?;
                    self.expect_word("else")?;
                    let otherwise = self.branch()?;
                    s.insert(
                        "if".into(),
                        json!({"cond": cond, "then": then, "else": otherwise}),
                    );
                } else {
                    s.insert("expr".into(), json!(self.cel(&[])?));
                }
                steps.push(Value::Object(s));
            }
            "require" => {
                self.bump();
                let e = self.cel(&["else"])?;
                let mut s = Obj::new();
                s.insert("op".into(), json!("require"));
                s.insert("expr".into(), json!(e));
                if self.eat_word("else") {
                    s.insert("else".into(), json!(self.cel(&[])?));
                }
                steps.push(Value::Object(s));
            }
            "set" => {
                self.bump();
                let target = self.ident()?;
                self.expect_punct(".")?;
                let field = self.ident()?;
                self.expect_punct("=")?;
                let e = self.cel(&[])?;
                steps.push(json!({"op": "set", "target": target, "field": field, "expr": e}));
            }
            "insert" | "upsert" => {
                let s = self.insert_step(None)?;
                steps.push(s);
            }
            "update" => {
                self.bump();
                let target = self.ident()?;
                self.expect_word("with")?;
                let fields = self.cel_fields()?;
                if fields.is_empty() {
                    return Err(self.err_at(&t, "syntax", "update names at least one field"));
                }
                steps.push(json!({"op": "update", "target": target, "fields": fields}));
            }
            "delete" => {
                self.bump();
                let target = self.ident()?;
                steps.push(json!({"op": "delete", "target": target}));
            }
            "call" => {
                self.bump();
                let first = self.ident()?;
                let (app, action) = if self.eat_punct(".") {
                    (Some(first), self.ident()?)
                } else {
                    (None, first)
                };
                let args = self.args()?;
                let args = self.fixup(
                    Callee::Action {
                        app: app.clone(),
                        action: action.clone(),
                    },
                    args,
                );
                let mut s = Obj::new();
                s.insert("op".into(), json!("call"));
                if let Some(a) = app {
                    s.insert("port".into(), json!(a));
                }
                s.insert("action".into(), json!(action));
                s.insert("args".into(), args);
                steps.push(Value::Object(s));
            }
            "for" => {
                self.bump();
                let var = self.ident()?;
                self.expect_word("in")?;
                let source = if self.port_call_ahead() {
                    self.hoisted(steps)?
                } else {
                    self.cel(&["where"])?
                };
                let mut s = Obj::new();
                s.insert("op".into(), json!("for"));
                s.insert("var".into(), json!(var));
                s.insert("in".into(), json!(source));
                if self.eat_word("where") {
                    s.insert("where".into(), json!(self.cel(&[])?));
                }
                s.insert("steps".into(), Value::Array(self.block()?));
                steps.push(Value::Object(s));
            }
            "if" => {
                let s = self.if_step()?;
                steps.push(s);
            }
            "declassify" => {
                self.bump();
                let name = self.ident()?;
                self.expect_punct("=")?;
                let e = self.cel(&["drop"])?;
                self.expect_word("drop")?;
                let drop = self.labels()?;
                steps.push(json!({"op": "declassify", "name": name, "expr": e, "drop": drop}));
            }
            _ if self.port_call_ahead() => {
                let s = self.port_call()?;
                steps.push(Value::Object(s));
            }
            _ => return Err(self.syntax("expected a step")),
        }
        Ok(())
    }

    fn if_step(&mut self) -> Result<Value, AppError> {
        self.bump();
        let cond = self.cel(&[])?;
        let then = self.block()?;
        let mut s = Obj::new();
        s.insert("op".into(), json!("if"));
        s.insert("cond".into(), json!(cond));
        s.insert("then".into(), Value::Array(then));
        if self.eat_word("else") {
            let otherwise = if self.at_punct("{") {
                self.block()?
            } else {
                let mut one = Vec::new();
                self.step(&mut one)?;
                one
            };
            s.insert("else".into(), Value::Array(otherwise));
        }
        Ok(Value::Object(s))
    }

    /// `{ steps… value }` of a `let x = if …`.
    fn branch(&mut self) -> Result<Value, AppError> {
        self.expect_punct("{")?;
        let mut steps = Vec::new();
        loop {
            if self.at_punct("}") || matches!(self.tok().tok, Tok::Eof) {
                return Err(self.syntax("expected the branch's value"));
            }
            if STEP_WORDS.iter().any(|w| self.at_word(w)) {
                self.step(&mut steps)?;
                continue;
            }
            if self.port_call_ahead() {
                let save = self.pos;
                // A port call followed by `}` is the value: hoisted.
                let saved_hoist = self.hoist;
                let saved_fix = self.fixups.len();
                self.port_call()?;
                let is_value = self.at_punct("}");
                self.pos = save;
                self.hoist = saved_hoist;
                self.fixups.truncate(saved_fix);
                if is_value {
                    let v = self.hoisted(&mut steps)?;
                    self.expect_punct("}")?;
                    return Ok(json!({"steps": steps, "value": v}));
                }
                let s = self.port_call()?;
                steps.push(Value::Object(s));
                continue;
            }
            let value = self.cel(&[])?;
            self.expect_punct("}")?;
            return Ok(json!({"steps": steps, "value": value}));
        }
    }

    fn query(&mut self) -> Result<Value, AppError> {
        self.bump();
        self.expect_punct("(")?;
        let kind = self.kind()?;
        let mut q = Obj::new();
        q.insert("kind".into(), json!(kind));
        let mut order = Vec::new();
        let mut limit = None;
        while self.eat_punct(",") {
            let kt = self.tok().clone();
            let key = self.ident()?;
            self.expect_punct(":")?;
            match key.as_str() {
                "where" => {
                    q.insert("where".into(), json!(self.cel(&[])?));
                }
                "orderBy" => {
                    let field = self.ident()?;
                    if self.eat_word("desc") {
                        order.push(json!({"field": field, "desc": true}));
                    } else {
                        order.push(json!({"field": field}));
                    }
                }
                "limit" => limit = Some(self.int()?),
                _ => {
                    return Err(self.err_at(
                        &kt,
                        "syntax",
                        "a query takes where:, orderBy: and limit:",
                    ));
                }
            }
        }
        let close = self.tok().clone();
        self.expect_punct(")")?;
        if !order.is_empty() {
            q.insert("orderBy".into(), Value::Array(order));
        }
        let Some(limit) = limit else {
            return Err(self.err_at(&close, "syntax", "a query needs `limit:`"));
        };
        q.insert("limit".into(), json!(limit));
        Ok(Value::Object(q))
    }

    // ---- tests --------------------------------------------------------

    fn test(&mut self) -> Result<(), AppError> {
        let t = self.bump();
        let name = self.string()?;
        self.expect_punct("{")?;
        let mut given: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut given_order: Vec<String> = Vec::new();
        let mut run: Option<Obj> = None;
        let mut inputs = Vec::new();
        let mut checks = Vec::new();
        let mut effects = Vec::new();
        let mut rollback: Option<(&str, String)> = None;
        while !self.at_punct("}") {
            let it = self.tok().clone();
            if self.eat_word("given") {
                let kind = self.kind()?;
                let lit = self.literal()?;
                let Lit::Obj(_) = lit else {
                    return Err(self.err_at(
                        &it,
                        "syntax",
                        "given takes a record literal `{field: value}`",
                    ));
                };
                let v = lit_json(&lit)
                    .ok_or_else(|| self.err_at(&it, "literal", "not a JSON number"))?;
                if !given.contains_key(&kind) {
                    given_order.push(kind.clone());
                }
                given.entry(kind).or_default().push(v);
            } else if self.eat_word("run") {
                if run.is_some() {
                    return Err(self.err_at(&it, "duplicate", "one `run` per test"));
                }
                let action = self.ident()?;
                self.expect_punct("(")?;
                let mut args = Vec::new();
                while !self.at_punct(")") {
                    let at = self.tok().clone();
                    let name = if matches!(at.tok, Tok::Ident(_)) && self.peek(1).is_punct(":") {
                        let n = self.ident()?;
                        self.bump();
                        Some(n)
                    } else {
                        None
                    };
                    let value = self.json_literal()?;
                    args.push(PendingArg {
                        name,
                        value,
                        line: at.line,
                        column: at.column,
                    });
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct(")")?;
                let args = self.fixup(
                    Callee::TestRun {
                        action: action.clone(),
                    },
                    args,
                );
                let mut r = Obj::new();
                r.insert("action".into(), json!(action));
                r.insert("args".into(), args);
                // `at "<DateTime>"`, `as gesture|trigger|agent`, `rand "<64 hex>"`
                if self.eat_word("at") {
                    r.insert("now".into(), json!(self.string()?));
                }
                if self.eat_word("as") {
                    let o = self.tok().clone();
                    let origin = self.ident()?;
                    if !["gesture", "trigger", "agent"].contains(&origin.as_str()) {
                        return Err(self.err_at(
                            &o,
                            "syntax",
                            "a run is `as gesture`, `as trigger` or `as agent`",
                        ));
                    }
                    r.insert("origin".into(), json!(origin));
                }
                if self.eat_word("rand") {
                    r.insert("rand".into(), json!(self.string()?));
                }
                run = Some(r);
            } else if self.eat_word("port") {
                let port = self.ident()?;
                self.expect_punct(".")?;
                let op = self.dotted()?;
                self.expect_punct("->")?;
                let result = self.json_literal()?;
                inputs.push(json!({"port": port, "op": op, "result": result}));
            } else if self.eat_word("expect") {
                if self.at_word("rollback") && matches!(self.peek(1).tok, Tok::Str(_)) {
                    self.bump();
                    rollback = Some(("rolledBack", self.string()?));
                } else if self.at_word("refused") && matches!(self.peek(1).tok, Tok::Str(_)) {
                    self.bump();
                    rollback = Some(("refused", self.string()?));
                } else if self.at_word("effect")
                    && matches!(self.peek(1).tok, Tok::Ident(_))
                    && self.peek(2).is_punct(".")
                {
                    self.bump();
                    let port = self.ident()?;
                    self.expect_punct(".")?;
                    let op = self.dotted()?;
                    let args = self.json_literal()?;
                    effects.push(json!({"port": port, "op": op, "args": args}));
                } else {
                    checks.push(json!(self.cel(&[])?));
                }
            } else {
                return Err(self.syntax("expected given, run, port or expect"));
            }
        }
        self.expect_punct("}")?;
        let Some(mut run) = run else {
            return Err(self.err_at(&t, "syntax", "a test needs a `run`"));
        };
        if !inputs.is_empty() {
            run.insert("inputs".into(), Value::Array(inputs));
        }
        let mut test = Obj::new();
        test.insert("name".into(), json!(name));
        if !given.is_empty() {
            // The final test shape (Exponential express-package.json
            // `$defs.test`): `given: {state: {Kind: [rows with id]}}`. A row
            // without an `id` gets the next one of the test, 32 hex digits
            // counting from 1 across its `given` rows in source order.
            let mut state = Obj::new();
            let mut n: u64 = 0;
            for k in given_order {
                let rows = given
                    .remove(&k)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|mut row| {
                        n += 1;
                        if let Value::Object(o) = &mut row {
                            if !o.contains_key("id") {
                                o.insert("id".into(), json!(format!("{n:032x}")));
                            }
                        }
                        row
                    })
                    .collect();
                state.insert(k.clone(), Value::Array(rows));
            }
            let mut g = Obj::new();
            g.insert("state".into(), Value::Object(state));
            test.insert("given".into(), Value::Object(g));
        }
        test.insert("run".into(), Value::Object(run));
        let mut expect = Obj::new();
        match rollback {
            Some((outcome, code)) => {
                expect.insert("outcome".into(), json!(outcome));
                expect.insert("code".into(), json!(code));
            }
            None => {
                expect.insert("outcome".into(), json!("committed"));
            }
        }
        if !checks.is_empty() {
            expect.insert("checks".into(), Value::Array(checks));
        }
        if !effects.is_empty() {
            expect.insert("effects".into(), Value::Array(effects));
        }
        test.insert("expect".into(), Value::Object(expect));
        self.tests.push(Value::Object(test));
        Ok(())
    }

    // ---- the end ------------------------------------------------------

    fn finish(mut self) -> Result<Value, AppError> {
        // Transitions: the kind's only enum field holding every state.
        for tr in std::mem::take(&mut self.transitions) {
            let fields = self
                .records
                .get(&tr.kind)
                .and_then(|r| r.get("fields"))
                .and_then(Value::as_object);
            let mut hits = Vec::new();
            for (name, f) in fields.into_iter().flatten() {
                let ty = f["type"].as_str().unwrap_or("");
                let ty = ty.strip_suffix('?').unwrap_or(ty);
                if let Some(list) = ty.strip_prefix("enum(").and_then(|s| s.strip_suffix(')')) {
                    let symbols: Vec<&str> = list.split(',').collect();
                    if tr.states.iter().all(|s| symbols.contains(&s.as_str())) {
                        hits.push(name.clone());
                    }
                }
            }
            if hits.len() != 1 {
                let why = if hits.is_empty() {
                    format!("no enum field of `{}` holds every state", tr.kind)
                } else {
                    format!(
                        "several enum fields of `{}` hold every state: {}",
                        tr.kind,
                        hits.join(", ")
                    )
                };
                return Err(AppError::new("transitionField", why, tr.line, tr.column));
            }
            self.invariants[tr.index]["transition"]["field"] = json!(hits[0]);
        }
        // Positional arguments.
        let mut named = Vec::new();
        for fx in std::mem::take(&mut self.fixups) {
            named.push(self.name_args(fx)?);
        }
        let mut body = Obj::new();
        for (key, value) in [
            ("records", Value::Object(std::mem::take(&mut self.records))),
            ("fns", Value::Object(std::mem::take(&mut self.fns))),
            (
                "invariants",
                Value::Array(std::mem::take(&mut self.invariants)),
            ),
            ("ports", Value::Object(std::mem::take(&mut self.ports))),
            ("actions", Value::Object(std::mem::take(&mut self.actions))),
        ] {
            if !is_empty(&value) {
                body.insert(key.into(), value);
            }
        }
        self.screens(&mut body)?;
        if !self.tests.is_empty() {
            body.insert(
                "tests".into(),
                Value::Array(std::mem::take(&mut self.tests)),
            );
        }
        let mut body = Value::Object(body);
        replace_fixups(&mut body, &mut named);

        let mut env = Obj::new();
        env.insert("format".into(), json!(FORMAT));
        env.insert("version".into(), json!(FORMAT_VERSION));
        env.insert("kind".into(), json!("app"));
        for key in ["id", "packageVersion"] {
            if let Some(v) = self.envelope.remove(key) {
                env.insert(key.into(), v);
            }
        }
        env.insert("engine".into(), json!(ENGINE));
        for key in ["name", "description", "icon", "requires"] {
            if let Some(v) = self.envelope.remove(key) {
                env.insert(key.into(), v);
            }
        }
        if !self.uses.is_empty() {
            env.insert("uses".into(), Value::Array(std::mem::take(&mut self.uses)));
        }
        env.insert("body".into(), body);
        Ok(Value::Object(env))
    }

    fn name_args(&self, fx: Fixup) -> Result<Value, AppError> {
        let positional = fx.args.iter().any(|a| a.name.is_none());
        let params: Option<Vec<String>> = if !positional {
            None
        } else {
            match &fx.callee {
                Callee::Port { port, op } => self
                    .port_kind
                    .get(port)
                    .and_then(|k| self.kinds.get(k))
                    .and_then(|k| k.get("ops"))
                    .and_then(|ops| ops.get(op))
                    .and_then(|o| o.get("params"))
                    .and_then(Value::as_array)
                    .map(|ps| {
                        ps.iter()
                            .filter_map(|p| p["name"].as_str().map(String::from))
                            .collect()
                    }),
                Callee::Action { app: None, action } | Callee::TestRun { action } => {
                    self.action_params.get(action).cloned()
                }
                Callee::Action {
                    app: Some(app),
                    action,
                } => self
                    .options
                    .resolved
                    .and_then(|r| r.get(app))
                    .and_then(|r| r.get("actionParams"))
                    .and_then(|a| a.get(action))
                    .and_then(Value::as_array)
                    .map(|ps| {
                        ps.iter()
                            .filter_map(|p| p.as_str().map(String::from))
                            .collect()
                    }),
            }
        };
        let callee = match &fx.callee {
            Callee::Port { port, op } => format!("{port}.{op}"),
            Callee::Action {
                app: Some(a),
                action,
            } => format!("{a}.{action}"),
            Callee::Action { action, .. } | Callee::TestRun { action } => action.clone(),
        };
        let mut out = Obj::new();
        for (i, a) in fx.args.into_iter().enumerate() {
            let name = match a.name {
                Some(n) => n,
                None => {
                    let Some(ps) = &params else {
                        return Err(AppError::new(
                            "portArgs",
                            format!(
                                "`{callee}` takes named arguments here: its params are unknown (declare the port, or pass the host profile)"
                            ),
                            a.line,
                            a.column,
                        ));
                    };
                    let Some(n) = ps.get(i) else {
                        return Err(AppError::new(
                            "portArgs",
                            format!("`{callee}` takes {} arguments", ps.len()),
                            a.line,
                            a.column,
                        ));
                    };
                    n.clone()
                }
            };
            if out.insert(name.clone(), a.value).is_some() {
                return Err(AppError::new(
                    "duplicate",
                    format!("argument `{name}` of `{callee}` is given twice"),
                    a.line,
                    a.column,
                ));
            }
        }
        Ok(Value::Object(out))
    }

    fn screens(&mut self, body: &mut Obj) -> Result<(), AppError> {
        let Some(&(first, _)) = self.screens.first() else {
            return Ok(());
        };
        let (line, column) = self.lines.position(self.src, first);
        let Some(compiler) = self.options.screens else {
            return Err(AppError::new(
                "screens",
                "screen statements need the catalogs to compile against",
                line,
                column,
            ));
        };
        let text: Vec<&str> = self.screens.iter().map(|&(a, b)| &self.src[a..b]).collect();
        let text = text.join("\n");
        let messages = compiler
            .compile(&text, "main")
            .map_err(|e| AppError::new("screens", e.to_string(), line, column))?;
        let title = self
            .envelope
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Main")
            .to_string();
        let mut templates = Obj::new();
        let mut screens = Vec::new();
        for m in messages {
            let Some(cs) = m.get("createSurface") else {
                return Err(AppError::new(
                    "screens",
                    "a screen is one whole surface (with `root`)",
                    line,
                    column,
                ));
            };
            let id = cs["surfaceId"].as_str().unwrap_or("main").to_string();
            let mut t = Obj::new();
            t.insert("components".into(), cs["components"].clone());
            if let Some(d) = cs.get("dataModel") {
                t.insert("data".into(), d.clone());
            }
            screens.push(json!({"template": id, "title": if id == "main" { title.clone() } else { id.clone() }}));
            templates.insert(id, Value::Object(t));
        }
        body.insert("screens".into(), Value::Array(screens));
        body.insert("templates".into(), Value::Object(templates));
        Ok(())
    }
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn replace_fixups(v: &mut Value, named: &mut [Value]) {
    match v {
        Value::Object(m) => {
            if let Some(i) = m.get(FIX).and_then(Value::as_u64) {
                *v = std::mem::take(&mut named[i as usize]);
                return;
            }
            for (_, x) in m.iter_mut() {
                replace_fixups(x, named);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| replace_fixups(x, named)),
        _ => {}
    }
}

/// Tokens that continue an expression onto the next line.
fn continues(t: &Token) -> bool {
    match &t.tok {
        Tok::Punct(p) => matches!(
            *p,
            "." | "?"
                | ":"
                | "=="
                | "!="
                | "<="
                | ">="
                | "&&"
                | "||"
                | "<"
                | ">"
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
        ),
        Tok::Ident(w) => w == "in",
        _ => false,
    }
}

fn describe(t: &Token) -> String {
    match &t.tok {
        Tok::Ident(w) | Tok::Kind(w) => format!("`{w}`"),
        Tok::Str(_) => "a string".into(),
        Tok::Num(n) => format!("`{n}`"),
        Tok::Punct(p) => format!("`{p}`"),
        Tok::Other(c) => format!("`{c}`"),
        Tok::Eof => "the end of the file".into(),
    }
}

/// A literal as plain JSON (names become strings).
fn lit_json(lit: &Lit) -> Option<Value> {
    Some(match lit {
        Lit::Str(s) | Lit::Name(s) => json!(s),
        Lit::Num(n) => serde_json::from_str::<Value>(n)
            .ok()
            .filter(Value::is_number)?,
        Lit::Bool(b) => json!(b),
        Lit::Null => Value::Null,
        Lit::List(items) => Value::Array(items.iter().map(lit_json).collect::<Option<_>>()?),
        Lit::Obj(items) => {
            let mut m = Obj::new();
            for (k, v) in items {
                m.insert(k.clone(), lit_json(v)?);
            }
            Value::Object(m)
        }
    })
}

/// A field default in the JSON form of its type (express-values.json).
fn default_json(ty: &str, lit: &Lit) -> Option<Value> {
    let (base, optional) = match ty.strip_suffix('?') {
        Some(b) => (b, true),
        None => (ty, false),
    };
    if let Lit::Null = lit {
        return optional.then_some(Value::Null);
    }
    if let Some(inner) = base.strip_prefix("List<").and_then(|s| s.strip_suffix('>')) {
        let Lit::List(items) = lit else { return None };
        return Some(Value::Array(
            items
                .iter()
                .map(|i| default_json(inner, i))
                .collect::<Option<_>>()?,
        ));
    }
    if let Some(list) = base.strip_prefix("enum(").and_then(|s| s.strip_suffix(')')) {
        let Lit::Name(n) = lit else { return None };
        return list.split(',').any(|s| s == n).then(|| json!(n));
    }
    match (base, lit) {
        ("Int", Lit::Num(n)) => n.parse::<i64>().ok().map(|i| json!(i)),
        ("Dec" | "Money", Lit::Num(n)) => {
            let ok = n
                .trim_start_matches('-')
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
            ok.then(|| json!(n))
        }
        ("Text" | "Date" | "DateTime", Lit::Str(s)) => Some(json!(s)),
        ("Bool", Lit::Bool(b)) => Some(json!(b)),
        (_, Lit::Name(_)) => None,
        (b, _) if b.starts_with("Ref<") => None,
        ("File" | "Int" | "Dec" | "Money" | "Text" | "Date" | "DateTime" | "Bool", _) => None,
        // An embedded record value: its JSON form as written.
        (_, l) => lit_json(l),
    }
}
