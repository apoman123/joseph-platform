// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Turns Pine source into logical lines of tokens with their indentation.
//! A statement may wrap: inside brackets, after an operator or comma, or
//! on lines indented by something other than a multiple of four (Pine's
//! rule); wrapped lines are joined.
//!
//! Ported from OpenTern `crates/pine/src/lexer.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: Unchanged apart from
//! documentation.

use crate::Error;
use crate::ast::Span;

/// A token of Pine source.
#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// A name or keyword.
    Ident(String),
    /// An integer literal.
    Int(i64),
    /// A float literal.
    Float(f64),
    /// A string literal, with its escapes resolved.
    Str(String),
    /// 0xRRGGBBAA
    Color(u32),
    /// An operator or punctuation mark, longest match first.
    Op(&'static str),
}

/// A logical line: one statement, possibly wrapped over physical lines.
#[derive(Clone, Debug)]
pub struct Line {
    /// Indentation level (four spaces or one tab each).
    pub indent: usize,
    /// The tokens.
    pub toks: Vec<Tok>,
    /// Where each token starts, parallel to `toks`.
    pub spans: Vec<Span>,
    /// 1-based source line where the statement starts.
    pub line: usize,
}

/// Holds the operators and punctuation marks, longer ones before their prefixes.
const OPS: [&str; 30] = [
    ":=", "+=", "-=", "*=", "/=", "%=", "==", "!=", "<=", ">=", "=>", "=", "<", ">", "+", "-", "*",
    "/", "%", "?", ":", ",", "(", ")", "[", "]", ".", "!", "{", "}",
];

/// Returns the tokens of physical line `line`, text `s`, with their spans.
fn lex_line(s: &str, line: usize) -> Result<Vec<(Tok, Span)>, Error> {
    let c: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '/' && c.get(i + 1) == Some(&'/') {
            break;
        }
        let at = Span::new(line as u32, i as u32 + 1);
        let err = |msg: String| Error::at_col(line, i + 1, msg);
        // A multiline string: """…""" or '''…''', line breaks included.
        if (ch == '"' || ch == '\'') && c.get(i + 1) == Some(&ch) && c.get(i + 2) == Some(&ch) {
            let mut j = i + 3;
            let mut text = String::new();
            while j < c.len()
                && !(c[j] == ch && c.get(j + 1) == Some(&ch) && c.get(j + 2) == Some(&ch))
            {
                if c[j] == '\\' && j + 1 < c.len() {
                    j += 1;
                    text.push(match c[j] {
                        'n' => '\n',
                        't' => '\t',
                        x => x,
                    });
                } else {
                    text.push(c[j]);
                }
                j += 1;
            }
            if j >= c.len() {
                return Err(err("This string isn't closed.".into()));
            }
            out.push((Tok::Str(text), at));
            i = j + 3;
            continue;
        }
        if ch == '"' || ch == '\'' {
            let mut j = i + 1;
            let mut text = String::new();
            while j < c.len() && c[j] != ch {
                if c[j] == '\\' && j + 1 < c.len() {
                    j += 1;
                    text.push(match c[j] {
                        'n' => '\n',
                        't' => '\t',
                        x => x,
                    });
                } else {
                    text.push(c[j]);
                }
                j += 1;
            }
            if j >= c.len() {
                return Err(err("This string isn't closed.".into()));
            }
            out.push((Tok::Str(text), at));
            i = j + 1;
            continue;
        }
        if ch == '#' {
            let mut j = i + 1;
            while j < c.len() && c[j].is_ascii_hexdigit() {
                j += 1;
            }
            let hex: String = c[i + 1..j].iter().collect();
            let v = match hex.len() {
                6 => u32::from_str_radix(&hex, 16).map(|v| (v << 8) | 0xFF),
                8 => u32::from_str_radix(&hex, 16),
                _ => {
                    return Err(err(format!(
                        "\"#{hex}\" isn't a colour (use #RRGGBB or #RRGGBBAA)."
                    )));
                }
            }
            .map_err(|_| err("Bad colour.".into()))?;
            out.push((Tok::Color(v), at));
            i = j;
            continue;
        }
        if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let mut j = i;
            let mut float = false;
            while j < c.len() && (c[j].is_ascii_digit() || c[j] == '.' || c[j] == '_') {
                if c[j] == '.' {
                    float = true;
                }
                j += 1;
            }
            if j < c.len() && (c[j] == 'e' || c[j] == 'E') {
                float = true;
                j += 1;
                if j < c.len() && (c[j] == '+' || c[j] == '-') {
                    j += 1;
                }
                while j < c.len() && c[j].is_ascii_digit() {
                    j += 1;
                }
            }
            let text: String = c[i..j].iter().filter(|x| **x != '_').collect();
            if float {
                out.push((
                    Tok::Float(
                        text.parse()
                            .map_err(|_| err(format!("Bad number {text}.")))?,
                    ),
                    at,
                ));
            } else {
                // Too big for an int: as near as a float gets.
                match text.parse::<i64>() {
                    Ok(v) => out.push((Tok::Int(v), at)),
                    Err(_) => out.push((
                        Tok::Float(
                            text.parse()
                                .map_err(|_| err(format!("Bad number {text}.")))?,
                        ),
                        at,
                    )),
                }
            }
            i = j;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let mut j = i;
            while j < c.len() && (c[j].is_alphanumeric() || c[j] == '_') {
                j += 1;
            }
            out.push((Tok::Ident(c[i..j].iter().collect()), at));
            i = j;
            continue;
        }
        let rest: String = c[i..c.len().min(i + 2)].iter().collect();
        match OPS.iter().find(|op| rest.starts_with(**op)) {
            Some(op) => {
                out.push((Tok::Op(op), at));
                i += op.len();
            }
            None => return Err(err(format!("Unexpected character '{ch}'."))),
        }
    }
    Ok(out)
}

