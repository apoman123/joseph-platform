// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The static type and qualifier checker.
//!
//! It walks the spanned syntax tree once before compiling and gives every
//! expression a qualified type ([`types::Ty`]): a type (`int`, `float`,
//! `bool`, `color`, `string`, an enum, a unique parameter type such as
//! `plot_style`, a drawing, a collection or a user-defined type) and a
//! qualifier in Pine's lattice `const < input < simple < series`. Built-in
//! calls are resolved against TradingView's v6 reference signatures
//! ([`sigs`]); user functions are checked once per distinct set of argument
//! types, as Pine compiles them; methods resolve on the receiver's type.
//!
//! Errors use TradingView's wording where the manual gives it ("Cannot call
//! `ta.ema()` with the argument `length = len`. An argument of "series int"
//! type was used but a "simple int" is expected.", CE10101 for conditions)
//! and warnings follow CW10003 (history-dependent calls in local scopes),
//! CW10026 (inline input titles) and the manual's shadowing rules.
//!
//! The checker never guesses against a script: whatever it cannot type
//! (library members, v4 names, a built-in outside the reference) is
//! [`types::T::Any`], which fits everywhere, and name and arity errors are
//! left to the compiler. See `crates/pine/README.md` ("Type and qualifier
//! checker") for the rules and the known differences from TradingView.
//!
//! Written for Joseph; OpenTern had no checker (its `Cx::infer` only hinted
//! overloads).

mod sigs;
mod types;

use crate::ast::{self, Arg, Block, Expr, ExprKind, Qualifier, Span, Stmt, StmtKind};
use sigs::{Accept, Overload, Sigs, sigs};
use std::collections::{HashMap, HashSet};
use types::{Qual, T, Ty};

/// A diagnostic: where, what, and TradingView's code when it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Diagnostic {
    /// Where it applies.
    pub span: Span,
    /// TradingView's error or warning code (`CE10101`, `CW10003`).
    pub code: Option<&'static str>,
    /// The message.
    pub message: String,
}

/// What the checker found.
#[derive(Clone, Debug, Default)]
pub(crate) struct Report {
    /// Errors, in source order.
    pub errors: Vec<Diagnostic>,
    /// Warnings, in source order.
    pub warnings: Vec<Diagnostic>,
}

/// Checks `ast`, a script of Pine `version`; scripts before v5 are not
/// checked.
pub(crate) fn check(ast: &Block, version: u8) -> Report {
    if version < 5 {
        return Report::default();
    }
    let mut cx = Cx::new(version, ast);
    cx.register(ast);
    for (k, s) in ast.iter().enumerate() {
        cx.top = k;
        cx.stmt(s, false);
        if let StmtKind::Func { body, .. } = &s.kind
            && let Some(id) = cx.defs.iter().position(|d| std::ptr::eq(d.body, body))
        {
            cx.check_def(id);
        }
    }
    let mut report = Report {
        errors: cx.errors,
        warnings: cx.warnings,
    };
    for list in [&mut report.errors, &mut report.warnings] {
        list.sort_by_key(|d| (d.span.line, d.span.col));
        let mut seen = HashSet::new();
        list.retain(|d| seen.insert((d.span, d.message.clone())));
    }
    report
}

/// A variable in scope.
#[derive(Clone, Debug)]
struct Var {
    /// Its qualified type.
    ty: Ty,
    /// Declared with the `const` keyword: it can't be reassigned.
    konst: bool,
    /// Declared with an explicit qualifier, which reassignments keep.
    explicit_qual: Option<Qual>,
}

/// A user function or method definition.
#[derive(Debug)]
struct FnDef<'a> {
    /// Its parameters.
    params: &'a [ast::Param],
    /// Its body.
    body: &'a Block,
    /// The index of its statement in the script.
    order: usize,
}

/// A user-defined type.
#[derive(Clone, Debug, Default)]
struct Udt {
    /// Fields in order, with their types.
    fields: Vec<(String, T)>,
}

/// The checker's state.
struct Cx<'a> {
    /// The Pine version.
    version: u8,
    /// The built-in signatures.
    sigs: &'static Sigs,
    /// Variable scopes, innermost last.
    scopes: Vec<HashMap<String, Var>>,
    /// Where the current function's scopes start (the global scope is always visible).
    base: usize,
    /// The index of the top-level statement being checked.
    top: usize,
    /// Inside a function: the index of its definition; only globals
    /// declared before it are visible.
    limit: Option<usize>,
    /// The top-level statement that declared each global variable.
    global_order: HashMap<String, usize>,
    /// User function definitions.
    defs: Vec<FnDef<'a>>,
    /// Definitions by function name.
    funcs: HashMap<&'a str, Vec<usize>>,
    /// Method definitions by name.
    methods: HashMap<&'a str, Vec<usize>>,
    /// User-defined types by name.
    udts: HashMap<String, Udt>,
    /// Enums by name, with their members.
    enums: HashMap<String, Vec<String>>,
    /// Library aliases.
    libs: HashSet<String>,
    /// Declarations some `:=` changes, by (line, name).
    mutable: HashSet<(usize, String)>,
    /// How deep the walk is inside conditional or repeated code.
    cond: usize,
    /// User-function instantiations being checked.
    stack: Vec<usize>,
    /// Return types of checked instantiations.
    memo: HashMap<(usize, Vec<Ty>), Ty>,
    /// Whether each definition depends on history (`[]` or a stateful built-in).
    history: HashMap<usize, bool>,
    /// Built-in variables the script has read, for the shadowing rule.
    used_builtins: HashSet<String>,
    /// Inline input rows: (inline, group) → titled inputs on the row.
    inline_rows: HashMap<(String, String), usize>,
    /// Errors found.
    errors: Vec<Diagnostic>,
    /// Warnings found.
    warnings: Vec<Diagnostic>,
}

/// Returns a short source-like rendering of `e` for messages.
fn show(e: &Expr) -> String {
    let s = match &e.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => {
            let s = v.to_string();
            if s.contains('.') || s.contains('e') {
                s
            } else {
                format!("{s}.0")
            }
        }
        ExprKind::Str(s) => format!("\"{s}\""),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Color(c) => format!("#{:06X}", c >> 8),
        ExprKind::Na => "na".into(),
        ExprKind::Name(n) => n.clone(),
        ExprKind::Call { callee, args } => format!("{callee}({})", show_args(args)),
        ExprKind::Index(a, b) => format!("{}[{}]", show(a), show(b)),
        ExprKind::Dot(a, f) => format!("{}.{f}", show(a)),
        ExprKind::MethodCall { recv, name, args } => {
            format!("{}.{name}({})", show(recv), show_args(args))
        }
        ExprKind::Unary(op, x) if *op == "not" => format!("not {}", show(x)),
        ExprKind::Unary(op, x) => format!("{op}{}", show(x)),
        ExprKind::Binary(op, a, b) => format!("{} {op} {}", show(a), show(b)),
        ExprKind::Ternary(c, a, b) => format!("{} ? {} : {}", show(c), show(a), show(b)),
        ExprKind::If(..) => "if …".into(),
        ExprKind::Switch(..) => "switch …".into(),
        ExprKind::Loop(_) => "for …".into(),
        ExprKind::Tuple(items) => format!(
            "[{}]",
            items.iter().map(show).collect::<Vec<_>>().join(", ")
        ),
    };
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(59).collect::<String>())
    } else {
        s
    }
}

