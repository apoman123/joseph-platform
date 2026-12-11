// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Parses logical lines into statements. Blocks are lines indented one
//! level deeper than the line that opens them.
//!
//! Ported from OpenTern `crates/pine/src/parser.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: every expression
//! and statement records the span of its first token and errors carry a
//! column; `export` is kept on the statement; unary `not` binds as tightly
//! as unary minus, as in Pine (OpenTern parsed it below the comparisons).

use crate::Error;
use crate::ast::*;
use crate::lexer::{Line, Tok};

/// How deep expressions and blocks may nest. Deeper is an error, not a
/// crash: the parser recurses, and a mangled or hostile script
/// (`((((…` a few thousand deep) would overflow the stack, which aborts.
const MAX_DEPTH: usize = 512;

thread_local! {
    /// The current nesting depth.
    static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One level of nesting, given back when dropped.
struct Deeper;

impl Deeper {
    /// Enters one level at the cursor's position `c`.
    fn enter(c: &Cursor) -> Result<Deeper, Error> {
        Deeper::enter_at(c.here())
    }

    /// Enters one level at `at`.
    fn enter_at(at: Span) -> Result<Deeper, Error> {
        let d = DEPTH.with(|d| {
            d.set(d.get() + 1);
            d.get()
        });
        let guard = Deeper;
        if d > MAX_DEPTH {
            return Err(Error::at_span(at, "This is nested too deeply."));
        }
        Ok(guard)
    }
}

impl Drop for Deeper {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// A position in one logical line's tokens.
struct Cursor<'a> {
    /// The tokens.
    toks: &'a [Tok],
    /// Where each token starts.
    spans: &'a [Span],
    /// The next token.
    pos: usize,
    /// The line the statement starts on.
    line: usize,
}

impl<'a> Cursor<'a> {
    /// Returns a cursor on `line` at token `pos`.
    fn of(line: &'a Line, pos: usize) -> Cursor<'a> {
        Cursor {
            toks: &line.toks,
            spans: &line.spans,
            pos,
            line: line.line,
        }
    }

    /// Returns where the next token starts, or just past the last one.
    fn here(&self) -> Span {
        match self.spans.get(self.pos) {
            Some(s) => *s,
            None => match self.spans.last() {
                Some(s) => Span::new(s.line, s.col + 1),
                None => Span::new(self.line as u32, 1),
            },
        }
    }

    /// Returns the next token without taking it.
    fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.pos)
    }

    /// Returns the token `k` after the next one.
    fn peek_at(&self, k: usize) -> Option<&'a Tok> {
        self.toks.get(self.pos + k)
    }

    /// Takes the next token.
    fn next(&mut self) -> Option<&'a Tok> {
        let t = self.toks.get(self.pos);
        self.pos += 1;
        t
    }

    /// Returns whether every token is taken.
    fn done(&self) -> bool {
        self.pos >= self.toks.len()
    }

    /// Takes the operator `op` if it is next.
    fn eat_op(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(o)) if *o == op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Takes the word `w` if it is next.
    fn eat_word(&mut self, w: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Ident(x)) if x == w) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Takes the operator `op` or fails.
    fn expect_op(&mut self, op: &str) -> Result<(), Error> {
        if self.eat_op(op) {
            Ok(())
        } else {
            Err(self.err(format!("Expected '{op}'.")))
        }
    }

    /// Returns an error `msg` at the next token.
    fn err(&self, msg: impl Into<String>) -> Error {
        Error::at_span(self.here(), msg)
    }

    /// Takes a name, `what` naming it in the error otherwise.
    fn ident(&mut self, what: &str) -> Result<String, Error> {
        match self.next() {
            Some(Tok::Ident(n)) => Ok(n.clone()),
            _ => {
                self.pos -= 1;
                Err(self.err(format!("Expected {what}.")))
            }
        }
    }
}

/// Parses the logical lines of a script.
pub struct Parser {
    /// The lines, split at top-level commas.
    lines: Vec<Line>,
    /// The next line.
    i: usize,
}

/// Type qualifiers.
const QUALIFIERS: [&str; 3] = ["series", "simple", "const"];
/// Words that can't be a type or a variable name.
const KEYWORDS: [&str; 18] = [
    "and", "or", "not", "if", "else", "for", "to", "by", "in", "while", "switch", "var", "varip",
    "method", "type", "export", "import", "true",
];

/// Keywords Pine also lets variables and parameters be called, as in
/// `string type` (they're only keywords at the start of a statement).
const SOFT: [&str; 6] = ["type", "method", "export", "import", "to", "by"];
/// The reassignment operators.
const ASSIGN: [&str; 6] = [":=", "+=", "-=", "*=", "/=", "%="];

/// Returns whether `t` can be a name.
fn is_name(t: Option<&Tok>) -> bool {
    matches!(t, Some(Tok::Ident(w)) if !KEYWORDS.contains(&w.as_str()) && w != "false")
}

/// Returns whether `t` can be a name that follows a type.
fn is_var_name(t: Option<&Tok>) -> bool {
    is_name(t) || matches!(t, Some(Tok::Ident(w)) if SOFT.contains(&w.as_str()))
}

/// Splits `toks` (with their `spans`) at top-level commas, not those in
/// brackets or type arguments.
fn split_commas(toks: &[Tok], spans: &[Span]) -> Vec<(Vec<Tok>, Vec<Span>)> {
    let mut depth = 0i32;
    let mut parts: Vec<(Vec<Tok>, Vec<Span>)> = vec![(Vec::new(), Vec::new())];
    for (k, t) in toks.iter().enumerate() {
        let generic_open = *t == Tok::Op("<")
            && k > 0
            && matches!(&toks[k - 1], Tok::Ident(w) if matches!(w.as_str(), "new" | "array" | "map" | "matrix"));
        match t {
            Tok::Op("(" | "[") => depth += 1,
            Tok::Op(")" | "]") => depth -= 1,
            Tok::Op("<") if generic_open => depth += 1,
            Tok::Op(">")
                if depth > 0 && generic_depth(parts.last().map_or(&[], |p| p.0.as_slice())) > 0 =>
            {
                depth -= 1
            }
            _ => {}
        }
        if depth == 0 && *t == Tok::Op(",") {
            parts.push((Vec::new(), Vec::new()));
        } else if let Some(p) = parts.last_mut() {
            p.0.push(t.clone());
            p.1.push(spans.get(k).copied().unwrap_or_default());
        }
    }
    parts.retain(|p| !p.0.is_empty());
    parts
}

