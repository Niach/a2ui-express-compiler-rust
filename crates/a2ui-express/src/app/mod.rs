//! App Express: `.express` app files to the format 7 IR, and back.
//!
//! An app is one file: genUI Express screen statements (`root = Page(…)`,
//! compiled by [`crate::compile::Compiler`] as ever) next to the
//! declaration forms `app`, `record`, `fn`, `invariant`, `port`,
//! `uses-app`, `action` and `test`. [`compile_app`] lowers the file to the
//! package envelope of format 7 (`format`, `version: 7`, `kind: app`,
//! `engine: 1`, the manifest keys and `body`) as the Exponential spec's
//! `express-grammar.json` lowering rules say; [`decompile_app`] is its
//! inverse (IR → source that re-lowers to the same IR); [`grammar::lark`]
//! exports a Lark grammar for llguidance constrained generation, with
//! kinds, fields, ports and their ops taken from a package.
//!
//! CEL stays source text: every expression is copied verbatim (trimmed)
//! into the IR; the compiler only finds where it ends. The compiler is
//! outside the trusted base: the engine type-checks the IR itself.
//!
//! ```
//! use a2ui_express::app::{compile_app, AppOptions};
//! let ir = compile_app("record Note { title: Text, done: Bool = false }", &AppOptions::default()).unwrap();
//! assert_eq!(ir["body"]["records"]["Note"]["fields"]["done"]["default"], false);
//! ```

mod decompile;
pub mod grammar;
mod lex;
mod parse;

use std::fmt;

use serde_json::Value;

use crate::compile::Compiler;

pub use decompile::decompile_app;

/// The package format this module writes.
pub const FORMAT: &str = "exponential-app";
/// The envelope version.
pub const FORMAT_VERSION: u64 = 7;
/// The engine (stdlib + semantics) version the IR targets.
pub const ENGINE: u64 = 1;

/// What the compiler needs beyond the source.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppOptions<'a> {
    /// The host profile's port kinds (`{kind: {ops: {op: {params: [{name}]}}}}`,
    /// the shape the host port SDK registers): positional port-call
    /// arguments are named by these param orders. The built-in `seq` and
    /// `ui` are always known.
    pub port_kinds: Option<&'a Value>,
    /// The resolved `uses-app` dependencies by id:
    /// `{id: {major, hash, actionParams: {action: [param, …]}}}`.
    pub resolved: Option<&'a Value>,
    /// Compiles the screen statements (their catalogs); without it a file
    /// with screen statements is refused (`screens`).
    pub screens: Option<&'a Compiler>,
}

/// A refused source (or IR, for the decompiler), with its 1-based position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppError {
    /// A stable code: `syntax`, `typeSyntax`, `transitionField`, `duplicate`,
    /// `portArgs`, `unresolvedApp`, `literal`, `screens`, `ir`.
    pub code: String,
    /// What is wrong, for people.
    pub message: String,
    /// 1-based line (0 for IR errors).
    pub line: u32,
    /// 1-based column in characters (0 for IR errors).
    pub column: u32,
}

impl AppError {
    pub(crate) fn new(code: &str, message: impl Into<String>, line: u32, column: u32) -> Self {
        AppError {
            code: code.into(),
            message: message.into(),
            line,
            column,
        }
    }

    pub(crate) fn ir(message: impl Into<String>) -> Self {
        AppError::new("ir", message, 0, 0)
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}: {}", self.code, self.message)
        } else {
            write!(
                f,
                "{}:{}: {}: {}",
                self.line, self.column, self.code, self.message
            )
        }
    }
}

impl std::error::Error for AppError {}

/// Compiles an `.express` app file to its format 7 envelope (unsigned,
/// without `hash`: signing is the packager's step).
pub fn compile_app(source: &str, options: &AppOptions<'_>) -> Result<Value, AppError> {
    parse::Parser::new(source, options)?.file()
}

/// The built-in port kinds of engine 1, in the host-profile shape.
pub(crate) fn builtin_port_kinds() -> Value {
    serde_json::json!({
        "seq": {"ops": {"next": {"params": [
            {"name": "name"}, {"name": "prefix"}, {"name": "width"}
        ]}}},
        "app": {"ops": {}},
        "ui": {"ops": {
            "toast": {"params": [{"name": "message"}, {"name": "tone"}]},
            "navigate": {"params": [{"name": "screen"}, {"name": "params"}]},
            "setSurface": {"params": [{"name": "path"}, {"name": "value"}]}
        }}
    })
}