/// Renders call arguments for [`show`].
fn show_args(args: &[Arg]) -> String {
    args.iter()
        .map(|a| match &a.name {
            Some(n) => format!("{n} = {}", show(&a.value)),
            None => show(&a.value),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns whether `e` is a literal value.
fn is_literal(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Color(_)
            | ExprKind::Na
    )
}

/// An argument that fits no overload: its index, the parameter and what
/// that parameter expects.
type Mismatch = (usize, String, String);

/// Why arguments don't fit an overload's parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Miss {
    /// Too many or too few arguments.
    Shape,
    /// An argument names a parameter the overload doesn't have.
    Unknown,
    /// A parameter gets two arguments.
    Twice,
}

/// The output calls whose void result some published scripts assign
/// (`x = plotcandle(…)`); the checker lets that through.
const OUTPUTS: [&str; 7] = [
    "plotcandle",
    "plotbar",
    "plotshape",
    "plotchar",
    "plotarrow",
    "bgcolor",
    "barcolor",
];

/// The arguments of a call after binding: each parameter's argument types,
/// or why binding failed.
type Bound = Vec<Vec<(Ty, Option<usize>)>>;

impl<'a> Cx<'a> {
    /// Returns a checker for a script of `version`.
    fn new(version: u8, ast: &'a Block) -> Cx<'a> {
        Cx {
            version,
            sigs: sigs(),
            scopes: vec![HashMap::new()],
            base: 0,
            top: 0,
            limit: None,
            global_order: HashMap::new(),
            defs: Vec::new(),
            funcs: HashMap::new(),
            methods: HashMap::new(),
            udts: HashMap::new(),
            enums: HashMap::new(),
            libs: HashSet::new(),
            mutable: crate::compile::reassigned(ast),
            cond: 0,
            stack: Vec::new(),
            memo: HashMap::new(),
            history: HashMap::new(),
            used_builtins: HashSet::new(),
            inline_rows: HashMap::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Records an error at `span`.
    fn error(&mut self, span: Span, code: Option<&'static str>, message: String) {
        self.errors.push(Diagnostic {
            span,
            code,
            message,
        });
    }

    /// Records a warning at `span`.
    fn warn(&mut self, span: Span, code: Option<&'static str>, message: String) {
        self.warnings.push(Diagnostic {
            span,
            code,
            message,
        });
    }

    // ------------------------------------------------------------ declarations

    /// Collects the script's types, enums, functions and imports.
    fn register(&mut self, ast: &'a Block) {
        for (order, s) in ast.iter().enumerate() {
            match &s.kind {
                StmtKind::Type { name, .. } => {
                    self.udts.insert(name.clone(), Udt::default());
                }
                StmtKind::Enum { name, members, .. } => {
                    self.enums
                        .insert(name.clone(), members.iter().map(|m| m.0.clone()).collect());
                }
                StmtKind::Import { alias, .. } => {
                    self.libs.insert(alias.clone());
                }
                StmtKind::Func {
                    name,
                    params,
                    body,
                    method,
                    ..
                } => {
                    let id = self.defs.len();
                    self.defs.push(FnDef {
                        params,
                        body,
                        order,
                    });
                    self.funcs.entry(name.as_str()).or_default().push(id);
                    if *method {
                        self.methods.entry(name.as_str()).or_default().push(id);
                    }
                }
                _ => {}
            }
        }
        for s in ast {
            if let StmtKind::Type { name, fields, .. } = &s.kind {
                let fields = fields
                    .iter()
                    .map(|f| {
                        let t =
                            f.ty.as_deref()
                                .and_then(|t| self.parse_type(t))
                                .unwrap_or(T::Any);
                        (f.name.clone(), t)
                    })
                    .collect();
                self.udts.insert(name.clone(), Udt { fields });
            }
        }
    }

    /// Parses a written type, naming user types, enums and library types
    /// (library types are not known: `Any`).
    fn parse_type(&self, text: &str) -> Option<T> {
        let resolve = |n: &str| -> Option<T> {
            if self.udts.contains_key(n) {
                Some(T::Udt(n.into()))
            } else if self.enums.contains_key(n) {
                Some(T::Enum(n.into()))
            } else if n
                .split_once('.')
                .is_some_and(|(lib, _)| self.libs.contains(lib))
            {
                Some(T::Any)
            } else {
                None
            }
        };
        T::parse(text, &resolve)
    }

    /// Returns the variable `name` visible from here.
    fn lookup(&self, name: &str) -> Option<&Var> {
        self.scopes[self.base.max(1)..]
            .iter()
            .rev()
            .find_map(|s| s.get(name))
            .or_else(|| {
                self.scopes[0]
                    .get(name)
                    .filter(|_| self.global_visible(name))
            })
    }

    /// Returns whether the global `name` is visible here: inside a function,
    /// only globals declared before the function are.
    fn global_visible(&self, name: &str) -> bool {
        match (self.limit, self.global_order.get(name)) {
            (Some(limit), Some(order)) => *order < limit,
            _ => true,
        }
    }

    /// Returns whether `name` is declared in a scope enclosing the current one.
    fn in_outer_scope(&self, name: &str) -> bool {
        let n = self.scopes.len();
        if n <= 1 {
            return false;
        }
        self.scopes[self.base.max(1)..n - 1]
            .iter()
            .any(|s| s.contains_key(name))
            || (self.scopes[0].contains_key(name) && self.global_visible(name))
    }

    /// Declares `name` in the innermost scope.
    fn declare(&mut self, name: &str, var: Var) {
        if name == "_" {
            return;
        }
        if self.scopes.len() == 1 {
            self.global_order.insert(name.to_string(), self.top);
        }
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), var);
        }
    }

    /// Runs `f` in a new scope; `local` marks conditional or repeated code.
    fn scoped<R>(&mut self, local: bool, f: impl FnOnce(&mut Self) -> R) -> R {
        self.scopes.push(HashMap::new());
        if local {
            self.cond += 1;
        }
        let r = f(self);
        if local {
            self.cond -= 1;
        }
        self.scopes.pop();
        r
    }

    // -------------------------------------------------------------- compatibility

    /// Returns whether a value of type `from` can be used where `to` is
    /// expected (ignoring qualifiers), and how many int→float widenings
    /// that takes.
    fn fits_t(&self, from: &T, to: &T) -> Option<u32> {
        match (from, to) {
            (T::Any, _) | (_, T::Any) => Some(0),
            (T::Na, T::Bool | T::Unique(_)) if self.version >= 6 => None,
            (T::Na, T::Void | T::Tuple(_)) => None,
            (T::Na, _) => Some(0),
            (T::Int, T::Float) => Some(1),
            (T::Int | T::Float, T::Bool) if self.version < 6 => Some(1),
            (T::Unique(a), T::Unique(b)) => (a == b
                || (a.as_ref() == "plot_simple_display" && b.as_ref() == "plot_display"))
                .then_some(0),
            (T::Array(a), T::Array(b)) | (T::Matrix(a), T::Matrix(b)) => self.fits_elem(a, b),
            (T::Map(ka, va), T::Map(kb, vb)) => {
                Some(self.fits_elem(ka, kb)? + self.fits_elem(va, vb)?)
            }
            (T::Tuple(a), T::Tuple(b)) if a.len() == b.len() => {
                a.iter().zip(b).map(|(x, y)| self.fits_t(&x.t, &y.t)).sum()
            }
            (a, b) => (a == b).then_some(0),
        }
    }

    /// [`Cx::fits_t`] for collection elements: int and float elements are
    /// kept apart by Pine, but literal arrays often mix them, so an `int`
    /// element is accepted for a `float` one.
    fn fits_elem(&self, from: &T, to: &T) -> Option<u32> {
        match (from, to) {
            (T::Int, T::Float) => Some(1),
            (T::Int | T::Float, T::Bool) => None,
            _ => self.fits_t(from, to),
        }
    }

    /// Returns whether `from` fits a value of type `to` with qualifier at
    /// most `q`.
    fn fits(&self, from: &Ty, to: &T, q: Qual) -> Option<u32> {
        let cost = self.fits_t(&from.t, to)?;
        if !to.is_reference() && !from.t.is_reference() && from.t != T::Any && from.q > q {
            return None;
        }
        Some(cost)
    }

    /// Returns the type both `a` and `b` can be, if any.
    fn unify(&self, a: &Ty, b: &Ty) -> Option<Ty> {
        let q = a.q.max(b.q);
        let t = match (&a.t, &b.t) {
            (T::Any, _) | (_, T::Any) => T::Any,
            (T::Na, t) | (t, T::Na) => t.clone(),
            (T::Int, T::Float) | (T::Float, T::Int) => T::Float,
            (T::Tuple(x), T::Tuple(y)) if x.len() == y.len() => T::Tuple(
                x.iter()
                    .zip(y)
                    .map(|(p, r)| self.unify(p, r))
                    .collect::<Option<Vec<_>>>()?,
            ),
            (T::Array(x), T::Array(y)) if self.fits_elem(x, y).is_some() => b.t.clone(),
            (T::Array(x), T::Array(y)) if self.fits_elem(y, x).is_some() => a.t.clone(),
            (x, y) if x == y => x.clone(),
            (T::Unique(x), T::Unique(y)) if x.contains("display") && y.contains("display") => {
                T::Unique("plot_display".into())
            }
            (x, y) if x == y => x.clone(),
            _ => return None,
        };
        Some(Ty::new(t, q))
    }

    /// Returns `ty` as `want_t` would describe it in a message: the
    /// strongest qualifier `want_q` with the type.
    fn describe(t: &T, q: Qual) -> String {
        Ty::new(t.clone(), q).to_string()
    }

    // -------------------------------------------------------------- statements

    /// Checks the statements of `b` and returns the block's value.
    fn block(&mut self, b: &'a Block, want_value: bool) -> Ty {
        let mut last = Ty::void();
        for (k, s) in b.iter().enumerate() {
            let tail = want_value && k + 1 == b.len();
            last = self.stmt(s, tail);
        }
        last
    }

    /// Checks statement `s` and returns its value (for a block's last one).
    fn stmt(&mut self, s: &'a Stmt, want_value: bool) -> Ty {
        match &s.kind {
            StmtKind::Decl {
                persist,
                names,
                ty,
                qual,
                value,
                line,
            } => {
                let _ = persist;
                self.decl(s, names, ty.as_deref(), *qual, value, *line)
            }
            StmtKind::Assign {
                name, op, value, ..
            } => self.assign(s.span, name, op, value),
            StmtKind::AssignField {
                obj,
                field,
                op,
                value,
                ..
            } => {
                let ot = self.expr(obj);
                let ft = self.field(&ot, field);
                let v = self.expr(value);
                self.store(value, &v, &ft, op, field);
                ft
            }
            StmtKind::Expr(e, _) => match &e.kind {
                ExprKind::If(..) | ExprKind::Switch(..) if !want_value => {
                    self.conditional(e, false, false);
                    Ty::void()
                }
                // A block's last structure gives the block's value, which
                // may go unused: branches that disagree make it unknown.
                ExprKind::If(..) | ExprKind::Switch(..) => self.conditional(e, true, false),
                _ => self.expr(e),
            },
            StmtKind::For {
                var,
                from,
                to,
                step,
                body,
                ..
            } => {
                let mut t = T::Int;
                for x in [Some(from), Some(to), step.as_ref()].into_iter().flatten() {
                    let xt = self.expr(x);
                    self.numeric(x, &xt, "for");
                    if xt.t == T::Float {
                        t = T::Float;
                    }
                }
                self.scoped(true, |cx| {
                    cx.declare(
                        var,
                        Var {
                            ty: Ty::series(t),
                            konst: false,
                            explicit_qual: None,
                        },
                    );
                    cx.block(body, want_value)
                })
                .at_least(Qual::Series)
            }
            StmtKind::ForIn {
                idx,
                var,
                over,
                body,
                ..
            } => {
                let ot = self.expr(over);
                let (it, item) = match &ot.t {
                    T::Array(e) => (T::Int, (**e).clone()),
                    T::Matrix(e) => (T::Int, T::Array(e.clone())),
                    T::Map(k, v) => ((**k).clone(), (**v).clone()),
                    _ => (T::Any, T::Any),
                };
                self.scoped(true, |cx| {
                    if let Some(i) = idx {
                        cx.declare(
                            i,
                            Var {
                                ty: Ty::series(it),
                                konst: false,
                                explicit_qual: None,
                            },
                        );
                    }
                    cx.declare(
                        var,
                        Var {
                            ty: Ty::series(item),
                            konst: false,
                            explicit_qual: None,
                        },
                    );
                    cx.block(body, want_value)
                })
                .at_least(Qual::Series)
            }
            StmtKind::While { cond, body, .. } => self
                .scoped(true, |cx| {
                    let ct = cx.expr(cond);
                    cx.condition(cond, &ct, "while");
                    cx.block(body, want_value)
                })
                .at_least(Qual::Series),
            StmtKind::Once { cond, body, .. } => {
                if let Some(c) = cond {
                    let ct = self.expr(c);
                    self.condition(c, &ct, "once");
                }
                self.scoped(true, |cx| cx.block(body, false));
                Ty::void()
            }
            StmtKind::Break | StmtKind::Continue => Ty::void(),
            StmtKind::Func { .. }
            | StmtKind::Type { .. }
            | StmtKind::Enum { .. }
            | StmtKind::Import { .. } => Ty::void(),
        }
    }

    /// Checks a declaration and declares its names.
    fn decl(
        &mut self,
        s: &Stmt,
        names: &[String],
        ty: Option<&str>,
        qual: Option<Qualifier>,
        value: &'a Expr,
        line: usize,
    ) -> Ty {
        let v = self.expr(value);
        let explicit_qual = qual_of(qual);
        for n in names {
            self.shadowing(s.span, n);
        }
        if names.len() > 1 {
            let items = match &v.t {
                T::Tuple(items) if items.len() == names.len() => items.clone(),
                T::Tuple(items) => {
                    self.error(
                        value.span,
                        None,
                        format!(
                            "The expression returns {} values, but {} variables are declared.",
                            items.len(),
                            names.len()
                        ),
                    );
                    vec![Ty::any(); names.len()]
                }
                T::Any => vec![Ty::any(); names.len()],
                T::Void => {
                    self.error(
                        value.span,
                        None,
                        "Void expression cannot be assigned to a variable".into(),
                    );
                    vec![Ty::any(); names.len()]
                }
                _ => {
                    self.error(
                        value.span,
                        None,
                        format!(
                            "A tuple declaration needs a tuple, but `{}` is a \"{v}\" value.",
                            show(value)
                        ),
                    );
                    vec![Ty::any(); names.len()]
                }
            };
            for (n, it) in names.iter().zip(items) {
                let mut ty = if it.t == T::Na { Ty::any() } else { it };
                if self.version >= 6 && self.mutable.contains(&(line, n.clone())) {
                    ty.q = Qual::Series;
                }
                self.declare(
                    n,
                    Var {
                        ty,
                        konst: false,
                        explicit_qual: None,
                    },
                );
            }
            return v;
        }
        let name = names.first().map(String::as_str).unwrap_or("_");
        let output = matches!(&value.kind, ExprKind::Call { callee, .. } if OUTPUTS.contains(&callee.as_str()));
        if v.t == T::Void && !output {
            self.error(
                value.span,
                None,
                "Void expression cannot be assigned to a variable".into(),
            );
        }
        if matches!(v.t, T::Tuple(_)) {
            self.error(
                value.span,
                None,
                format!(
                    "`{}` returns several values; declare one variable for each: [a, b] = …",
                    show(value)
                ),
            );
        }
        let declared = ty.map(|t| self.parse_type(t).unwrap_or(T::Any));
        let mut var_ty = match &declared {
            Some(dt) => {
                let q = explicit_qual.unwrap_or(Qual::Series);
                if self.fits(&v, dt, q).is_none() && v.t != T::Void {
                    let want = Self::describe(
                        dt,
                        explicit_qual.unwrap_or(if dt.is_reference() { Qual::Series } else { v.q }),
                    );
                    let msg = if self.fits_t(&v.t, dt).is_some() {
                        format!(
                            "Variable \"{name}\" was declared with \"{}\" type. Cannot assign it an expression of type \"{v}\".",
                            Self::describe(dt, q)
                        )
                    } else {
                        format!(
                            "Variable \"{name}\" was declared with \"{want}\" type. Cannot assign it an expression of type \"{}\".",
                            if v.t == T::Na {
                                "na".into()
                            } else {
                                v.to_string()
                            }
                        )
                    };
                    self.error(value.span, None, msg);
                }
                Ty::new(dt.clone(), explicit_qual.unwrap_or(v.q))
            }
            None => {
                if value.kind == ExprKind::Na {
                    self.error(
                        value.span,
                        None,
                        "Value with NA type cannot be assigned to a variable that was defined without type keyword".into(),
                    );
                }
                if v.t == T::Na || v.t == T::Void || matches!(v.t, T::Tuple(_)) {
                    Ty::any()
                } else {
                    v.clone()
                }
            }
        };
        if explicit_qual.is_none()
            && self.version >= 6
            && self.mutable.contains(&(line, name.to_string()))
        {
            var_ty.q = Qual::Series;
        }
        let var = Var {
            ty: var_ty.clone(),
            konst: explicit_qual == Some(Qual::Const),
            explicit_qual,
        };
        self.declare(name, var);
        var_ty
    }

    /// Warns about (or rejects) a declaration of `name` that shadows another.
    fn shadowing(&mut self, span: Span, name: &str) {
        if name == "_" || name.contains('#') {
            return;
        }
        if self.scopes.last().is_some_and(|s| s.contains_key(name)) && self.scopes.len() > 1 {
            self.error(
                span,
                None,
                format!("Variable \"{name}\" is already declared in this scope."),
            );
            return;
        }
        if self.in_outer_scope(name) {
            self.warn(
                span,
                None,
                format!(
                    "Shadowing variable \"{name}\" which exists in parent scope. Did you want to use the \":=\" operator instead of \"=\"?"
                ),
            );
        } else if self.lookup(name).is_none() && self.sigs.vars.contains_key(name) {
            if self.used_builtins.contains(name) {
                self.error(
                    span,
                    None,
                    format!(
                        "Cannot declare a variable \"{name}\": the script already uses the built-in variable \"{name}\"."
                    ),
                );
            } else {
                self.warn(
                    span,
                    None,
                    format!("Shadowing built-in variable \"{name}\"."),
                );
            }
        }
    }

    /// Checks `name op value`.
    fn assign(&mut self, span: Span, name: &str, op: &str, value: &'a Expr) -> Ty {
        let v = self.expr(value);
        if let Some((obj, field)) = name.rsplit_once('.')
            && self.lookup(obj.split('.').next().unwrap_or(obj)).is_some()
        {
            let ot = self.name_type(obj);
            let ft = self.field(&ot, field);
            self.store(value, &v, &ft, op, field);
            return ft;
        }
        let Some(var) = self.lookup(name).cloned() else {
            return Ty::any();
        };
        if var.konst {
            self.error(
                span,
                None,
                format!(
                    "Cannot modify the variable \"{name}\" declared with the \"const\" keyword."
                ),
            );
        }
        let q = var.explicit_qual.unwrap_or(Qual::Series);
        let target = Ty::new(var.ty.t.clone(), q);
        self.store(value, &v, &target, op, name);
        var.ty
    }

    /// Checks storing `v` (from `value`) into a variable or field `name` of
    /// type `target` with `op`.
    fn store(&mut self, value: &Expr, v: &Ty, target: &Ty, op: &str, name: &str) {
        if v.t == T::Void {
            self.error(
                value.span,
                None,
                "Void expression cannot be assigned to a variable".into(),
            );
            return;
        }
        let result = if op == ":=" {
            v.clone()
        } else {
            let bin = &op[..1];
            match self.arith(bin, target, v) {
                Some(t) => t,
                None => {
                    self.error(
                        value.span,
                        None,
                        format!(
                            "Cannot call `operator {bin}` with the argument `expr1 = {}`. An argument of \"{v}\" type was used but a \"{target}\" is expected.",
                            show(value)
                        ),
                    );
                    return;
                }
            }
        };
        if self.fits(&result, &target.t, target.q).is_none() {
            self.error(
                value.span,
                None,
                format!(
                    "Cannot assign a value of the \"{result}\" type to \"{name}\", which is of the \"{target}\" type."
                ),
            );
        }
    }

    // -------------------------------------------------------------- expressions

    /// Reports a condition that isn't a `bool` (CE10101 for `if` and `switch`).
    fn condition(&mut self, e: &Expr, t: &Ty, what: &str) {
        if self.fits_t(&t.t, &T::Bool).is_some() && t.t != T::Na {
            return;
        }
        if t.t == T::Na && self.version < 6 {
            return;
        }
        if matches!(what, "if" | "switch") {
            self.error(
                e.span,
                Some("CE10101"),
                format!(
                    "The condition of the \"{what}\" statement must evaluate to a \"bool\" value."
                ),
            );
        } else {
            self.error(
                e.span,
                None,
                format!(
                    "Cannot use `{}` as the condition of `{what}`. An argument of \"{t}\" type was used but a \"series bool\" is expected.",
                    show(e)
                ),
            );
        }
    }

    /// Reports a non-numeric bound of a `for` loop.
    fn numeric(&mut self, e: &Expr, t: &Ty, what: &str) {
        if !t.t.is_numeric() && !t.t.is_open() {
            self.error(
                e.span,
                None,
                format!(
                    "Cannot use `{}` as a `{what}` loop bound. An argument of \"{t}\" type was used but a \"series int\" is expected.",
                    show(e)
                ),
            );
        }
    }

    /// Returns the type of `e`.
    fn expr(&mut self, e: &'a Expr) -> Ty {
        match &e.kind {
            ExprKind::Int(_) => Ty::konst(T::Int),
            ExprKind::Float(_) => Ty::konst(T::Float),
            ExprKind::Str(_) => Ty::konst(T::Str),
            ExprKind::Bool(_) => Ty::konst(T::Bool),
            ExprKind::Color(_) => Ty::konst(T::Color),
            ExprKind::Na => Ty::konst(T::Na),
            ExprKind::Name(n) => self.name_type(n),
            ExprKind::Call { callee, args } => self.call(e, callee, args),
            ExprKind::Index(target, offset) => self.index(target, offset),
            ExprKind::Dot(obj, field) => {
                let ot = self.expr(obj);
                self.field(&ot, field)
            }
            ExprKind::MethodCall { recv, name, args } => {
                let rt = self.expr(recv);
                self.method(e, recv, &rt, name, args)
            }
            ExprKind::Unary(op, x) => {
                let xt = self.expr(x);
                match *op {
                    "not" => {
                        if self.fits_t(&xt.t, &T::Bool).is_none()
                            || (xt.t == T::Na && self.version >= 6)
                        {
                            self.op_error("not", 0, x, &xt, "series bool");
                        }
                        Ty::new(T::Bool, xt.q)
                    }
                    _ => {
                        if !xt.t.is_numeric() && !xt.t.is_open() {
                            self.op_error(op, 0, x, &xt, "series float");
                            return Ty::any();
                        }
                        xt
                    }
                }
            }
            ExprKind::Binary(op, a, b) => self.binary(op, a, b),
            ExprKind::Ternary(c, a, b) => {
                let ct = self.expr(c);
                if (self.fits_t(&ct.t, &T::Bool).is_none() || (ct.t == T::Na && self.version >= 6))
                    && !ct.t.is_open()
                {
                    self.op_error("?:", 0, c, &ct, "series bool");
                }
                self.cond += 1;
                let at = self.expr(a);
                let bt = self.expr(b);
                self.cond -= 1;
                for (x, t) in [(a, &at), (b, &bt)] {
                    if matches!(t.t, T::Tuple(_)) {
                        self.error(
                            x.span,
                            None,
                            "The ternary operator can't return a tuple; use an if or switch structure.".into(),
                        );
                        return Ty::any();
                    }
                }
                match self.unify(&at, &bt) {
                    Some(t) => t.at_least(ct.q),
                    None => {
                        let want = Self::describe(&at.t, bt.q.max(at.q));
                        self.op_error("?:", 2, b, &bt, &want);
                        Ty::any()
                    }
                }
            }
            ExprKind::If(..) | ExprKind::Switch(..) => self.conditional(e, true, true),
            ExprKind::Loop(s) => self.stmt(s, true).at_least(Qual::Series),
            ExprKind::Tuple(items) => {
                let items: Vec<Ty> = items.iter().map(|x| self.expr(x)).collect();
                let q = items.iter().map(|t| t.q).max().unwrap_or(Qual::Const);
                Ty {
                    t: T::Tuple(items),
                    q,
                }
            }
        }
    }

    /// Reports an operator applied to an operand of the wrong type.
    fn op_error(&mut self, op: &str, k: usize, x: &Expr, t: &Ty, want: &str) {
        self.error(
            x.span,
            None,
            format!(
                "Cannot call `operator {op}` with the argument `expr{k} = {}`. An argument of \"{t}\" type was used but a \"{want}\" is expected.",
                show(x)
            ),
        );
    }

    /// Returns the result of arithmetic `op` on `a` and `b`, if they allow it.
    fn arith(&self, op: &str, a: &Ty, b: &Ty) -> Option<Ty> {
        let q = a.q.max(b.q);
        let t = match (&a.t, &b.t) {
            (T::Any, _) | (_, T::Any) => T::Any,
            (T::Str, T::Str | T::Na) | (T::Na, T::Str) if op == "+" => T::Str,
            (T::Int, T::Int) => T::Int,
            (T::Int | T::Float, T::Int | T::Float) => T::Float,
            (T::Na, x) | (x, T::Na) if x.is_numeric() => x.clone(),
            (T::Na, T::Na) => T::Na,
            (T::Unique(x), T::Unique(y))
                if (op == "+" || op == "-") && x.contains("display") && y.contains("display") =>
            {
                T::Unique("plot_display".into())
            }
            (T::Unique(x), T::Unique(y)) if op == "+" && x == y && x.as_ref() == "text_format" => {
                T::Unique(x.clone())
            }
            _ => return None,
        };
        Some(Ty::new(t, q))
    }

    /// Returns the type of `a op b`.
    fn binary(&mut self, op: &'static str, a: &'a Expr, b: &'a Expr) -> Ty {
        let at = self.expr(a);
        let lazy = matches!(op, "and" | "or") && self.version >= 6;
        if lazy {
            self.cond += 1;
        }
        let bt = self.expr(b);
        if lazy {
            self.cond -= 1;
        }
        let q = at.q.max(bt.q);
        match op {
            "and" | "or" => {
                for (k, (x, t)) in [(a, &at), (b, &bt)].into_iter().enumerate() {
                    if self.fits_t(&t.t, &T::Bool).is_none() || (t.t == T::Na && self.version >= 6)
                    {
                        self.op_error(op, k, x, t, "series bool");
                    }
                }
                Ty::new(T::Bool, q)
            }
            "==" | "!=" => {
                if self.version >= 6 {
                    for x in [a, b] {
                        if x.kind == ExprKind::Na {
                            self.error(
                                x.span,
                                None,
                                format!(
                                    "Cannot compare a value to \"na\" with `{op}`; use na() to test for na values."
                                ),
                            );
                            return Ty::new(T::Bool, q);
                        }
                    }
                }
                if self.unify(&at, &bt).is_none() && !(at.t.is_numeric() && bt.t.is_numeric()) {
                    let want = Self::describe(&at.t, bt.q);
                    self.op_error(op, 1, b, &bt, &want);
                }
                Ty::new(T::Bool, q)
            }
            "<" | ">" | "<=" | ">=" => {
                for (k, (x, t)) in [(a, &at), (b, &bt)].into_iter().enumerate() {
                    if !t.t.is_numeric() && !t.t.is_open() {
                        self.op_error(op, k, x, t, "series float");
                    }
                }
                Ty::new(T::Bool, q)
            }
            _ => match self.arith(op, &at, &bt) {
                Some(t) => t,
                None => {
                    let (k, x, t, other) = if at.t.is_numeric() || at.t == T::Str {
                        (1, b, &bt, &at)
                    } else {
                        (0, a, &at, &bt)
                    };
                    let want = if other.t == T::Str && op == "+" {
                        Self::describe(&T::Str, t.q)
                    } else {
                        Self::describe(&T::Float, t.q)
                    };
                    self.op_error(op, k, x, t, &want);
                    Ty::any()
                }
            },
        }
    }

    /// Checks an `if` or `switch` and returns its value's type when
    /// `want_value` (branches of a statement need not agree).
    fn conditional(&mut self, e: &'a Expr, want_value: bool, strict: bool) -> Ty {
        let mut q = Qual::Const;
        let mut values: Vec<(Span, Ty)> = Vec::new();
        let mut has_default = false;
        match &e.kind {
            ExprKind::If(branches, other) => {
                for (k, (c, body)) in branches.iter().enumerate() {
                    if k > 0 {
                        self.cond += 1;
                    }
                    let ct = self.expr(c);
                    if k > 0 {
                        self.cond -= 1;
                    }
                    self.condition(c, &ct, "if");
                    q = q.max(ct.q);
                    let v = self.scoped(true, |cx| cx.block(body, want_value));
                    values.push((body.last().map_or(c.span, |s| s.span), v));
                }
                if let Some(body) = other {
                    has_default = true;
                    let v = self.scoped(true, |cx| cx.block(body, want_value));
                    values.push((body.last().map_or(e.span, |s| s.span), v));
                }
            }
            ExprKind::Switch(subject, cases) => {
                let st = subject.as_ref().map(|s| self.expr(s));
                if let Some(st) = &st {
                    q = q.max(st.q);
                }
                for (k, (c, body)) in cases.iter().enumerate() {
                    match c {
                        Some(c) => {
                            if k > 0 {
                                self.cond += 1;
                            }
                            let ct = self.expr(c);
                            if k > 0 {
                                self.cond -= 1;
                            }
                            q = q.max(ct.q);
                            match &st {
                                Some(st) => {
                                    if self.unify(st, &ct).is_none() {
                                        let want = Self::describe(&st.t, ct.q);
                                        self.op_error("==", 1, c, &ct, &want);
                                    }
                                }
                                None => self.condition(c, &ct, "switch"),
                            }
                        }
                        None => has_default = true,
                    }
                    let v = self.scoped(true, |cx| cx.block(body, want_value));
                    values.push((body.last().map_or(e.span, |s| s.span), v));
                }
            }
            _ => return Ty::any(),
        }
        if !want_value {
            return Ty::void();
        }
        let mut out: Option<Ty> = None;
        for (span, v) in &values {
            if v.t == T::Void {
                continue;
            }
            out = match out {
                None => Some(v.clone()),
                Some(prev) => match self.unify(&prev, v) {
                    Some(t) => Some(t),
                    None => {
                        if strict {
                            self.error(
                                *span,
                                None,
                                format!(
                                    "All the branches of a conditional structure must return the same type: \"{prev}\" and \"{v}\" don't match."
                                ),
                            );
                        }
                        return Ty::any();
                    }
                },
            };
        }
        let mut t = out.unwrap_or_else(Ty::void);
        if !has_default && t.t == T::Bool {
            // v6: an unmatched bool structure gives false.
        }
        if matches!(t.t, T::Tuple(_)) {
            t = t.at_least(Qual::Simple);
            let qmax = match &t.t {
                T::Tuple(items) => items.iter().map(|i| i.q).max().unwrap_or(Qual::Simple),
                _ => Qual::Simple,
            };
            t = t.at_least(qmax);
        }
        t.at_least(q)
    }

    /// Returns the type of `target[offset]`.
    fn index(&mut self, target: &'a Expr, offset: &'a Expr) -> Ty {
        let tt = self.expr(target);
        let ot = self.expr(offset);
        if !matches!(ot.t, T::Int | T::Any | T::Na) {
            self.error(
                offset.span,
                None,
                format!(
                    "Cannot call `operator []` with the argument `expr1 = {}`. An argument of \"{ot}\" type was used but a \"series int\" is expected.",
                    show(offset)
                ),
            );
        }
        if self.version >= 6 {
            if is_literal(target) {
                self.error(
                    target.span,
                    None,
                    "The history-referencing operator [] can't be used on a literal value.".into(),
                );
            } else if self.is_field(target) {
                self.error(
                    target.span,
                    None,
                    format!(
                        "The history-referencing operator [] can't be used on the field `{}` directly; assign it to a variable first.",
                        show(target)
                    ),
                );
            }
        }
        match &tt.t {
            T::Void => {
                self.error(
                    target.span,
                    None,
                    "Cannot use the history of a void expression.".into(),
                );
                Ty::any()
            }
            T::Tuple(_) => Ty::any(),
            T::Na => Ty::any(),
            _ => tt.at_least(Qual::Series),
        }
    }

    /// Returns whether `e` reads a field of a user-defined type (`p.x`).
    fn is_field(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Dot(obj, _) => {
                let saved = (self.errors.len(), self.warnings.len());
                let ot = self.expr_quiet(obj);
                self.errors.truncate(saved.0);
                self.warnings.truncate(saved.1);
                matches!(ot.t, T::Udt(_))
            }
            ExprKind::Name(n) => match n.rsplit_once('.') {
                Some((obj, _)) if self.lookup(obj.split('.').next().unwrap_or(obj)).is_some() => {
                    matches!(self.name_type(obj).t, T::Udt(_))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// The type of `e` without recording uses (for [`Cx::is_field`]).
    fn expr_quiet(&mut self, e: &Expr) -> Ty {
        match &e.kind {
            ExprKind::Name(n) => self.name_type(n),
            _ => Ty::any(),
        }
    }

    /// Returns the type of field `field` of a value of type `ot`.
    fn field(&mut self, ot: &Ty, field: &str) -> Ty {
        match &ot.t {
            T::Udt(n) => {
                let t = self.udts.get(n.as_ref()).and_then(|u| {
                    u.fields
                        .iter()
                        .find(|(f, _)| f == field)
                        .map(|(_, t)| t.clone())
                });
                Ty::series(t.unwrap_or(T::Any))
            }
            T::Obj(n) if n.as_ref() == "chart.point" => Ty::series(match field {
                "index" | "time" => T::Int,
                "price" => T::Float,
                _ => T::Any,
            }),
            _ => Ty::any(),
        }
    }

    /// Returns the type of the (possibly dotted) name `n`.
    fn name_type(&mut self, n: &str) -> Ty {
        if let Some(v) = self.lookup(n) {
            return v.ty.clone();
        }
        if let Some((head, _)) = n.split_once('.')
            && self.lookup(head).is_some()
        {
            let (obj, field) = n.rsplit_once('.').unwrap_or((n, ""));
            let ot = self.name_type(obj);
            return self.field(&ot, field);
        }
        if let Some(t) = self.sigs.vars.get(n) {
            self.used_builtins.insert(n.to_string());
            if n == "na" {
                return Ty::konst(T::Na);
            }
            return t.clone();
        }
        if let Some(t) = self.sigs.consts.get(n) {
            return match n {
                "true" | "false" => Ty::konst(T::Bool),
                _ => t.clone(),
            };
        }
        if let Some((en, _)) = n.rsplit_once('.')
            && self.enums.contains_key(en)
        {
            return Ty::konst(T::Enum(en.into()));
        }
        Ty::any()
    }

    // -------------------------------------------------------------- calls

    /// Returns the type of the call `callee(args)` (expression `e`).
    fn call(&mut self, e: &'a Expr, callee: &'a str, args: &'a [Arg]) -> Ty {
        // A method on a variable or one of its fields: `arr.push(x)`.
        if let Some((recv, m)) = callee.rsplit_once('.')
            && self
                .lookup(recv.split('.').next().unwrap_or(recv))
                .is_some()
        {
            let rt = self.name_type(recv);
            let recv_expr = Expr::new(ExprKind::Name(recv.to_string()), e.span);
            return self.method_on(e, &recv_expr, &rt, m, args);
        }
        if let Some(ids) = self.funcs.get(callee).cloned() {
            let tys = self.arg_types(args);
            return self.user_call(e, callee, &ids, args, &tys, None);
        }
        if let Some((lib, _)) = callee.split_once('.')
            && self.libs.contains(lib)
        {
            self.arg_types(args);
            return Ty::any();
        }
        if let Some((ty, f)) = callee.rsplit_once('.')
            && self.udts.contains_key(ty)
        {
            return self.udt_call(e, ty, f, args);
        }
        let tys = self.arg_types(args);
        self.builtin(e, callee, args, &tys)
    }

    /// Types each argument of a call.
    fn arg_types(&mut self, args: &'a [Arg]) -> Vec<Ty> {
        args.iter().map(|a| self.expr(&a.value)).collect()
    }

    /// Returns the type of `T.new(…)` or `T.copy(…)` on a user-defined type.
    fn udt_call(&mut self, e: &Expr, ty: &str, f: &str, args: &'a [Arg]) -> Ty {
        let tys = self.arg_types(args);
        let result = Ty::series(T::Udt(ty.into()));
        if f != "new" {
            return if f == "copy" { result } else { Ty::any() };
        }
        let fields = self
            .udts
            .get(ty)
            .map(|u| u.fields.clone())
            .unwrap_or_default();
        let mut pos = 0;
        for (a, t) in args.iter().zip(&tys) {
            let field = match &a.name {
                Some(n) => fields.iter().find(|(f, _)| f == n),
                None => {
                    pos += 1;
                    fields.get(pos - 1)
                }
            };
            let Some((fname, ft)) = field else { continue };
            if self.fits(t, ft, Qual::Series).is_none() {
                let want = Self::describe(ft, Qual::Series);
                self.arg_error(e, &format!("{ty}.new"), fname, &a.value, t, &want);
            }
        }
        result
    }

    /// Reports an argument of the wrong type.
    fn arg_error(&mut self, _call: &Expr, f: &str, param: &str, arg: &Expr, t: &Ty, want: &str) {
        let got = if t.t == T::Na {
            "na".to_string()
        } else {
            t.to_string()
        };
        self.error(
            arg.span,
            None,
            format!(
                "Cannot call `{f}()` with the argument `{param} = {}`. An argument of \"{got}\" type was used but a \"{want}\" is expected.",
                show(arg)
            ),
        );
    }

    /// Returns the type of method `m` on `recv` of type `rt` (`e` is the call).
    fn method(&mut self, e: &'a Expr, recv: &'a Expr, rt: &Ty, m: &'a str, args: &'a [Arg]) -> Ty {
        self.method_on(e, recv, rt, m, args)
    }

    /// [`Cx::method`] where the receiver may be synthesized.
    fn method_on(&mut self, e: &'a Expr, recv: &Expr, rt: &Ty, m: &str, args: &'a [Arg]) -> Ty {
        let tys = self.arg_types(args);
        // User methods first, by the type of their first parameter.
        if let Some(ids) = self.methods.get(m).cloned() {
            let fitting: Vec<usize> = ids
                .iter()
                .copied()
                .filter(|&id| {
                    let this = self.defs[id]
                        .params
                        .first()
                        .and_then(|p| p.2.as_deref())
                        .and_then(|t| self.parse_type(t));
                    match this {
                        Some(t) => self.fits_t(&rt.t, &t).is_some(),
                        None => true,
                    }
                })
                .collect();
            if !fitting.is_empty() {
                let mut all = vec![rt.clone()];
                all.extend(tys);
                return self.user_call(e, m, &fitting, args, &all, Some(recv));
            }
        }
        if rt.t == T::Any {
            return Ty::any();
        }
        if let (T::Udt(n), "copy") = (&rt.t, m) {
            return Ty::series(T::Udt(n.clone()));
        }
        let Some(cands) = self.sigs.methods.get(m) else {
            return Ty::any();
        };
        let func = cands
            .iter()
            .find(|(_, this)| {
                this.iter()
                    .any(|t| self.fits_t(&rt.t, t).is_some() && rt.t != T::Na)
            })
            .map(|(f, _)| f.clone());
        let Some(func) = func else {
            return Ty::any();
        };
        let mut all = vec![rt.clone()];
        all.extend(tys);
        let mut full: Vec<Arg> = vec![Arg {
            name: None,
            value: recv.clone(),
        }];
        full.extend(args.iter().cloned());
        self.builtin(e, &func, &full, &all)
    }

    /// Returns the type of a built-in call `e`, resolved against the
    /// reference's overloads (`args` only name the arguments in messages).
    fn builtin(&mut self, e: &Expr, callee: &str, args: &[Arg], tys: &[Ty]) -> Ty {
        // History-dependent built-ins called conditionally (CW10003).
        if self.cond > 0 && history_builtin(callee) {
            self.warn(
                e.span,
                Some("CW10003"),
                format!(
                    "The function \"{callee}\" should be called on each calculation for consistency. It is recommended to extract the call from this scope."
                ),
            );
        }
        if callee == "input" || callee.starts_with("input.") {
            self.inline_input(e, callee, args);
        }
        if let Some(generic) = callee
            .strip_prefix("array.new<")
            .or_else(|| callee.strip_prefix("matrix.new<"))
            .or_else(|| callee.strip_prefix("map.new<"))
            .and_then(|g| g.strip_suffix('>'))
        {
            let kind = callee.split('.').next().unwrap_or("array");
            let t = self
                .parse_type(&format!("{kind}<{generic}>"))
                .unwrap_or(T::Any);
            let elem = match &t {
                T::Array(e) | T::Matrix(e) => (**e).clone(),
                _ => T::Any,
            };
            if let Some((k, (a, at))) = args.iter().zip(tys).enumerate().next_back()
                && kind != "map"
                && (a.name.as_deref() == Some("initial_value")
                    || (a.name.is_none() && k == if kind == "array" { 1 } else { 2 }))
                && self.fits(at, &elem, Qual::Series).is_none()
            {
                let want = Self::describe(&elem, Qual::Series);
                self.arg_error(
                    e,
                    &format!("{kind}.new<{generic}>"),
                    "initial_value",
                    &a.value,
                    at,
                    &want,
                );
            }
            return Ty::series(t);
        }
        match callee {
            "array.from" => {
                let mut t: Option<Ty> = None;
                for (a, at) in args.iter().zip(tys) {
                    t = match t {
                        None => Some(at.clone()),
                        Some(prev) => match self.unify(&prev, at) {
                            Some(u) => Some(u),
                            None => {
                                let want = Self::describe(&prev.t, Qual::Series);
                                self.arg_error(e, callee, "arg", &a.value, at, &want);
                                return Ty::series(T::Array(Box::new(T::Any)));
                            }
                        },
                    };
                }
                let elem = t.map_or(T::Any, |t| if t.t == T::Na { T::Any } else { t.t });
                return Ty::series(T::Array(Box::new(elem)));
            }
            "max_bars_back" => return Ty::void(),
            // v5 still has the bool overloads v6 removed.
            "nz" | "fixnan" if self.version < 6 && tys.first().is_some_and(|t| t.t == T::Bool) => {
                let q = tys.iter().map(|t| t.q).max().unwrap_or(Qual::Series);
                return Ty::new(T::Bool, q);
            }
            // `timestamp()` of constants folds to a constant, which
            // `input.time()` defaults rely on.
            "timestamp"
                if tys
                    .iter()
                    .all(|t| t.q == Qual::Const && !t.t.is_reference()) =>
            {
                return Ty::konst(T::Int);
            }
            _ => {}
        }
        let Some(overloads) = self.sigs.funcs.get(callee) else {
            return Ty::any();
        };
        let mut best: Option<(u32, usize, Qual, usize, Ty)> = None;
        // An argument given twice, or named for another overload, is the
        // compiler's error to report.
        let mut twice = false;
        let mut nearest: Option<(usize, usize, Vec<Mismatch>)> = None;
        for (k, o) in overloads.iter().enumerate() {
            let bound = match Self::bind(o, args, tys) {
                Ok(b) => b,
                Err(Miss::Twice) => {
                    twice = true;
                    continue;
                }
                Err(Miss::Unknown) => {
                    // The positional arguments suit this overload: the
                    // script meant it, with a wrong argument name, which
                    // the compiler reports.
                    let positional = args.iter().zip(tys).take_while(|(a, _)| a.name.is_none());
                    twice |= positional.enumerate().all(|(k, (_, t))| {
                        o.params
                            .get(k)
                            .is_some_and(|p| self.accepts(callee, o, p, t, tys).is_some())
                    });
                    continue;
                }
                Err(Miss::Shape) => continue,
            };
            let mut cost = 0;
            // How many types the bound parameters take: fewer is more specific.
            let mut breadth = 0;
            let mut bad = Vec::new();
            for (p, items) in o.params.iter().zip(&bound) {
                if !items.is_empty() {
                    breadth += p.accepts.len();
                }
                for (t, ai) in items {
                    match self.accepts(callee, o, p, t, tys) {
                        Some(c) => cost += c,
                        None => {
                            let want = self.want(callee, p, t, tys);
                            bad.push((ai.unwrap_or(0), p.name.clone(), want));
                        }
                    }
                }
            }
            if bad.is_empty() {
                let ret = self.ret(callee, o, args, tys);
                let key = (cost, breadth, ret.q, k);
                if best.as_ref().is_none_or(|b| key < (b.0, b.1, b.2, b.3)) {
                    best = Some((cost, breadth, ret.q, k, ret));
                }
            } else if nearest.as_ref().is_none_or(|n| bad.len() < n.0) {
                nearest = Some((bad.len(), k, bad));
            }
        }
        if let Some((.., ret)) = best {
            return ret;
        }
        if let Some((_, _, bad)) = nearest.filter(|_| !twice)
            && let Some((ai, param, want)) = bad.into_iter().next()
            && let (Some(a), Some(t)) = (args.get(ai), tys.get(ai))
        {
            let param = if param.contains("...") {
                param.split(',').next().unwrap_or("arg").to_string()
            } else {
                param
            };
            self.arg_error(e, callee, &param, &a.value, t, &want);
        }
        Ty::any()
    }

    /// Binds `args` (with types `tys`) to the parameters of `o`: each
    /// parameter's arguments with their index, or why they don't fit its
    /// shape.
    fn bind(o: &Overload, args: &[Arg], tys: &[Ty]) -> Result<Bound, Miss> {
        let mut out: Bound = vec![Vec::new(); o.params.len()];
        let mut pos = 0;
        for (k, (a, t)) in args.iter().zip(tys).enumerate() {
            let slot = match &a.name {
                Some(n) => o
                    .params
                    .iter()
                    .position(|p| &p.name == n)
                    .ok_or(Miss::Unknown)?,
                None => {
                    while pos < o.params.len() && !out[pos].is_empty() && !o.params[pos].variadic {
                        pos += 1;
                    }
                    if pos >= o.params.len() {
                        return Err(Miss::Shape);
                    }
                    let s = pos;
                    if !o.params[pos].variadic {
                        pos += 1;
                    }
                    s
                }
            };
            if !out[slot].is_empty() && !o.params[slot].variadic {
                return Err(Miss::Twice);
            }
            out[slot].push((t.clone(), Some(k)));
        }
        for (p, items) in o.params.iter().zip(&out) {
            if !p.optional && items.is_empty() {
                return Err(Miss::Shape);
            }
        }
        Ok(out)
    }

    /// Returns the collection type of a call's first argument.
    fn collection(tys: &[Ty]) -> Option<&T> {
        tys.first().map(|t| &t.t)
    }

    /// Returns whether parameter `p` of `callee` accepts `t`, and the cost.
    fn accepts(
        &self,
        callee: &str,
        o: &Overload,
        p: &sigs::Param,
        t: &Ty,
        tys: &[Ty],
    ) -> Option<u32> {
        let _ = o;
        if t.t == T::Any {
            return Some(0);
        }
        if t.t == T::Void {
            return None;
        }
        // v5 relaxations of rules v6 made stricter.
        if self.version < 6 {
            if p.name == "offset" && t.t.is_numeric() {
                return (t.t == T::Int).then_some(0);
            }
            if matches!(callee, "na" | "nz" | "fixnan") && t.t == T::Bool {
                return Some(0);
            }
        }
        if callee.starts_with("request.security") && p.name == "expression" {
            return Some(0);
        }
        // `na()` takes any reference: user objects, maps, chart points.
        if callee == "na" && (t.t.is_reference() || matches!(t.t, T::Enum(_))) {
            return Some(0);
        }
        p.accepts
            .iter()
            .filter_map(|a| self.accept_one(a, p, t, tys))
            .min()
    }

    /// Returns whether one accepted type `a` of parameter `p` takes `t`.
    fn accept_one(&self, a: &Accept, p: &sigs::Param, t: &Ty, tys: &[Ty]) -> Option<u32> {
        match a {
            // fill() of two hlines also takes the gradient arguments.
            Accept::Ty(T::Obj(want), _) if want.as_ref() == "plot" => match &t.t {
                T::Obj(n) if matches!(n.as_ref(), "plot" | "hline") => Some(0),
                T::Na => Some(0),
                _ => None,
            },
            Accept::Ty(want, q) => self.fits(t, want, *q),
            Accept::AnyOf(kind) => match (&t.t, *kind) {
                (T::Array(_), "array") | (T::Matrix(_), "matrix") | (T::Map(..), "map") => Some(0),
                (T::Na, _) => Some(0),
                _ => None,
            },
            Accept::Elem => match Self::collection(tys) {
                Some(T::Array(e) | T::Matrix(e)) => self.fits(t, e, Qual::Series),
                _ => Some(0),
            },
            Accept::MapItem => match Self::collection(tys) {
                Some(T::Map(k, v)) => {
                    let want = if p.name == "key" { k } else { v };
                    self.fits(t, want, Qual::Series)
                }
                _ => Some(0),
            },
            Accept::Anything | Accept::TupleOf => Some(0),
            Accept::Enum(q) => match &t.t {
                T::Enum(_) if t.q <= *q => Some(0),
                T::Na => Some(0),
                _ => None,
            },
        }
    }

    /// Returns how a message names what parameter `p` expects for `t`.
    fn want(&self, callee: &str, p: &sigs::Param, t: &Ty, tys: &[Ty]) -> String {
        let _ = callee;
        let pick = p
            .accepts
            .iter()
            .find(|a| matches!(a, Accept::Ty(w, _) if *w == t.t))
            .or_else(|| {
                p.accepts
                    .iter()
                    .find(|a| matches!(a, Accept::Ty(w, _) if self.fits_t(&t.t, w).is_some()))
            })
            .or(p.accepts.first());
        match pick {
            Some(Accept::Ty(w, q)) => Self::describe(w, *q),
            Some(Accept::Elem) => match Self::collection(tys) {
                Some(T::Array(e) | T::Matrix(e)) => Self::describe(e, Qual::Series),
                _ => "series <element type>".into(),
            },
            Some(Accept::MapItem) => match Self::collection(tys) {
                Some(T::Map(k, v)) => {
                    Self::describe(if p.name == "key" { k } else { v }, Qual::Series)
                }
                _ => "series <element type>".into(),
            },
            Some(Accept::AnyOf(kind)) => format!("{kind}<type>"),
            Some(Accept::Enum(q)) => format!("{} enum", q.name()),
            _ => "value".into(),
        }
    }

    /// Returns the type an overload of `callee` returns for these arguments.
    fn ret(&self, callee: &str, o: &Overload, args: &[Arg], tys: &[Ty]) -> Ty {
        let elem = match Self::collection(tys) {
            Some(T::Array(e) | T::Matrix(e)) => (**e).clone(),
            _ => T::Any,
        };
        let expression = || {
            args.iter()
                .zip(tys)
                .find(|(a, _)| a.name.as_deref() == Some("expression"))
                .or_else(|| {
                    args.iter()
                        .zip(tys)
                        .filter(|(a, _)| a.name.is_none())
                        .nth(2)
                })
                .map(|(_, t)| t.clone())
                .unwrap_or_else(Ty::any)
        };
        match o.ret.as_str() {
            "void" => Ty::void(),
            r if callee == "request.security" || callee == "request.seed" => {
                let _ = r;
                expression().at_least(Qual::Series)
            }
            _ if callee == "request.security_lower_tf" => {
                let x = expression();
                match x.t {
                    T::Tuple(items) => Ty {
                        t: T::Tuple(
                            items
                                .into_iter()
                                .map(|i| Ty::series(T::Array(Box::new(i.t))))
                                .collect(),
                        ),
                        q: Qual::Series,
                    },
                    t => Ty::series(T::Array(Box::new(t))),
                }
            }
            r if r.ends_with("<elem>") && !r.contains("array<") && !r.contains("matrix<") => {
                Ty::series(elem)
            }
            "<value>" => match Self::collection(tys) {
                Some(T::Map(_, v)) => Ty::series((**v).clone()),
                _ => Ty::any(),
            },
            "array<elem>" => match (callee, Self::collection(tys)) {
                ("map.keys", Some(T::Map(k, _))) => Ty::series(T::Array(k.clone())),
                ("map.values", Some(T::Map(_, v))) => Ty::series(T::Array(v.clone())),
                (_, Some(T::Matrix(e))) => Ty::series(T::Array(e.clone())),
                (_, Some(t @ T::Array(_))) => Ty::series(t.clone()),
                _ => Ty::series(T::Array(Box::new(T::Any))),
            },
            "matrix<elem>" => match Self::collection(tys) {
                Some(t @ T::Matrix(_)) => Ty::series(t.clone()),
                _ => Ty::series(T::Matrix(Box::new(T::Any))),
            },
            "map<key,value>" => match Self::collection(tys) {
                Some(t @ T::Map(..)) => Ty::series(t.clone()),
                _ => Ty::series(T::Map(Box::new(T::Any), Box::new(T::Any))),
            },
            "input@enum" => match tys.first() {
                Some(Ty {
                    t: t @ T::Enum(_), ..
                }) => Ty::new(t.clone(), Qual::Input),
                _ => Ty::new(T::Any, Qual::Input),
            },
            r => Ty::from_sig(r),
        }
    }

    /// Records an input on an inline row and warns when a row has more than
    /// one titled input (CW10026).
    fn inline_input(&mut self, e: &Expr, callee: &str, args: &[Arg]) {
        let named = |n: &str| args.iter().find(|a| a.name.as_deref() == Some(n));
        let text = |a: Option<&Arg>| match a.map(|a| &a.value.kind) {
            Some(ExprKind::Str(s)) => Some(s.clone()),
            _ => None,
        };
        let Some(inline) = text(named("inline")).filter(|s| !s.is_empty()) else {
            return;
        };
        let group = text(named("group")).unwrap_or_default();
        let title = text(named("title").or_else(|| args.get(1).filter(|a| a.name.is_none())));
        let _ = callee;
        if title.is_none_or(|t| t.is_empty()) {
            return;
        }
        let n = self.inline_rows.entry((inline.clone(), group)).or_default();
        *n += 1;
        if *n == 2 {
            self.warn(
                e.span,
                Some("CW10026"),
                format!(
                    "The inputs with the inline argument \"{inline}\" might not align correctly in the \"Settings/Inputs\" tab."
                ),
            );
        }
    }

    // -------------------------------------------------------------- user functions

    /// Returns the type of a call of user function `name` (definitions
    /// `ids`) with argument types `tys` (the receiver first for a method
    /// call on `recv`).
    fn user_call(
        &mut self,
        e: &Expr,
        name: &str,
        ids: &[usize],
        args: &[Arg],
        tys: &[Ty],
        recv: Option<&Expr>,
    ) -> Ty {
        // Bind to each definition; pick the first whose typed parameters fit.
        let mut first_bad: Option<(usize, String, Ty, String)> = None;
        let mut chosen: Option<(usize, Vec<Ty>)> = None;
        for &id in ids {
            let params = self.defs[id].params;
            let shift = usize::from(recv.is_some());
            let mut bound: Vec<Option<(Ty, Option<usize>)>> = vec![None; params.len()];
            let mut ok = true;
            if let Some(r) = tys.first().filter(|_| recv.is_some()) {
                if bound.is_empty() {
                    ok = false;
                } else {
                    bound[0] = Some((r.clone(), None));
                }
            }
            let mut pos = shift;
            for (k, a) in args.iter().enumerate() {
                let t = tys[k + shift].clone();
                let slot = match &a.name {
                    Some(n) => params.iter().position(|p| &p.0 == n),
                    None => {
                        while pos < params.len() && bound[pos].is_some() {
                            pos += 1;
                        }
                        (pos < params.len()).then_some(pos)
                    }
                };
                match slot {
                    Some(s) if bound[s].is_none() => bound[s] = Some((t, Some(k))),
                    _ => ok = false,
                }
            }
            if !ok {
                continue;
            }
            let mut ptys = Vec::with_capacity(params.len());
            let mut bad = None;
            for (p, b) in params.iter().zip(&bound) {
                let declared = p.2.as_deref().map(|t| self.parse_type(t).unwrap_or(T::Any));
                let pq = qual_of(p.3);
                let at = match b {
                    Some((t, _)) => t.clone(),
                    None => match &p.1 {
                        Some(d) => self.default_type(d),
                        None => {
                            ok = false;
                            break;
                        }
                    },
                };
                let ty = match &declared {
                    Some(dt) => {
                        if self.fits(&at, dt, pq.unwrap_or(Qual::Series)).is_none() && bad.is_none()
                        {
                            let k = b.as_ref().and_then(|(_, k)| *k);
                            bad = Some((
                                k.unwrap_or(usize::MAX),
                                p.0.clone(),
                                at.clone(),
                                Self::describe(
                                    dt,
                                    pq.unwrap_or(if dt.is_reference() {
                                        Qual::Series
                                    } else {
                                        at.q
                                    }),
                                ),
                            ));
                        }
                        Ty::new(dt.clone(), pq.unwrap_or(at.q))
                    }
                    None => match at.t {
                        T::Na => Ty::any(),
                        _ => at.clone(),
                    },
                };
                ptys.push(ty);
            }
            if !ok {
                continue;
            }
            match bad {
                None => {
                    chosen = Some((id, ptys));
                    break;
                }
                Some(b) => {
                    if first_bad.is_none() {
                        first_bad = Some(b);
                    }
                }
            }
        }
        let Some((id, ptys)) = chosen else {
            if let Some((k, param, at, want)) = first_bad {
                let arg = args.get(k).map(|a| &a.value).or(recv);
                if let Some(arg) = arg {
                    let arg = arg.clone();
                    self.arg_error(e, name, &param, &arg, &at, &want);
                }
            }
            return Ty::any();
        };
        if self.cond > 0 && self.history_dependent(id) {
            self.warn(
                e.span,
                Some("CW10003"),
                format!(
                    "The function \"{name}\" should be called on each calculation for consistency. It is recommended to extract the call from this scope."
                ),
            );
        }
        self.instantiate(id, ptys)
    }

    /// Returns the type of a parameter's default value.
    fn default_type(&mut self, d: &'a Expr) -> Ty {
        let saved = (self.errors.len(), self.warnings.len());
        // Defaults are compiled where the function is defined; their own
        // errors are reported by the compiler.
        let t = self.expr(d);
        self.errors.truncate(saved.0);
        self.warnings.truncate(saved.1);
        t
    }

    /// Checks definition `id` with parameter types `ptys` and returns what
    /// it returns.
    fn instantiate(&mut self, id: usize, ptys: Vec<Ty>) -> Ty {
        let key = (id, ptys.clone());
        if let Some(t) = self.memo.get(&key) {
            return t.clone();
        }
        if self.stack.contains(&id) || self.stack.len() > 64 {
            return Ty::any();
        }
        self.stack.push(id);
        let saved_base = self.base;
        let saved_limit = self.limit.replace(self.defs[id].order);
        let saved_cond = std::mem::take(&mut self.cond);
        let depth = self.scopes.len();
        self.scopes.push(HashMap::new());
        self.base = depth;
        let params = self.defs[id].params;
        let body = self.defs[id].body;
        for (p, t) in params.iter().zip(ptys) {
            let explicit = qual_of(p.3);
            self.declare(
                &p.0,
                Var {
                    ty: t,
                    konst: false,
                    explicit_qual: explicit,
                },
            );
        }
        let mut ret = self.block(body, true);
        if matches!(body.last().map(|s| &s.kind), Some(StmtKind::Once { .. })) {
            ret = Ty::void();
        }
        if let T::Tuple(items) = &ret.t {
            let q = items
                .iter()
                .map(|i| i.q)
                .max()
                .unwrap_or(Qual::Simple)
                .max(Qual::Simple);
            ret = ret.at_least(q);
        }
        if ret.t == T::Na {
            ret = Ty::any();
        }
        self.scopes.truncate(depth);
        self.base = saved_base;
        self.limit = saved_limit;
        self.cond = saved_cond;
        self.stack.pop();
        self.memo.insert(key, ret.clone());
        ret
    }

    /// Returns whether definition `id` depends on history: it uses `[]` or
    /// calls a stateful built-in or another such function.
    fn history_dependent(&mut self, id: usize) -> bool {
        if let Some(h) = self.history.get(&id) {
            return *h;
        }
        self.history.insert(id, false);
        let body = self.defs[id].body;
        let mut found = false;
        let mut calls = Vec::new();
        visit_block(body, &mut |e| match &e.kind {
            ExprKind::Index(..) => found = true,
            ExprKind::Call { callee, .. } => {
                if history_builtin(callee) {
                    found = true;
                }
                calls.push(callee.clone());
            }
            ExprKind::MethodCall { name, .. } => calls.push(name.clone()),
            _ => {}
        });
        if !found {
            for c in calls {
                let ids = self.funcs.get(c.as_str()).cloned().unwrap_or_default();
                if ids.into_iter().any(|i| self.history_dependent(i)) {
                    found = true;
                    break;
                }
            }
        }
        self.history.insert(id, found);
        found
    }

    /// Checks definition `id` where it is written, when its parameter
    /// types are all written: unqualified parameters take the weakest
    /// qualifier, as they adapt to their arguments. Calls check it again
    /// with their own argument types.
    fn check_def(&mut self, id: usize) {
        let params = self.defs[id].params;
        if params.iter().any(|p| p.2.is_none()) {
            return;
        }
        let ptys: Vec<Ty> = params
            .iter()
            .map(|p| {
                let t =
                    p.2.as_deref()
                        .and_then(|t| self.parse_type(t))
                        .unwrap_or(T::Any);
                // Unqualified parameters adapt to their arguments.
                Ty::new(t, qual_of(p.3).unwrap_or(Qual::Const))
            })
            .collect();
        self.instantiate(id, ptys);
    }
}

/// Returns the checker's qualifier for a written one.
fn qual_of(q: Option<Qualifier>) -> Option<Qual> {
    q.map(|q| match q {
        Qualifier::Const => Qual::Const,
        Qualifier::Simple => Qual::Simple,
        Qualifier::Series => Qual::Series,
    })
}

/// Returns whether the built-in `name` keeps per-call-site history (the
/// `ta.*` family, `fixnan`, `timeframe.change`, …): calling it
/// conditionally gives inconsistent results (CW10003). `math.random`'s state
/// is its seed, not history; `request.*` calls are not flagged.
fn history_builtin(name: &str) -> bool {
    name != "math.random"
        && !name.starts_with("request.")
        && crate::natives::lookup(name).is_some_and(|d| d.state)
}

/// Calls `f` on every expression in `b`, including nested blocks.
fn visit_block(b: &[Stmt], f: &mut dyn FnMut(&Expr)) {
    for s in b {
        match &s.kind {
            StmtKind::Decl { value, .. }
            | StmtKind::Assign { value, .. }
            | StmtKind::Expr(value, _) => visit(value, f),
            StmtKind::AssignField { obj, value, .. } => {
                visit(obj, f);
                visit(value, f);
            }
            StmtKind::For {
                from,
                to,
                step,
                body,
                ..
            } => {
                visit(from, f);
                visit(to, f);
                if let Some(x) = step {
                    visit(x, f);
                }
                visit_block(body, f);
            }
            StmtKind::ForIn { over, body, .. } => {
                visit(over, f);
                visit_block(body, f);
            }
            StmtKind::While { cond, body, .. } => {
                visit(cond, f);
                visit_block(body, f);
            }
            StmtKind::Once { cond, body, .. } => {
                if let Some(c) = cond {
                    visit(c, f);
                }
                visit_block(body, f);
            }
            _ => {}
        }
    }
}

/// Calls `f` on `e` and every expression inside it.
fn visit(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match &e.kind {
        ExprKind::Call { args, .. } => args.iter().for_each(|a| visit(&a.value, f)),
        ExprKind::MethodCall { recv, args, .. } => {
            visit(recv, f);
            args.iter().for_each(|a| visit(&a.value, f));
        }
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            visit(a, f);
            visit(b, f);
        }
        ExprKind::Dot(a, _) | ExprKind::Unary(_, a) => visit(a, f),
        ExprKind::Ternary(a, b, c) => {
            visit(a, f);
            visit(b, f);
            visit(c, f);
        }
        ExprKind::If(branches, other) => {
            for (c, b) in branches {
                visit(c, f);
                visit_block(b, f);
            }
            if let Some(b) = other {
                visit_block(b, f);
            }
        }
        ExprKind::Switch(subject, cases) => {
            if let Some(x) = subject {
                visit(x, f);
            }
            for (c, b) in cases {
                if let Some(c) = c {
                    visit(c, f);
                }
                visit_block(b, f);
            }
        }
        ExprKind::Loop(s) => visit_block(std::slice::from_ref(s.as_ref()), f),
        ExprKind::Tuple(xs) => xs.iter().for_each(|x| visit(x, f)),
        _ => {}
    }
}