/// Tries to read a type annotation that's followed by a name:
/// `float x`, `series int n`, `array<float> a`, `map<string, int> m`,
/// `float[] a`, `Point p`. Leaves the cursor on the name, or restores it.
fn try_type(c: &mut Cursor) -> Option<String> {
    try_qualified_type(c).map(|(t, _)| t)
}

/// [`try_type`], also returning the qualifier written before the type.
fn try_qualified_type(c: &mut Cursor) -> Option<(String, Option<Qualifier>)> {
    let save = c.pos;
    let mut qual = None;
    while let Some(Tok::Ident(w)) = c.peek()
        && QUALIFIERS.contains(&w.as_str())
        && is_name(c.peek_at(1))
    {
        qual = Qualifier::of(w);
        c.pos += 1;
    }
    if !is_name(c.peek()) {
        c.pos = save;
        return None;
    }
    let Some(Tok::Ident(t)) = c.next() else {
        c.pos = save;
        return None;
    };
    let mut ty = t.clone();
    // Dotted types (library.Type).
    while matches!(c.peek(), Some(Tok::Op("."))) && is_name(c.peek_at(1)) {
        c.pos += 1;
        if let Some(Tok::Ident(p)) = c.next() {
            ty.push('.');
            ty.push_str(p);
        }
    }
    if matches!(t.as_str(), "array" | "map" | "matrix") && c.eat_op("<") {
        let mut depth = 1;
        ty.push('<');
        while depth > 0 {
            match c.next() {
                Some(Tok::Op("<")) => {
                    depth += 1;
                    ty.push('<');
                }
                Some(Tok::Op(">")) => {
                    depth -= 1;
                    ty.push('>');
                }
                Some(Tok::Ident(w)) => ty.push_str(w),
                Some(Tok::Op(",")) => ty.push(','),
                Some(Tok::Op(".")) => ty.push('.'),
                _ => {
                    c.pos = save;
                    return None;
                }
            }
        }
    } else if matches!(c.peek(), Some(Tok::Op("["))) && matches!(c.peek_at(1), Some(Tok::Op("]"))) {
        c.pos += 2;
        ty = format!("array<{ty}>");
    }
    if is_var_name(c.peek()) {
        Some((ty, qual))
    } else {
        c.pos = save;
        None
    }
}

impl Parser {
    /// Returns a parser over `lines`, split at top-level commas.
    pub fn new(lines: Vec<Line>) -> Parser {
        // `a = 1, b = 2` declares two variables: split at top-level commas.
        let mut out = Vec::with_capacity(lines.len());
        for l in lines {
            // What follows `=>` is that function's or case's body, which
            // splits its own commas.
            let parts = match arrow(&l.toks) {
                Some(_) => vec![(l.toks, l.spans)],
                None => split_commas(&l.toks, &l.spans),
            };
            for (toks, spans) in parts {
                out.push(Line {
                    indent: l.indent,
                    toks,
                    spans,
                    line: l.line,
                });
            }
        }
        Parser { lines: out, i: 0 }
    }

    /// Parses the whole script.
    ///
    /// # Errors
    ///
    /// Returns the first syntax error.
    pub fn program(&mut self) -> Result<Block, Error> {
        self.block(0)
    }

    /// Returns the span where line `l` starts.
    fn line_span(l: &Line) -> Span {
        l.spans
            .first()
            .copied()
            .unwrap_or(Span::new(l.line as u32, 1))
    }

    /// Statements at exactly `indent`, until a line indented less.
    fn block(&mut self, indent: usize) -> Result<Block, Error> {
        let at = self
            .lines
            .get(self.i)
            .map_or(Span::default(), Self::line_span);
        let _deeper = Deeper::enter_at(at)?;
        let mut out = Vec::new();
        while self.i < self.lines.len() {
            let l = &self.lines[self.i];
            if l.indent < indent {
                break;
            }
            if l.indent > indent {
                return Err(Error::at_span(
                    Self::line_span(l),
                    "This line is indented more than it should be.",
                ));
            }
            out.push(self.statement(indent)?);
        }
        Ok(out)
    }

    /// The indented block after the current line, if any.
    fn sub_block(&mut self, indent: usize) -> Result<Block, Error> {
        if self.i < self.lines.len() && self.lines[self.i].indent > indent {
            let inner = self.lines[self.i].indent;
            if inner != indent + 1 {
                return Err(Error::at_span(
                    Self::line_span(&self.lines[self.i]),
                    "Indent blocks by 4 spaces (or one tab).",
                ));
            }
            self.block(inner)
        } else {
            Ok(Vec::new())
        }
    }

    /// The statement on the current line, at `indent`.
    fn statement(&mut self, indent: usize) -> Result<Stmt, Error> {
        let line = self.lines[self.i].clone();
        self.i += 1;
        self.statement_on(&line, indent)
    }

    /// The statements after `=>` on the same line: `f(x) => a = x * 2, a + 1`.
    fn inline_body(&mut self, c: &mut Cursor, indent: usize) -> Result<Block, Error> {
        let (rest, spans) = (&c.toks[c.pos..], &c.spans[c.pos.min(c.spans.len())..]);
        c.pos = c.toks.len();
        split_commas(rest, spans)
            .into_iter()
            .map(|(toks, spans)| {
                let line = Line {
                    indent,
                    toks,
                    spans,
                    line: c.line,
                };
                self.statement_on(&line, indent)
            })
            .collect()
    }