/// Returns whether `toks` ends with an operator, comma, open bracket or
/// `and`/`or`/`not`, so the statement continues on the next line.
fn ends_open(toks: &[Tok]) -> bool {
    match toks.last() {
        Some(Tok::Op(op)) => matches!(
            *op,
            "," | "("
                | "["
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
                | "?"
                | ":"
                | "="
                | ":="
                | "=="
                | "!="
                | "<"
                | ">"
                | "<="
                | ">="
        ),
        Some(Tok::Ident(w)) => w == "and" || w == "or" || w == "not",
        _ => false,
    }
}

/// Returns the bracket depth `toks` leaves open: `(` and `[` count up, `)` and `]` count down.
fn depth(toks: &[Tok]) -> i32 {
    toks.iter()
        .map(|t| match t {
            Tok::Op("(" | "[") => 1,
            Tok::Op(")" | "]") => -1,
            _ => 0,
        })
        .sum()
}

/// Where `s` ends relative to string literals (outside comments).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    /// Outside any string.
    Code,
    /// Inside a one-line string (v6 lets it wrap onto indented lines).
    InString,
    /// Inside a multiline (triple-quoted) string.
    InMultiline,
}

/// Returns where `s` ends: in code, a string or a multiline string.
fn ending(s: &str) -> Ending {
    let c: Vec<char> = s.chars().collect();
    let triple = |k: usize, q: char| {
        c.get(k) == Some(&q) && c.get(k + 1) == Some(&q) && c.get(k + 2) == Some(&q)
    };
    // (quote, triple) while inside a string.
    let mut quote: Option<(char, bool)> = None;
    let mut k = 0;
    while k < c.len() {
        let ch = c[k];
        match quote {
            Some(_) if ch == '\\' => k += 1,
            Some((q, true)) if triple(k, q) => {
                quote = None;
                k += 2;
            }
            Some((q, false)) if ch == q => quote = None,
            Some(_) => {}
            None if (ch == '"' || ch == '\'') && triple(k, ch) => {
                quote = Some((ch, true));
                k += 2;
            }
            None if ch == '"' || ch == '\'' => quote = Some((ch, false)),
            None if ch == '/' && c.get(k + 1) == Some(&'/') => return Ending::Code,
            None => {}
        }
        k += 1;
    }
    match quote {
        None => Ending::Code,
        Some((_, false)) => Ending::InString,
        Some((_, true)) => Ending::InMultiline,
    }
}

