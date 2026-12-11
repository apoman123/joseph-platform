// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The syntax tree. Every expression and statement keeps the [`Span`] of
//! its first token, so diagnostics (and the type and qualifier checker a
//! later wave adds) can point at a line and column.
//!
//! Ported from OpenTern `crates/pine/src/ast.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: expressions and
//! statements are wrapped in [`Expr`] and [`Stmt`] structs carrying a span
//! (OpenTern kept only a line on some statements); statements record
//! `export`, which OpenTern parsed and dropped.

use std::ops::Deref;

/// A place in the source: 1-based line and column (in characters, tabs
/// counted as four).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct Span {
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub col: u32,
}

impl Span {
    /// Returns the span at `line` and `col`.
    pub const fn new(line: u32, col: u32) -> Span {
        Span { line, col }
    }
}

/// An expression and where it starts.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    /// What the expression is.
    pub kind: ExprKind,
    /// Where it starts.
    pub span: Span,
}

impl Expr {
    /// Returns the expression `kind` starting at `span`.
    pub fn new(kind: ExprKind, span: Span) -> Expr {
        Expr { kind, span }
    }
}

impl Deref for Expr {
    type Target = ExprKind;

    fn deref(&self) -> &ExprKind {
        &self.kind
    }
}

/// The kinds of expression.
#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    /// An integer literal.
    Int(i64),
    /// A float literal.
    Float(f64),
    /// A string literal.
    Str(String),
    /// `true` or `false`.
    Bool(bool),
    /// A colour literal, 0xRRGGBBAA.
    Color(u32),
    /// `na`.
    Na,
    /// A name, possibly dotted: `close`, `color.red`, `ta.tr`, `p.x`.
    Name(String),
    /// A call of a named function.
    Call {
        /// The function's (possibly dotted) name.
        callee: String,
        /// The arguments.
        args: Vec<Arg>,
    },
    /// `x[n]`.
    Index(Box<Expr>, Box<Expr>),
    /// `expr.field` after a call or index (`a.get(0).x`).
    Dot(Box<Expr>, String),
    /// `expr.method(args)` after a call or index.
    MethodCall {
        /// The receiver.
        recv: Box<Expr>,
        /// The method name.
        name: String,
        /// The arguments.
        args: Vec<Arg>,
    },
    /// A unary operator (`-`, `not`).
    Unary(&'static str, Box<Expr>),
    /// A binary operator.
    Binary(&'static str, Box<Expr>, Box<Expr>),
    /// `cond ? a : b`.
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `if` branches (condition, block) and the `else` block.
    If(Vec<(Expr, Block)>, Option<Block>),
    /// `switch` with an optional subject, and its cases (`None` is `=>`).
    Switch(Option<Box<Expr>>, Vec<(Option<Expr>, Block)>),
    /// A `for` or `while` used as a value: its last iteration's.
    Loop(Box<Stmt>),
    /// `[a, b]` as a value (tuple returns, array literals in options).
    Tuple(Vec<Expr>),
}

/// A call argument.
#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    /// The parameter name, for a named argument.
    pub name: Option<String>,
    /// The value.
    pub value: Expr,
}

/// How a declared variable persists across bars.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Persist {
    /// Recomputed on every run.
    No,
    /// `var`: initialized once, rolled back on each realtime tick.
    Var,
    /// `varip`: initialized once, kept across realtime ticks.
    Varip,
}

/// A type qualifier written in a declaration or parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Qualifier {
    /// `const`.
    Const,
    /// `simple`.
    Simple,
    /// `series`.
    Series,
}

impl Qualifier {
    /// Returns the qualifier of a keyword.
    pub fn of(word: &str) -> Option<Qualifier> {
        match word {
            "const" => Some(Qualifier::Const),
            "simple" => Some(Qualifier::Simple),
            "series" => Some(Qualifier::Series),
            _ => None,
        }
    }

    /// Returns whether the qualifier depends on the chart (simple or series).
    pub fn chart_qualified(self) -> bool {
        matches!(self, Qualifier::Simple | Qualifier::Series)
    }
}

/// A function parameter: name, default, declared type and qualifier.
pub type Param = (String, Option<Expr>, Option<String>, Option<Qualifier>);

