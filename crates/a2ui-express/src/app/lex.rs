//! The token stream of an `.express` app file.
//!
//! One lexer serves the declarations, the CEL inside them (sliced back out
//! of the source verbatim, never rebuilt from tokens) and the screen
//! statements (skipped over as source text). It is deliberately lenient:
//! every character it does not know becomes a one-character
//! [`Tok::Punct`], so screen statements (`$/path`, `?required`) lex too.

use super::AppError;

/// A token's kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tok {
    /// A name starting with a lowercase letter or `_` (IDENT, keywords).
    Ident(String),
    /// A name starting with an uppercase letter (KIND, base types).
    Kind(String),
    /// A string literal; `value` is decoded, the source keeps the quotes.
    Str(String),
    /// A number literal, as written.
    Num(String),
    /// An operator or punctuation (`->`, `==`, `{`, …).
    Punct(&'static str),
    /// Any other single character.
    Other(char),
    /// The end of the file.
    Eof,
}

/// A token with its byte span and 1-based position.
#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub tok: Tok,
    /// Byte offset of the first character.
    pub start: usize,
    /// Byte offset after the last character.
    pub end: usize,
    /// 1-based line.
    pub line: u32,
    /// 1-based column, in characters.
    pub column: u32,
}

impl Token {
    pub fn is_ident(&self, word: &str) -> bool {
        matches!(&self.tok, Tok::Ident(w) if w == word)
    }

    pub fn is_punct(&self, p: &str) -> bool {
        matches!(&self.tok, Tok::Punct(q) if *q == p)
    }

    /// Whether an expression may end with this token.
    pub fn ends_operand(&self) -> bool {
        match &self.tok {
            Tok::Ident(_) | Tok::Kind(_) | Tok::Str(_) | Tok::Num(_) => true,
            Tok::Punct(p) => matches!(*p, ")" | "]" | "}"),
            _ => false,
        }
    }
}

const PUNCTS: &[&str] = &[
    "->", "==", "!=", "<=", ">=", "&&", "||", "(", ")", "[", "]", "{", "}", ",", ":", ".", "?",
    "@", "<", ">", "=", "!", "+", "-", "*", "/", "%", "$", "~",
];

/// Maps a byte offset to its 1-based (line, column).
pub(crate) struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    pub fn new(source: &str) -> Self {
        let mut starts = vec![0];
        for (i, b) in source.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Lines { starts }
    }

    pub fn position(&self, source: &str, offset: usize) -> (u32, u32) {
        let line = match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let column = source[self.starts[line]..offset].chars().count() + 1;
        (line as u32 + 1, column as u32)
    }
}

/// Lexes a whole file.
pub(crate) fn lex(source: &str) -> Result<Vec<Token>, AppError> {
    let lines = Lines::new(source);
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let err = |offset: usize, message: &str| {
        let (line, column) = lines.position(source, offset);
        AppError::new("syntax", message, line, column)
    };
    while i < bytes.len() {
        let c = source[i..].chars().next().unwrap_or(' ');
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        if c == '#' || source[i..].starts_with("//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        let tok = if c.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                    i += 1;
                }
            }
            Tok::Num(source[start..i].to_string())
        } else if (c == 'r' || c == 'R' || c == 'b' || c == 'B')
            && matches!(bytes.get(i + 1), Some(b'"' | b'\''))
        {
            // CEL raw and bytes strings: lexed as one string token.
            let raw = c == 'r' || c == 'R';
            i += 1;
            let value =
                string(source, &mut i, raw).ok_or_else(|| err(start, "unterminated string"))?;
            Tok::Str(value)
        } else if c == '"' || c == '\'' {
            let value =
                string(source, &mut i, false).ok_or_else(|| err(start, "unterminated string"))?;
            Tok::Str(value)
        } else if c.is_alphabetic() || c == '_' {
            while i < bytes.len() {
                let d = source[i..].chars().next().unwrap_or(' ');
                if d.is_alphanumeric() || d == '_' {
                    i += d.len_utf8();
                } else {
                    break;
                }
            }
            let word = source[start..i].to_string();
            if c.is_uppercase() {
                Tok::Kind(word)
            } else {
                Tok::Ident(word)
            }
        } else if let Some(p) = PUNCTS.iter().find(|p| source[i..].starts_with(**p)) {
            i += p.len();
            Tok::Punct(p)
        } else {
            i += c.len_utf8();
            Tok::Other(c)
        };
        let (line, column) = lines.position(source, start);
        out.push(Token {
            tok,
            start,
            end: i,
            line,
            column,
        });
    }
    let (line, column) = lines.position(source, source.len());
    out.push(Token {
        tok: Tok::Eof,
        start: source.len(),
        end: source.len(),
        line,
        column,
    });
    Ok(out)
}

/// Reads a quoted string starting at `*i` (on the quote); single, double
/// and triple quotes. Returns the decoded value.
fn string(source: &str, i: &mut usize, raw: bool) -> Option<String> {
    let rest = &source[*i..];
    let quote = rest.chars().next()?;
    let triple: String = std::iter::repeat_n(quote, 3).collect();
    let (close, mut j) = if rest.starts_with(&triple) {
        (triple.as_str(), 3)
    } else {
        (&rest[..1], 1)
    };
    let mut value = String::new();
    loop {
        let tail = &rest[j..];
        if tail.is_empty() {
            return None;
        }
        if tail.starts_with(close) {
            j += close.len();
            break;
        }
        let ch = tail.chars().next()?;
        if ch == '\n' && close.len() == 1 {
            return None;
        }
        if ch == '\\' && !raw {
            let next = tail[1..].chars().next()?;
            j += 1 + next.len_utf8();
            match next {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                '0' => value.push('\0'),
                'u' => {
                    let hex = tail.get(2..6)?;
                    let code = u32::from_str_radix(hex, 16).ok()?;
                    value.push(char::from_u32(code)?);
                    j += 4;
                }
                other => value.push(other),
            }
            continue;
        }
        value.push(ch);
        j += ch.len_utf8();
    }
    *i += j;
    Some(value)
}

/// Writes `value` as a double-quoted `.express` string.
pub(crate) fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_operators_strings_and_positions() {
        let toks = lex("a -> b == \"x\\\"y\"\n  r'q' 1.50").unwrap();
        let kinds: Vec<_> = toks.iter().map(|t| t.tok.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                Tok::Ident("a".into()),
                Tok::Punct("->"),
                Tok::Ident("b".into()),
                Tok::Punct("=="),
                Tok::Str("x\"y".into()),
                Tok::Str("q".into()),
                Tok::Num("1.50".into()),
                Tok::Eof,
            ]
        );
        assert_eq!((toks[5].line, toks[5].column), (2, 3));
        assert_eq!(quote("a\"b\n"), "\"a\\\"b\\n\"");
    }
}