/// Splits source into logical lines.
pub fn lines(src: &str) -> Result<Vec<Line>, Error> {
    let mut out: Vec<Line> = Vec::new();
    let mut open = false;
    let mut phys = src.lines().enumerate();
    while let Some((n, raw)) = phys.next() {
        let line_no = n + 1;
        // A string wrapped onto indented lines (v6): the line break and the
        // next line's indentation aren't part of it.
        let mut raw = std::borrow::Cow::Borrowed(raw);
        loop {
            match ending(&raw) {
                Ending::Code => break,
                // A multiline string keeps its line breaks and indentation.
                Ending::InMultiline => match phys.next() {
                    Some((_, next)) => {
                        let r = raw.to_mut();
                        r.push('\n');
                        r.push_str(next);
                    }
                    None => return Err(Error::at(line_no, "This string isn't closed.")),
                },
                Ending::InString => match phys.next() {
                    Some((_, next)) if next.starts_with([' ', '\t']) => {
                        raw.to_mut().push_str(next.trim_start())
                    }
                    _ => return Err(Error::at(line_no, "This string isn't closed.")),
                },
            }
        }
        let expanded = raw.replace('\t', "    ");
        let spaces = expanded.len() - expanded.trim_start().len();
        let (toks, spans): (Vec<Tok>, Vec<Span>) =
            lex_line(&expanded, line_no)?.into_iter().unzip();
        if toks.is_empty() {
            continue;
        }
        // A continuation: an unfinished previous line, or Pine's "not a
        // multiple of four" indent.
        let cont = open || (spaces % 4 != 0 && !out.is_empty());
        if cont && let Some(prev) = out.last_mut() {
            prev.toks.extend(toks);
            prev.spans.extend(spans);
            open = depth(&prev.toks) > 0 || ends_open(&prev.toks);
            continue;
        }
        open = depth(&toks) > 0 || ends_open(&toks);
        out.push(Line {
            indent: spaces / 4,
            toks,
            spans,
            line: line_no,
        });
    }
    Ok(out)
}

/// Tests the lexer.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks tokens, colour literals, indentation, wrapped lines and unterminated strings.
    #[test]
    fn tokens_and_wrapping() {
        let src = "//@version=6\nindicator(\"X\", overlay=true)\nma = ta.sma(close,\n     20) // c\nc = #FF000080\nif ma > 1\n    plot(ma)\nx = 1 +\n  2";
        let ls = lines(src).unwrap();
        assert_eq!(ls.len(), 6);
        assert_eq!(ls[1].toks.len(), 10, "joined wrapped call");
        assert_eq!(ls[2].toks[2], Tok::Color(0xFF000080));
        assert_eq!(ls[4].indent, 1);
        assert_eq!(
            ls[5].toks,
            vec![
                Tok::Ident("x".into()),
                Tok::Op("="),
                Tok::Int(1),
                Tok::Op("+"),
                Tok::Int(2)
            ]
        );
        assert!(lines("s = \"open").is_err());
        assert!(lines("s = \"open\nx = 1").is_err());
        let ls = lines("s = \"a long\n  text\" // c\nx = 1").unwrap();
        assert_eq!(ls[0].toks[2], Tok::Str("a longtext".into()));
        assert_eq!(ls[1].line, 3);
    }

    /// Checks multiline strings keep their line breaks and indentation.
    #[test]
    fn multiline_strings() {
        let ls = lines(
            "s = \"\"\"First // not a comment\n    Second\nThird\"\"\" + \'\'\'x\'\'\' // c\ny = 1",
        )
        .unwrap();
        assert_eq!(ls.len(), 2);
        assert_eq!(
            ls[0].toks[2],
            Tok::Str("First // not a comment\n    Second\nThird".into())
        );
        assert_eq!(ls[0].toks[4], Tok::Str("x".into()));
        assert_eq!(ls[1].line, 4);
        assert!(lines("s = \"\"\"open\nstill open").is_err());
        assert_eq!(
            lines("s = \"\"\"\"\"\"").unwrap()[0].toks[2],
            Tok::Str(String::new())
        );
    }

    /// Checks that tokens keep their line and column, also when wrapped.
    #[test]
    fn tokens_keep_columns() {
        let ls = lines("x = 1 +\n  foo(2)").unwrap();
        assert_eq!(ls[0].spans[0], Span::new(1, 1));
        assert_eq!(ls[0].spans[2], Span::new(1, 5));
        assert_eq!(ls[0].spans[4], Span::new(2, 3));
        let e = lines("a = 1\nb = 2 $").unwrap_err();
        assert_eq!((e.line, e.column), (2, 7));
    }
}