/// A field of a user-defined type.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeField {
    /// The field name.
    pub name: String,
    /// Its default value.
    pub default: Option<Expr>,
    /// Its declared type.
    pub ty: Option<String>,
    /// Declared `varip`.
    pub varip: bool,
}

/// A statement and where it starts.
#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    /// What the statement is.
    pub kind: StmtKind,
    /// Where it starts (after any `export`).
    pub span: Span,
    /// Preceded by `export` (in a library).
    pub export: bool,
}

impl Stmt {
    /// Returns the statement `kind` starting at `span`, not exported.
    pub fn new(kind: StmtKind, span: Span) -> Stmt {
        Stmt {
            kind,
            span,
            export: false,
        }
    }
}

impl Deref for Stmt {
    type Target = StmtKind;

    fn deref(&self) -> &StmtKind {
        &self.kind
    }
}

/// The kinds of statement.
#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    /// A declaration: `[var|varip] [type] name = value` or `[a, b] = value`.
    Decl {
        /// `var`, `varip` or neither.
        persist: Persist,
        /// The declared names (several for a tuple).
        names: Vec<String>,
        /// The declared type, if written (`float x = …`, `Point p = …`).
        ty: Option<String>,
        /// The qualifier written before the type (`const`, `simple`, `series`).
        qual: Option<Qualifier>,
        /// The value.
        value: Expr,
        /// 1-based line.
        line: usize,
    },
    /// `name := value` (also `+=` etc.); `name` may be dotted (`p.x`).
    Assign {
        /// The target.
        name: String,
        /// The operator.
        op: &'static str,
        /// The value.
        value: Expr,
        /// 1-based line.
        line: usize,
    },
    /// `expr.field := value` where `expr` isn't a plain name
    /// (`a.get(0).x := 1`).
    AssignField {
        /// The object.
        obj: Expr,
        /// The field.
        field: String,
        /// The operator.
        op: &'static str,
        /// The value.
        value: Expr,
        /// 1-based line.
        line: usize,
    },
    /// An expression on its own, and its line.
    Expr(Expr, usize),
    /// `for var = from to to [by step]`.
    For {
        /// The loop variable.
        var: String,
        /// The start.
        from: Expr,
        /// The end, re-evaluated each iteration in v6.
        to: Expr,
        /// The step.
        step: Option<Expr>,
        /// The body.
        body: Block,
        /// 1-based line.
        line: usize,
    },
    /// `for x in arr` / `for [i, x] in arr`.
    ForIn {
        /// The index variable.
        idx: Option<String>,
        /// The item variable.
        var: String,
        /// The collection.
        over: Expr,
        /// The body.
        body: Block,
        /// 1-based line.
        line: usize,
    },
    /// `while cond`.
    While {
        /// The condition.
        cond: Expr,
        /// The body.
        body: Block,
        /// 1-based line.
        line: usize,
    },
    /// `once [condition]` and its block, which runs the first time the
    /// condition holds on a closed bar and never again.
    Once {
        /// The condition; `None` is `true`.
        cond: Option<Expr>,
        /// The block.
        body: Block,
        /// 1-based line.
        line: usize,
    },
    /// `break`.
    Break,
    /// `continue`.
    Continue,
    /// A function or method definition.
    Func {
        /// The name.
        name: String,
        /// The parameters.
        params: Vec<Param>,
        /// The body.
        body: Block,
        /// 1-based line.
        line: usize,
        /// Declared with `method`.
        method: bool,
    },
    /// `type Name` with its fields.
    Type {
        /// The type name.
        name: String,
        /// The fields.
        fields: Vec<TypeField>,
        /// 1-based line.
        line: usize,
    },
    /// `enum Name` with members and their titles (the member's name when
    /// no title is given).
    Enum {
        /// The enum name.
        name: String,
        /// (member, title).
        members: Vec<(String, String)>,
        /// 1-based line.
        line: usize,
    },
    /// `import publisher/name/version as alias`.
    Import {
        /// The path as written.
        path: String,
        /// The alias.
        alias: String,
        /// 1-based line.
        line: usize,
    },
}

/// A sequence of statements.
pub type Block = Vec<Stmt>;