    /// The statement on `line`, at `indent`.
    fn statement_on(&mut self, line: &Line, indent: usize) -> Result<Stmt, Error> {
        let mut c = Cursor::of(line, 0);
        let _deeper = Deeper::enter(&c)?;
        let ln = line.line;
        let export = c.eat_word("export");
        let at = c.here();
        let mk = |kind: StmtKind| Stmt {
            kind,
            span: at,
            export,
        };
        if c.eat_word("import") {
            let mut path = String::new();
            while let Some(t) = c.peek() {
                match t {
                    Tok::Ident(w) if w == "as" => break,
                    Tok::Ident(w) => path.push_str(w),
                    Tok::Int(i) => path.push_str(&i.to_string()),
                    Tok::Op(o) => path.push_str(o),
                    _ => {}
                }
                c.pos += 1;
            }
            let alias = if c.eat_word("as") {
                c.ident("a name after 'as'")?
            } else {
                path.split('/').nth(1).unwrap_or("lib").to_string()
            };
            return Ok(mk(StmtKind::Import {
                path,
                alias,
                line: ln,
            }));
        }
        if matches!(c.peek(), Some(Tok::Ident(w)) if w == "type")
            && is_name(c.peek_at(1))
            && c.toks.len() - c.pos == 2
        {
            c.pos += 1;
            let name = c.ident("the type's name")?;
            let mut fields = Vec::new();
            for f in self.sub_lines(indent) {
                let mut fc = Cursor::of(&f, 0);
                let varip = fc.eat_word("varip");
                let ty = try_type(&mut fc);
                let fname = fc.ident("a field name")?;
                let default = if fc.eat_op("=") {
                    Some(Self::expr(&mut fc)?)
                } else {
                    None
                };
                if !fc.done() {
                    return Err(fc.err("Expected one field per line: float x or float x = 0."));
                }
                fields.push(TypeField {
                    name: fname,
                    default,
                    ty,
                    varip,
                });
            }
            return Ok(mk(StmtKind::Type {
                name,
                fields,
                line: ln,
            }));
        }
        if matches!(c.peek(), Some(Tok::Ident(w)) if w == "enum")
            && is_name(c.peek_at(1))
            && c.toks.len() - c.pos == 2
        {
            c.pos += 1;
            let name = c.ident("the enum's name")?;
            let mut members = Vec::new();
            for f in self.sub_lines(indent) {
                let mut fc = Cursor::of(&f, 0);
                let m = fc.ident("a member name")?;
                let title = if fc.eat_op("=") {
                    match fc.peek() {
                        Some(Tok::Str(s)) => {
                            let s = s.to_string();
                            fc.pos += 1;
                            s
                        }
                        _ => return Err(fc.err("An enum member's title must be a string.")),
                    }
                } else {
                    m.clone()
                };
                if !fc.done() {
                    return Err(
                        fc.err("Expected one enum member per line: name or name = \"Title\".")
                    );
                }
                members.push((m, title));
            }
            if members.is_empty() {
                return Err(c.err("An enum needs at least one member."));
            }
            return Ok(mk(StmtKind::Enum {
                name,
                members,
                line: ln,
            }));
        }
        let method =
            matches!(c.peek(), Some(Tok::Ident(w)) if w == "method") && is_name(c.peek_at(1));
        if method {
            c.pos += 1;
        }
        // Function definition: name(params) => …
        if let (Some(Tok::Ident(name)), Some(Tok::Op("("))) = (c.peek(), c.peek_at(1))
            && Self::is_func_def(&c.toks[c.pos..])
        {
            let name = name.clone();
            c.pos += 2;
            let mut params = Vec::new();
            while !c.eat_op(")") {
                let (ty, qual) = try_qualified_type(&mut c).unzip();
                let p = c.ident("a parameter name")?;
                let default = if c.eat_op("=") {
                    Some(Self::expr(&mut c)?)
                } else {
                    None
                };
                params.push((p, default, ty, qual.flatten()));
                if !c.eat_op(",") && !matches!(c.peek(), Some(Tok::Op(")"))) {
                    return Err(c.err("Expected ',' or ')' in the parameters."));
                }
            }
            c.expect_op("=>")?;
            let body = if c.done() {
                self.sub_block(indent)?
            } else {
                self.inline_body(&mut c, indent)?
            };
            return Ok(mk(StmtKind::Func {
                name,
                params,
                body,
                line: ln,
                method,
            }));
        }
        if method {
            return Err(c.err("Expected a method definition: method name(Type this, …) =>"));
        }
        // once [condition] with an indented block (`once` is otherwise a name).
        if matches!(c.peek(), Some(Tok::Ident(w)) if w == "once")
            && !matches!(
                c.peek_at(1),
                Some(Tok::Op(
                    "=" | ":=" | "+=" | "-=" | "*=" | "/=" | "%=" | "." | ","
                ))
            )
            && self.lines.get(self.i).is_some_and(|l| l.indent > indent)
        {
            c.pos += 1;
            let cond = if c.done() {
                None
            } else {
                Some(Self::expr(&mut c)?)
            };
            if !c.done() {
                return Err(c.err(format!(
                    "Unexpected {} here.",
                    describe(c.peek().expect("not done"))
                )));
            }
            let body = self.sub_block(indent)?;
            return Ok(mk(StmtKind::Once {
                cond,
                body,
                line: ln,
            }));
        }
        if c.eat_word("break") {
            return Ok(mk(StmtKind::Break));
        }
        if c.eat_word("continue") {
            return Ok(mk(StmtKind::Continue));
        }
        if let Some(l) = self.loop_stmt(&mut c, indent)? {
            return Ok(l);
        }
        // Declarations: [var|varip] [type] name = …, or [a, b] = …
        let save = c.pos;
        // v3 and v4 scripts may call a variable `var` or `switch`.
        let named = matches!(c.peek_at(1), Some(Tok::Op("=" | ":=")));
        let persist = if named {
            Persist::No
        } else if c.eat_word("varip") {
            Persist::Varip
        } else if c.eat_word("var") {
            Persist::Var
        } else {
            Persist::No
        };
        let (ty, qual) = try_qualified_type(&mut c).unzip();
        let qual = qual.flatten();
        if ty.is_none() && c.eat_op("[") {
            // [a, b] = … only if the brackets hold plain names.
            let mut names = Vec::new();
            let mut ok = true;
            loop {
                match c.peek() {
                    Some(Tok::Ident(n)) => {
                        names.push(n.clone());
                        c.pos += 1;
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
                if c.eat_op("]") {
                    break;
                }
                if !c.eat_op(",") {
                    ok = false;
                    break;
                }
            }
            if ok && c.eat_op("=") {
                let value = self.expr_tail(&mut c, indent)?;
                return Ok(mk(StmtKind::Decl {
                    persist,
                    names,
                    ty: None,
                    qual: None,
                    value,
                    line: ln,
                }));
            }
            if persist != Persist::No {
                return Err(c.err("Expected '=' after the names."));
            }
            // Not a tuple declaration: an expression starting with '['.
            c.pos = save;
        } else {
            // A possibly dotted name followed by an assignment operator.
            let start = c.pos;
            let mut name = String::new();
            if let Some(Tok::Ident(n)) = c.peek() {
                name = n.clone();
                c.pos += 1;
                while matches!(c.peek(), Some(Tok::Op(".")))
                    && matches!(c.peek_at(1), Some(Tok::Ident(_)))
                {
                    c.pos += 1;
                    if let Some(Tok::Ident(p)) = c.next() {
                        name.push('.');
                        name.push_str(p);
                    }
                }
            }
            if !name.is_empty()
                && let Some(Tok::Op(op)) = c.peek()
            {
                match *op {
                    "=" if !name.contains('.') => {
                        c.pos += 1;
                        let value = self.expr_tail(&mut c, indent)?;
                        return Ok(mk(StmtKind::Decl {
                            persist,
                            names: vec![name],
                            qual,
                            ty,
                            value,
                            line: ln,
                        }));
                    }
                    ":=" | "+=" | "-=" | "*=" | "/=" | "%="
                        if persist == Persist::No && ty.is_none() =>
                    {
                        c.pos += 1;
                        let value = self.expr_tail(&mut c, indent)?;
                        return Ok(mk(StmtKind::Assign {
                            name,
                            op,
                            value,
                            line: ln,
                        }));
                    }
                    _ => {}
                }
            }
            c.pos = start;
        }
        if persist != Persist::No || ty.is_some() {
            return Err(c.err("Expected a name and '=' here."));
        }
        c.pos = save;
        if matches!(c.peek(), Some(Tok::Ident(w)) if w == "if" || w == "switch")
            && !matches!(c.peek_at(1), Some(Tok::Op("=" | ":=" | ".")))
        {
            return Ok(mk(StmtKind::Expr(self.expr_tail(&mut c, indent)?, ln)));
        }
        let e = Self::expr(&mut c)?;
        // a.get(0).x := value
        if let (ExprKind::Dot(..), Some(Tok::Op(op))) = (&e.kind, c.peek())
            && ASSIGN.contains(op)
            && let ExprKind::Dot(obj, field) = e.kind
        {
            c.pos += 1;
            let value = self.expr_tail(&mut c, indent)?;
            return Ok(mk(StmtKind::AssignField {
                obj: *obj,
                field,
                op,
                value,
                line: ln,
            }));
        }
        if !c.done() {
            return Err(c.err(format!(
                "Unexpected {} here.",
                describe(c.peek().expect("not done"))
            )));
        }
        Ok(mk(StmtKind::Expr(e, ln)))
    }

    /// A `for` or `while`, if one starts here.
    fn loop_stmt(&mut self, c: &mut Cursor, indent: usize) -> Result<Option<Stmt>, Error> {
        let ln = c.line;
        let at = c.here();
        let mk = |kind: StmtKind| Ok(Some(Stmt::new(kind, at)));
        if c.eat_word("for") {
            // for [i, x] in arr
            if c.eat_op("[") {
                let i = c.ident("the index variable")?;
                c.expect_op(",")?;
                let v = c.ident("the item variable")?;
                c.expect_op("]")?;
                if !c.eat_word("in") {
                    return Err(c.err("Expected 'in'."));
                }
                let over = Self::expr(c)?;
                let body = self.sub_block(indent)?;
                return mk(StmtKind::ForIn {
                    idx: Some(i),
                    var: v,
                    over,
                    body,
                    line: ln,
                });
            }
            let var = c.ident("the loop variable")?;
            if c.eat_word("in") {
                let over = Self::expr(c)?;
                let body = self.sub_block(indent)?;
                return mk(StmtKind::ForIn {
                    idx: None,
                    var,
                    over,
                    body,
                    line: ln,
                });
            }
            c.expect_op("=")?;
            let from = Self::expr(c)?;
            if !c.eat_word("to") {
                return Err(c.err("Expected 'to'."));
            }
            let to = Self::expr(c)?;
            let step = if c.eat_word("by") {
                Some(Self::expr(c)?)
            } else {
                None
            };
            let body = self.sub_block(indent)?;
            return mk(StmtKind::For {
                var,
                from,
                to,
                step,
                body,
                line: ln,
            });
        }
        if c.eat_word("while") {
            let cond = Self::expr(c)?;
            let body = self.sub_block(indent)?;
            return mk(StmtKind::While {
                cond,
                body,
                line: ln,
            });
        }
        Ok(None)
    }

    /// The lines of the block below the current line, raw (type fields).
    fn sub_lines(&mut self, indent: usize) -> Vec<Line> {
        let mut out = Vec::new();
        while self.i < self.lines.len() && self.lines[self.i].indent > indent {
            out.push(self.lines[self.i].clone());
            self.i += 1;
        }
        out
    }

    /// Returns whether `toks` start a function definition: name ( … ) =>
    /// with the closing bracket matching the first one.
    fn is_func_def(toks: &[Tok]) -> bool {
        let mut depth = 0;
        for (k, t) in toks.iter().enumerate().skip(1) {
            match t {
                Tok::Op("(") => depth += 1,
                Tok::Op(")") => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(toks.get(k + 1), Some(Tok::Op("=>")));
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// An expression that may be an `if` or `switch` with blocks below.
    fn expr_tail(&mut self, c: &mut Cursor, indent: usize) -> Result<Expr, Error> {
        let at = c.here();
        if c.eat_word("if") {
            return self.if_expr(c, indent, at);
        }
        if let Some(l) = self.loop_stmt(c, indent)? {
            return Ok(Expr::new(ExprKind::Loop(Box::new(l)), at));
        }
        if c.eat_word("switch") {
            let subject = if c.done() {
                None
            } else {
                Some(Box::new(Self::expr(c)?))
            };
            let mut cases = Vec::new();
            if self.i < self.lines.len() && self.lines[self.i].indent == indent + 1 {
                while self.i < self.lines.len() && self.lines[self.i].indent == indent + 1 {
                    let line = self.lines[self.i].clone();
                    self.i += 1;
                    let mut lc = Cursor::of(&line, 0);
                    let cond = if lc.eat_op("=>") {
                        None
                    } else {
                        let e = Self::expr(&mut lc)?;
                        lc.expect_op("=>")?;
                        Some(e)
                    };
                    let body = if lc.done() {
                        self.sub_block(indent + 1)?
                    } else {
                        self.inline_body(&mut lc, indent + 1)?
                    };
                    cases.push((cond, body));
                }
            }
            return Ok(Expr::new(ExprKind::Switch(subject, cases), at));
        }
        let e = Self::expr(c)?;
        if !c.done() {
            return Err(c.err(format!(
                "Unexpected {} here.",
                describe(c.peek().expect("not done"))
            )));
        }
        Ok(e)
    }

    /// The rest of an `if` starting at `at`, after the `if` keyword, with
    /// its `else if` and `else` branches.
    fn if_expr(&mut self, c: &mut Cursor, indent: usize, at: Span) -> Result<Expr, Error> {
        let cond = Self::expr(c)?;
        if !c.done() {
            return Err(c.err("Put the 'if' body on the following lines, indented."));
        }
        let mut branches = vec![(cond, self.sub_block(indent)?)];
        let mut otherwise = None;
        while self.i < self.lines.len() && self.lines[self.i].indent == indent {
            let line = self.lines[self.i].clone();
            if !matches!(line.toks.first(), Some(Tok::Ident(w)) if w == "else") {
                break;
            }
            self.i += 1;
            let mut lc = Cursor::of(&line, 1);
            if lc.eat_word("if") {
                let cond = Self::expr(&mut lc)?;
                branches.push((cond, self.sub_block(indent)?));
            } else {
                otherwise = Some(self.sub_block(indent)?);
                break;
            }
        }
        Ok(Expr::new(ExprKind::If(branches, otherwise), at))
    }

    // ---- expressions, by precedence

    /// An expression.
    fn expr(c: &mut Cursor) -> Result<Expr, Error> {
        let _deeper = Deeper::enter(c)?;
        Self::ternary(c)
    }

    /// `cond ? a : b`, right-associative.
    fn ternary(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let cond = Self::or(c)?;
        if c.eat_op("?") {
            let _deeper = Deeper::enter(c)?;
            let a = Self::ternary(c)?;
            c.expect_op(":")?;
            let b = Self::ternary(c)?;
            return Ok(Expr::new(
                ExprKind::Ternary(Box::new(cond), Box::new(a), Box::new(b)),
                at,
            ));
        }
        Ok(cond)
    }

    /// `a or b`.
    fn or(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let mut e = Self::and(c)?;
        // Each link of a chain is one level deeper in the tree it makes.
        let mut chain = Vec::new();
        while c.eat_word("or") {
            chain.push(Deeper::enter(c)?);
            e = Expr::new(
                ExprKind::Binary("or", Box::new(e), Box::new(Self::and(c)?)),
                at,
            );
        }
        Ok(e)
    }

    /// `a and b`.
    fn and(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let mut e = Self::equality(c)?;
        let mut chain = Vec::new();
        while c.eat_word("and") {
            chain.push(Deeper::enter(c)?);
            e = Expr::new(
                ExprKind::Binary("and", Box::new(e), Box::new(Self::equality(c)?)),
                at,
            );
        }
        Ok(e)
    }

    /// `a == b`, `a != b`.
    fn equality(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let mut e = Self::comparison(c)?;
        let mut chain = Vec::new();
        while let Some(Tok::Op(o @ ("==" | "!="))) = c.peek() {
            let op = *o;
            c.pos += 1;
            chain.push(Deeper::enter(c)?);
            e = Expr::new(
                ExprKind::Binary(op, Box::new(e), Box::new(Self::comparison(c)?)),
                at,
            );
        }
        Ok(e)
    }

    /// `<`, `>`, `<=`, `>=`.
    fn comparison(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let mut e = Self::additive(c)?;
        let mut chain = Vec::new();
        while let Some(Tok::Op(o @ ("<" | ">" | "<=" | ">="))) = c.peek() {
            let op = *o;
            c.pos += 1;
            chain.push(Deeper::enter(c)?);
            e = Expr::new(
                ExprKind::Binary(op, Box::new(e), Box::new(Self::additive(c)?)),
                at,
            );
        }
        Ok(e)
    }

    /// `+`, `-`.
    fn additive(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let mut e = Self::multiplicative(c)?;
        let mut chain = Vec::new();
        while let Some(Tok::Op(o @ ("+" | "-"))) = c.peek() {
            let op = *o;
            c.pos += 1;
            chain.push(Deeper::enter(c)?);
            e = Expr::new(
                ExprKind::Binary(op, Box::new(e), Box::new(Self::multiplicative(c)?)),
                at,
            );
        }
        Ok(e)
    }

    /// `*`, `/`, `%`.
    fn multiplicative(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let mut e = Self::unary(c)?;
        let mut chain = Vec::new();
        while let Some(Tok::Op(o @ ("*" | "/" | "%"))) = c.peek() {
            let op = *o;
            c.pos += 1;
            chain.push(Deeper::enter(c)?);
            e = Expr::new(
                ExprKind::Binary(op, Box::new(e), Box::new(Self::unary(c)?)),
                at,
            );
        }
        Ok(e)
    }

    /// Unary `-`, `+` and `not` (`!`), which bind tighter than any binary
    /// operator, as in Pine (OpenTern parsed `not` below the comparisons).
    fn unary(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let _deeper = match c.peek() {
            Some(Tok::Op("-" | "+" | "!")) => Some(Deeper::enter(c)?),
            Some(Tok::Ident(w)) if w == "not" => Some(Deeper::enter(c)?),
            _ => None,
        };
        if c.eat_op("-") {
            return Ok(Expr::new(
                ExprKind::Unary("-", Box::new(Self::unary(c)?)),
                at,
            ));
        }
        if c.eat_op("+") {
            return Self::unary(c);
        }
        if c.eat_op("!") || c.eat_word("not") {
            return Ok(Expr::new(
                ExprKind::Unary("not", Box::new(Self::unary(c)?)),
                at,
            ));
        }
        Self::postfix(c)
    }

    /// Indexes, fields and method calls after a primary expression.
    fn postfix(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let mut e = Self::primary(c)?;
        loop {
            if c.eat_op("[") {
                let i = Self::expr(c)?;
                c.expect_op("]")?;
                e = Expr::new(ExprKind::Index(Box::new(e), Box::new(i)), at);
            } else if matches!(c.peek(), Some(Tok::Op(".")))
                && matches!(c.peek_at(1), Some(Tok::Ident(_)))
            {
                c.pos += 1;
                let name = c.ident("a field or method name")?;
                if c.eat_op("(") {
                    let args = Self::args(c)?;
                    e = Expr::new(
                        ExprKind::MethodCall {
                            recv: Box::new(e),
                            name,
                            args,
                        },
                        at,
                    );
                } else {
                    e = Expr::new(ExprKind::Dot(Box::new(e), name), at);
                }
            } else {
                break;
            }
        }
        Ok(e)
    }

    /// Call arguments after the opening bracket.
    fn args(c: &mut Cursor) -> Result<Vec<Arg>, Error> {
        let mut args = Vec::new();
        if c.eat_op(")") {
            return Ok(args);
        }
        loop {
            let named = matches!(
                (c.peek(), c.peek_at(1)),
                (Some(Tok::Ident(_)), Some(Tok::Op("=")))
            );
            let name = if named {
                let n = c.ident("an argument name")?;
                c.pos += 1;
                Some(n)
            } else {
                None
            };
            args.push(Arg {
                name,
                value: Self::expr(c)?,
            });
            if c.eat_op(")") {
                break;
            }
            c.expect_op(",")?;
        }
        Ok(args)
    }

    /// A literal, a bracketed expression, a tuple, a name or a call.
    fn primary(c: &mut Cursor) -> Result<Expr, Error> {
        let at = c.here();
        let Some(t) = c.next() else {
            return Err(c.err("The line ends too early."));
        };
        let mk = |k: ExprKind| Ok(Expr::new(k, at));
        match t {
            Tok::Int(v) => mk(ExprKind::Int(*v)),
            Tok::Float(v) => mk(ExprKind::Float(*v)),
            Tok::Str(s) => mk(ExprKind::Str(s.clone())),
            Tok::Color(v) => mk(ExprKind::Color(*v)),
            Tok::Op("(") => {
                let e = Self::expr(c)?;
                c.expect_op(")")?;
                Ok(e)
            }
            Tok::Op("[") => {
                let mut items = Vec::new();
                if !c.eat_op("]") {
                    loop {
                        items.push(Self::expr(c)?);
                        if c.eat_op("]") {
                            break;
                        }
                        c.expect_op(",")?;
                    }
                }
                mk(ExprKind::Tuple(items))
            }
            Tok::Ident(w) => {
                match w.as_str() {
                    "true" => return mk(ExprKind::Bool(true)),
                    "false" => return mk(ExprKind::Bool(false)),
                    "na" if !matches!(c.peek(), Some(Tok::Op("("))) => return mk(ExprKind::Na),
                    "switch" if !matches!(c.peek(), Some(Tok::Ident(w)) if !KEYWORDS.contains(&w.as_str())) =>
                        {}
                    "if" | "switch" => {
                        return Err(Error::at_span(
                            at,
                            format!(
                                "Put '{w}' at the start of a line, with its body indented below."
                            ),
                        ));
                    }
                    _ => {}
                }
                let mut name = w.clone();
                while matches!(c.peek(), Some(Tok::Op(".")))
                    && matches!(c.peek_at(1), Some(Tok::Ident(_)))
                {
                    c.pos += 1;
                    if let Some(Tok::Ident(part)) = c.next() {
                        name.push('.');
                        name.push_str(part);
                    }
                }
                // Generic type arguments (array.new<float>, map.new<string, int>).
                if name.ends_with(".new") && matches!(c.peek(), Some(Tok::Op("<"))) {
                    let mut depth = 0;
                    let mut k = c.pos;
                    while let Some(t) = c.toks.get(k) {
                        match t {
                            Tok::Op("<") => depth += 1,
                            Tok::Op(">") => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            Tok::Ident(_) | Tok::Op(",") | Tok::Op(".") => {}
                            _ => break,
                        }
                        k += 1;
                    }
                    if depth == 0 && matches!(c.toks.get(k + 1), Some(Tok::Op("("))) {
                        let generic: String = c.toks[c.pos + 1..k]
                            .iter()
                            .map(|t| match t {
                                Tok::Ident(w) => w.clone(),
                                Tok::Op(o) => o.to_string(),
                                _ => String::new(),
                            })
                            .collect();
                        c.pos = k + 1;
                        // Keep the element type for array.new<string> etc.
                        name = format!("{name}<{generic}>");
                    }
                }
                if c.eat_op("(") {
                    let args = Self::args(c)?;
                    return mk(ExprKind::Call { callee: name, args });
                }
                mk(ExprKind::Name(name))
            }
            other => Err(Error::at_span(
                at,
                format!("Unexpected {}.", describe(other)),
            )),
        }
    }
}

/// Returns where a top-level `=>` is in `toks`.
fn arrow(toks: &[Tok]) -> Option<usize> {
    let mut depth = 0i32;
    toks.iter().position(|t| {
        match t {
            Tok::Op("(" | "[") => depth += 1,
            Tok::Op(")" | "]") => depth -= 1,
            _ => {}
        }
        depth == 0 && *t == Tok::Op("=>")
    })
}

/// Returns the open generic brackets in `toks`, the part being split.
fn generic_depth(toks: &[Tok]) -> i32 {
    let mut d = 0;
    for w in toks.windows(2) {
        if w[1] == Tok::Op("<")
            && matches!(&w[0], Tok::Ident(x) if matches!(x.as_str(), "new" | "array" | "map" | "matrix"))
        {
            d += 1;
        } else if w[1] == Tok::Op(">") && d > 0 {
            d -= 1;
        }
    }
    d
}

/// Returns how an error message names token `t`.
fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(w) => format!("\"{w}\""),
        Tok::Int(i) => i.to_string(),
        Tok::Float(f) => f.to_string(),
        Tok::Str(s) => format!("\"{s}\""),
        Tok::Color(c) => format!("#{c:08X}"),
        Tok::Op(o) => format!("'{o}'"),
    }
}

/// Tests the parser.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lines;

    /// Returns the statements of source `s`, panicking on a lex or parse error.
    fn parse(s: &str) -> Block {
        Parser::new(lines(s).unwrap()).program().unwrap()
    }

    /// Checks declarations, functions, if, for, switch and calls with named arguments.
    #[test]
    fn statements() {
        let b = parse(
            "indicator(\"T\", overlay = true)\nvar float acc = 0.0\nacc := acc + 1\n[m, s, h] = ta.macd(close, 12, 26, 9)\n\
             f(x, n = 2) => x * n\ng(a) =>\n    b = a + 1\n    b * 2\nx = if close > open\n    1\nelse if close < open\n    -1\nelse\n    0\n\
             for i = 0 to 3 by 1\n    acc += i\ny = switch\n    close > 1 => 1\n    => 0\nplot(close[1] + f(2), color = close > open ? color.green : color.red)",
        );
        assert_eq!(b.len(), 10);
        assert!(
            matches!(&b[1].kind, StmtKind::Decl { persist: Persist::Var, names, ty: Some(t), .. } if names == &["acc"] && t == "float")
        );
        assert!(matches!(&b[2].kind, StmtKind::Assign { op: ":=", .. }));
        assert!(matches!(&b[3].kind, StmtKind::Decl { names, .. } if names.len() == 3));
        assert!(
            matches!(&b[4].kind, StmtKind::Func { params, .. } if params.len() == 2 && params[1].1.is_some())
        );
        assert!(matches!(&b[5].kind, StmtKind::Func { body, .. } if body.len() == 2));
        assert!(
            matches!(&b[6].kind, StmtKind::Decl { value: Expr { kind: ExprKind::If(br, Some(_)), .. }, .. } if br.len() == 2)
        );
        assert!(matches!(&b[7].kind, StmtKind::For { body, .. } if body.len() == 1));
        assert!(
            matches!(&b[8].kind, StmtKind::Decl { value: Expr { kind: ExprKind::Switch(None, cases), .. }, .. } if cases.len() == 2)
        );
        let StmtKind::Expr(
            Expr {
                kind: ExprKind::Call { args, .. },
                ..
            },
            _,
        ) = &b[9].kind
        else {
            panic!()
        };
        assert_eq!(args[1].name.as_deref(), Some("color"));
        assert!(matches!(args[1].value.kind, ExprKind::Ternary(..)));
    }

    /// Checks user types, methods, generic collections, for-in loops and exports.
    #[test]
    fn types_methods_and_collections() {
        let b = parse(
            "type Point\n    float x = 0.0\n    int y\nmethod shift(Point this, float d) =>\n    this.x += d\n\
             Point p = Point.new(1.0, 2)\np.x := 3\na = array.new<float>(0)\nm = map.new<string, float>()\n\
             for [i, v] in a\n    p.shift(v)\nfor v in a\n    x = v\nv = a.get(0).x\nexport f(series float s) => s",
        );
        assert!(
            matches!(&b[0].kind, StmtKind::Type { fields, .. } if fields.len() == 2 && fields[0].default.is_some())
        );
        assert!(
            matches!(&b[1].kind, StmtKind::Func { method: true, params, .. } if params[0].2.as_deref() == Some("Point"))
        );
        assert!(matches!(&b[2].kind, StmtKind::Decl { ty: Some(t), .. } if t == "Point"));
        assert!(matches!(&b[3].kind, StmtKind::Assign { name, .. } if name == "p.x"));
        assert!(
            matches!(&b[4].kind, StmtKind::Decl { value: Expr { kind: ExprKind::Call { callee, .. }, .. }, .. } if callee == "array.new<float>")
        );
        assert!(
            matches!(&b[5].kind, StmtKind::Decl { value: Expr { kind: ExprKind::Call { callee, .. }, .. }, .. } if callee == "map.new<string,float>")
        );
        assert!(matches!(&b[6].kind, StmtKind::ForIn { idx: Some(_), .. }));
        assert!(matches!(&b[7].kind, StmtKind::ForIn { idx: None, .. }));
        assert!(matches!(
            &b[8].kind,
            StmtKind::Decl {
                value: Expr {
                    kind: ExprKind::Dot(..),
                    ..
                },
                ..
            }
        ));
        assert!(
            matches!(&b[9].kind, StmtKind::Func { params, .. } if params[0].2.as_deref() == Some("float"))
        );
    }

    /// Checks that very deep nesting is a compile error rather than a stack overflow.
    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        // Run on a thread with a small stack, as the app's workers have.
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                let deep = format!(
                    "//@version=5\nindicator(\"x\")\nplot({}close{})\n",
                    "(".repeat(5000),
                    ")".repeat(5000)
                );
                let e = crate::compile(&deep, "t", crate::Env::default()).expect_err("an error");
                assert!(e.to_string().contains("nested too deeply"), "{e}");
                let minus = format!(
                    "//@version=5\nindicator(\"x\")\nplot({}close)\n",
                    "-".repeat(5000)
                );
                assert!(crate::compile(&minus, "t", crate::Env::default()).is_err());
                // Nesting a script really uses still works, and runs.
                let ok = format!(
                    "//@version=5\nindicator(\"x\")\nplot({}close{})\n",
                    "(".repeat(40),
                    ")".repeat(40)
                );
                let s = crate::compile(&ok, "t", crate::Env::default()).unwrap();
                let bars: Vec<crate::bar::Bar> = (0..50)
                    .map(|i| crate::bar::Bar {
                        time: i * 60_000,
                        open: 1.0,
                        high: 2.0,
                        low: 0.5,
                        close: 1.5,
                        volume: 1.0,
                    })
                    .collect();
                let mut st = s.study(&crate::study::Inputs::default());
                let _ = st.run(
                    &bars,
                    crate::bar::Timeframe::new(1, crate::bar::Unit::Minute),
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Checks that long operator chains compile and run on a small stack.
    #[test]
    fn long_chains_dont_overflow_the_stack() {
        // 500 links: just under MAX_DEPTH, and it must still compile and run
        // on a quarter of Windows' 1 MB main thread (as built for release;
        // a debug build's frames are several times the size).
        for n in [250, 500, 20_000] {
            let stack = if cfg!(debug_assertions) {
                4 << 20
            } else {
                1 << 18
            };
            let ok = std::thread::Builder::new()
                .stack_size(stack)
                .spawn(move || {
                    let src = format!(
                        "//@version=5\nindicator(\"x\")\nplot(close{})\n",
                        " + close".repeat(n)
                    );
                    if let Ok(s) = crate::compile(&src, "t", crate::Env::default()) {
                        let bars: Vec<crate::bar::Bar> = (0..5)
                            .map(|i| crate::bar::Bar {
                                time: i * 60_000,
                                open: 1.0,
                                high: 2.0,
                                low: 0.5,
                                close: 1.5,
                                volume: 1.0,
                            })
                            .collect();
                        let mut st = s.study(&crate::study::Inputs::default());
                        let _ = st.run(
                            &bars,
                            crate::bar::Timeframe::new(1, crate::bar::Unit::Minute),
                        );
                    }
                })
                .unwrap()
                .join();
            assert!(ok.is_ok(), "{n} terms");
        }
    }

    /// Checks that a parse error reports the line it is on.
    #[test]
    fn errors_have_lines() {
        let e = Parser::new(lines("x = 1\nx = (2\n").unwrap())
            .program()
            .unwrap_err();
        assert_eq!(e.line, 2);
    }

    /// Checks that statements and expressions keep their line and column.
    #[test]
    fn nodes_keep_spans() {
        let b = parse("x = 1\nif close > open\n    y = ta.sma(close, 3) + 1");
        assert_eq!(b[0].span, Span::new(1, 1));
        let StmtKind::Expr(e, _) = &b[1].kind else {
            panic!()
        };
        let ExprKind::If(branches, _) = &e.kind else {
            panic!()
        };
        assert_eq!(branches[0].0.span, Span::new(2, 4));
        let inner = &branches[0].1[0];
        assert_eq!(inner.span, Span::new(3, 5));
        let StmtKind::Decl { value, .. } = &inner.kind else {
            panic!()
        };
        let ExprKind::Binary("+", call, one) = &value.kind else {
            panic!()
        };
        assert_eq!((call.span, one.span), (Span::new(3, 9), Span::new(3, 28)));
    }

    /// Checks that a syntax error reports its column.
    #[test]
    fn errors_have_columns() {
        let e = Parser::new(lines("x = 1\ny = (2 + )\n").unwrap())
            .program()
            .unwrap_err();
        assert_eq!((e.line, e.column), (2, 10));
        let e = crate::compile(
            "//@version=6\nindicator(\"x\")\nplot(nosuch + 1)",
            "t",
            crate::Env::default(),
        )
        .unwrap_err();
        assert_eq!((e.line, e.column), (3, 6), "{e}");
    }

    /// Checks that `not` binds tighter than comparisons, as in Pine.
    #[test]
    fn not_binds_tightly() {
        let b = parse("x = not a == b");
        let StmtKind::Decl { value, .. } = &b[0].kind else {
            panic!()
        };
        assert!(
            matches!(&value.kind, ExprKind::Binary("==", l, _) if matches!(l.kind, ExprKind::Unary("not", _)))
        );
    }

    /// Checks that `<` after a name is read as a comparison, not a generic.
    #[test]
    fn comparisons_are_not_generics() {
        let b = parse("x = close < open\ny = a.new < b");
        assert!(matches!(
            &b[0].kind,
            StmtKind::Decl {
                value: Expr {
                    kind: ExprKind::Binary("<", ..),
                    ..
                },
                ..
            }
        ));
        assert!(matches!(
            &b[1].kind,
            StmtKind::Decl {
                value: Expr {
                    kind: ExprKind::Binary("<", ..),
                    ..
                },
                ..
            }
        ));
    }
}
