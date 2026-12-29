// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Resolves the syntax tree into an executable tree: names become slot
//! numbers in a frame (the script's root, or one frame per user-function
//! call site, as Pine keeps a separate history per call site), constants
//! are folded, each stateful built-in call (`ta.*`, `math.sum`, …) gets a
//! state slot, and the declarations (`indicator`, `input.*`, `plot`, …)
//! become the study's [`Meta`].
//!
//! Ported from OpenTern `crates/pine/src/compile.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: The declaration is
//! Joseph's owned, serde-serializable model (no leaked `&'static` strings),
//! libraries resolve through the host by `publisher/name/version`, and
//! constant `request.*` arguments are recorded for prefetching.

use crate::ast::{self, Arg, Expr, ExprKind, Param, Persist, Stmt, StmtKind};
use crate::natives::{self, NatDef};
use crate::study::{
    ArrowSize, Display, FillBetween, FillSpec, FillVisibility, Format, HLineSpec, InputCondition,
    InputDisplay, InputKind, InputPresentation, InputSpec, Inputs, LineStyle, Location, Meta,
    Offset, Placement, PlotInput, PlotOptions, PlotSpec, PlotStyle, ShapeKind, ShapeSpec, Value,
};
use crate::value::{self, V};
use crate::{Env, Error};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// The most history `max_bars_back` may ask for, as on TradingView.
const MAX_BARS_BACK: usize = 5000;

/// The kind of script a declaration statement makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An `indicator()`: a study drawn on the chart.
    Indicator,
    /// A `strategy()`: a study that also places simulated orders.
    Strategy,
    /// A `library()`: exported functions, types and constants for other scripts.
    Library,
}

/// A built-in bar variable that reads the bar's data directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    /// `open`: the bar's opening price.
    Open,
    /// `high`: the bar's highest price.
    High,
    /// `low`: the bar's lowest price.
    Low,
    /// `close`: the bar's closing (or latest) price.
    Close,
    /// `volume`: the bar's traded volume.
    Volume,
    /// `hl2`: the mean of the high and low.
    Hl2,
    /// `hlc3`: the mean of the high, low and close.
    Hlc3,
    /// `ohlc4`: the mean of the open, high, low and close.
    Ohlc4,
    /// `hlcc4`: the mean of the high, low and the close counted twice.
    Hlcc4,
    /// `time`: the bar's opening time in milliseconds since the epoch.
    Time,
    /// `time_close`: the bar's closing time in milliseconds since the epoch.
    TimeClose,
    /// `bar_index`: the bar's number, counting from the first bar at 0.
    BarIndex,
}

impl Field {
    /// Returns the bar field that the built-in variable name `n` reads, if any.
    pub fn by_name(n: &str) -> Option<Field> {
        Some(match n {
            "open" => Field::Open,
            "high" => Field::High,
            "low" => Field::Low,
            "close" => Field::Close,
            "volume" => Field::Volume,
            "hl2" => Field::Hl2,
            "hlc3" => Field::Hlc3,
            "ohlc4" => Field::Ohlc4,
            "hlcc4" => Field::Hlcc4,
            "time" => Field::Time,
            "time_close" => Field::TimeClose,
            "bar_index" => Field::BarIndex,
            _ => return None,
        })
    }
}

/// A binary operator that works on two values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bin {
    /// Addition, or string concatenation (`+`, `+=`).
    Add,
    /// Subtraction (`-`, `-=`).
    Sub,
    /// Multiplication (`*`, `*=`).
    Mul,
    /// Division (`/`, `/=`).
    Div,
    /// Remainder (`%`, `%=`).
    Mod,
    /// Equality (`==`).
    Eq,
    /// Inequality (`!=`).
    Ne,
    /// Less than (`<`).
    Lt,
    /// Less than or equal (`<=`).
    Le,
    /// Greater than (`>`).
    Gt,
    /// Greater than or equal (`>=`).
    Ge,
}

impl Bin {
    /// Returns the operator that `op` (plain or compound assignment) names, if any.
    fn of(op: &str) -> Option<Bin> {
        Some(match op {
            "+" | "+=" => Bin::Add,
            "-" | "-=" => Bin::Sub,
            "*" | "*=" => Bin::Mul,
            "/" | "/=" => Bin::Div,
            "%" | "%=" => Bin::Mod,
            "==" => Bin::Eq,
            "!=" => Bin::Ne,
            "<" => Bin::Lt,
            "<=" => Bin::Le,
            ">" => Bin::Gt,
            ">=" => Bin::Ge,
            _ => return None,
        })
    }
}

/// A compiled expression, evaluated on each bar against a frame.
#[derive(Clone, Debug)]
pub(crate) enum E {
    /// A constant value.
    K(V),
    /// A slot of the current frame, and its history.
    L(u16),
    /// A slot of the current frame, read the given number of bars back.
    LH(u16, Box<E>),
    /// A slot of the script's root frame, read from inside a function.
    G(u16),
    /// A slot of the script's root frame, read the given number of bars back.
    GH(u16, Box<E>),
    /// A field of the current bar.
    Bar(Field),
    /// A bar field, read the given number of bars back.
    BarH(Field, Box<E>),
    /// An input's value; `InSrc` is an `input.source` (a bar field).
    In(u16),
    /// An `input.source` input, read as the bar field it selects.
    InSrc(u16),
    /// An `input.source` input's bar field, read the given number of bars back.
    InSrcH(u16, Box<E>),
    /// The arithmetic negation of the value.
    Neg(Box<E>),
    /// The logical `not` of the value.
    Not(Box<E>),
    /// A binary operator applied to two values.
    Bin(Bin, Box<E>, Box<E>),
    /// Logical `and`; when the flag is set it skips the right side if the left is false.
    And(Box<E>, Box<E>, bool),
    /// Logical `or`; when the flag is set it skips the right side if the left is true.
    Or(Box<E>, Box<E>, bool),
    /// `cond ? a : b`.
    Tern(Box<E>, Box<E>, Box<E>),
    /// An `if` used as a value: each condition with its block, then the `else` block.
    If(Vec<(E, Block)>, Option<Block>),
    /// A `switch` used as a value: the optional subject, then each case (`None` for the
    /// default) with its block.
    Switch(Option<Box<E>>, Vec<(Option<E>, Block)>),
    /// A user function, called at its own call site (`site` indexes the
    /// current frame's child frames).
    Call {
        /// The called function's id (an index into `Program::funcs`).
        f: u16,
        /// The call site: an index into the current frame's child frames.
        site: u16,
        /// The argument values, one per parameter.
        args: Vec<E>,
    },
    /// A built-in; `site` is its state slot (`u16::MAX` = stateless).
    Nat {
        /// The built-in's definition.
        f: &'static NatDef,
        /// The argument values.
        args: Vec<E>,
        /// The built-in's state slot in the current frame, or `u16::MAX`.
        site: u16,
    },
    /// A tuple of values (`[a, b, …]`), as a function's result.
    Tuple(Vec<E>),
    /// `expr[n]` for anything that isn't a plain name: the value is kept in
    /// a hidden slot with a history.
    HistOf {
        /// The hidden slot that keeps the value's history.
        slot: u16,
        /// The expression whose history is read.
        val: Box<E>,
        /// How many bars back to read.
        idx: Box<E>,
    },
    /// A field of a user-defined type (`obj.x`), found by name on the
    /// object's type at run time.
    Get(Box<E>, Arc<str>),
    /// `Type.new(...)`: field values in order.
    New(u16, Vec<E>),
    /// A method call resolved at run time on the receiver's type: the
    /// built-in families (`array.*`, `map.*`, …) or user methods.
    Method {
        /// The receiver: the value before the dot.
        recv: Box<E>,
        /// The arguments after the receiver.
        args: Vec<E>,
        /// What picks the method (boxed: it's large and keeps `E` small).
        site: Box<MethodSite>,
    },
    /// A loop used as a value.
    Loop(Box<S>),
    /// `request.security`: an expression evaluated on another timeframe.
    Security(Box<Sec>),
}

/// How a method call finds its method: by name among the receiver's
/// built-in family or the user's methods.
#[derive(Clone, Debug)]
pub(crate) struct MethodSite {
    /// The method's name.
    pub name: Arc<str>,
    /// The built-in candidates, looked up once when compiled.
    pub native: natives::NativeMethods,
    /// Argument names (`None` when positional), bound at run time to
    /// the parameters of whichever method the receiver picks.
    pub names: Vec<Option<Arc<str>>>,
    /// The user methods of that name the receiver may pick.
    pub user: Vec<MethodCand>,
    /// The receiver's type when it's plain from the source (for a
    /// receiver that's `na`).
    pub hint: Option<Arc<str>>,
}

/// A user method a call may pick.
#[derive(Clone, Debug)]
pub(crate) struct MethodCand {
    /// The method's function id (an index into `Program::funcs`).
    pub f: u16,
    /// What the method's first parameter takes.
    pub this: This,
    /// The call site this candidate runs at, in the current frame.
    pub site: u16,
    /// Default arguments, compiled for this call.
    pub defaults: Vec<Option<E>>,
}

/// What a method's first parameter takes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum This {
    /// Anything: the first parameter has no declared type.
    Any,
    /// A user type.
    Udt(u16),
    /// A built-in type ("array", "string", "float", …), with an array's
    /// element type.
    Of(Arc<str>, Option<Arc<str>>),
}

/// A `request.security` call.
#[derive(Clone, Debug)]
pub(crate) struct Sec {
    /// The symbol: `None` for this chart's (`syminfo.tickerid`).
    pub symbol: Option<E>,
    /// The requested timeframe.
    pub tf: E,
    /// What the request evaluates on the requested bars.
    pub body: Body,
    /// The `gaps` argument: whether bars without a new value read `na`.
    pub gaps: E,
    /// The `lookahead` argument: whether a higher timeframe's bar is read before it closes.
    pub lookahead: E,
    /// The `currency` argument: the currency prices are converted into
    /// (`na` keeps the symbol's own).
    pub currency: E,
    /// Index into the current frame's security states.
    pub site: u16,
    /// Whether it's `request.security_lower_tf`, which gives each intrabar's value.
    pub lower: bool,
}

/// What a request evaluates: everything its expression depends on,
/// recomputed on the requested bars.
#[derive(Clone, Debug)]
pub(crate) enum Body {
    /// Compiled in place, with the rest of the request.
    Here(Box<SecBody>),
    /// Compiled after the rest of the script (`Program::late`), as it
    /// depends on statements below the request.
    Late(u16),
}

/// The variables, expression and statements a request evaluates on its bars.
#[derive(Clone, Debug, Default)]
pub(crate) struct SecBody {
    /// The script's variables the expression uses, then the expression,
    /// then what changes those variables below it.
    pub prelude: Block,
    /// The requested expression (`None` when each call of its function compiles it).
    pub expr: Option<E>,
    /// The statements below the request that change the variables it uses.
    pub post: Block,
    /// It contains other requests, which run on this one's bars.
    pub nested: bool,
    /// The frame it runs in.
    pub layout: Layout,
    /// How many bars of OHLCV history the request needs on its bars.
    pub bar_hist: usize,
}

impl Sec {
    /// Returns this request's body, looking a late one up in `p`.
    pub fn body<'a>(&'a self, p: &'a Program) -> &'a SecBody {
        match &self.body {
            Body::Here(b) => b,
            Body::Late(k) => &p.late[*k as usize],
        }
    }
}

/// A compiled statement, run on each bar.
#[derive(Clone, Debug)]
pub(crate) enum S {
    /// Assigns the value to the slot on every bar.
    Let(u16, E),
    /// `var`/`varip`: evaluated once, on the first bar it's reached.
    Var(u16, E),
    /// Unpacks a tuple into the slots (`None` for `_`).
    LetTuple(Vec<Option<u16>>, E),
    /// Reassigns the slot with `:=`, or with a compound operator such as `+=`.
    Set(u16, Option<Bin>, E),
    /// Assigning a field: `obj.x := v`.
    SetField(E, Arc<str>, Option<Bin>, E),
    /// Evaluates an expression for its effect.
    Expr(E),
    /// A counting `for` loop.
    For {
        /// The slot of the loop counter.
        var: u16,
        /// The counter's first value.
        from: E,
        /// The counter's last value.
        to: E,
        /// The step, when given.
        step: Option<E>,
        /// The loop's body.
        body: Block,
    },
    /// A `for … in` loop over a collection.
    ForIn {
        /// The slot of the index, in the `[i, x]` form.
        idx: Option<u16>,
        /// The slot of the element.
        var: u16,
        /// The collection to walk.
        over: E,
        /// The loop's body.
        body: Block,
    },
    /// A `while` loop.
    While {
        /// The condition checked before each pass.
        cond: E,
        /// The loop's body.
        body: Block,
    },
    /// `break`: leaves the innermost loop.
    Break,
    /// `continue`: starts the innermost loop's next pass.
    Continue,
    /// `plot`, `plotshape` or `plotchar`: writes a value to a plot.
    Plot {
        /// The plot's index.
        i: u16,
        /// The value to plot.
        val: E,
        /// The bar's colour, when it changes from bar to bar.
        color: Option<E>,
        /// The bar's text colour, when it changes from bar to bar.
        text_color: Option<E>,
    },
    /// `plotarrow`: positive values go to plot `i`, negative ones to plot `i + 1`.
    Arrow {
        /// The index of the up-arrow plot (the down-arrow plot follows it).
        i: u16,
        /// The value that sets the arrow's direction and length.
        val: E,
        /// The colour of up arrows, when it changes from bar to bar.
        up: Option<E>,
        /// The colour of down arrows, when it changes from bar to bar.
        down: Option<E>,
    },
    /// `bgcolor`/`barcolor`: plot `i` holds only a colour.
    ColorPlot {
        /// The plot's index.
        i: u16,
        /// The colour.
        color: E,
    },
    /// `plotcandle`/`plotbar`: four values in plots `i..i+4`.
    Candle {
        /// The index of the first of the four plots.
        i: u16,
        /// The open.
        o: E,
        /// The high.
        h: E,
        /// The low.
        l: E,
        /// The close.
        c: E,
        /// The body colour, when it changes from bar to bar.
        color: Option<E>,
        /// The wick colour, when given.
        wick: Option<E>,
        /// The border colour, when given.
        border: Option<E>,
    },
    /// A `fill`'s colour on this bar.
    FillColor {
        /// The fill's index.
        i: u16,
        /// The colour.
        color: E,
    },
    /// Several statements made from one source statement.
    Many(Vec<S>),
    /// An `alertcondition`: records an alert on bars where the condition holds.
    AlertCond {
        /// The index into `Program::alertconditions`.
        i: u16,
        /// The condition.
        cond: E,
    },
}

/// Statements with their source lines (for runtime errors).
/// Compiled statements with where each starts.
pub(crate) type Block = Vec<(ast::Span, S)>;

/// What a frame needs at run time.
#[derive(Clone, Debug, Default)]
pub(crate) struct Layout {
    /// How many slots the frame has.
    pub slots: usize,
    /// History length per slot (0 = none).
    pub hist: Vec<usize>,
    /// How many built-in state slots the frame has.
    pub states: usize,
    /// The function each call site calls.
    pub calls: Vec<u16>,
    /// How many `request.security` states the frame has.
    pub secs: usize,
    /// `varip` slots: they keep what a bar's earlier ticks left in them.
    pub varips: Vec<u16>,
}

/// A compiled user function.
#[derive(Clone, Debug)]
pub(crate) struct Func {
    /// The function's name.
    pub name: String,
    /// The parameters' names, in order.
    pub params: Vec<String>,
    /// The compiled body; its last statement gives the result.
    pub body: Block,
    /// The function's frame.
    pub layout: Layout,
}

/// A user-defined type (`type`).
#[derive(Clone, Debug)]
pub(crate) struct TypeDef {
    /// The type's name (`alias.Name` for a library's).
    pub name: String,
    /// The fields' names, in order.
    pub fields: Vec<String>,
    /// Declared types, where written.
    pub ftypes: Vec<Option<String>>,
    /// Fields that keep their value between order-fill recalculations.
    pub varip_fields: Vec<usize>,
}

/// How an input's saved value becomes a script value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Conv {
    /// An `int`.
    Int,
    /// A `float`.
    Float,
    /// A `bool`.
    Bool,
    /// A `string`.
    Str,
    /// An `input.source`: the name of the bar field it selects, as text.
    Source,
    /// A `color`, saved as `#RRGGBBAA` text.
    Color,
    /// A timestamp, with support for legacy text in the exchange's timezone.
    Time,
    /// An `int` chosen from `options`.
    IntChoice,
    /// A `float` chosen from `options`.
    FloatChoice,
    /// A member of the enum with this id (`input.enum`), saved as its title.
    Enum(u16),
}

/// An input declaration: what the host shows, and how its value converts.
#[derive(Clone, Debug)]
pub(crate) struct InputDef {
    /// What the host shows and saves.
    pub spec: InputSpec,
    /// How the saved value converts.
    pub conv: Conv,
    /// Whether the input has no `title`, so its variable's name may give one.
    untitled: bool,
}

impl InputDef {
    /// Takes `name`, the variable an untitled input is assigned to, as its title
    /// (except for `_`).
    fn infer_title(&mut self, name: &str) {
        if self.untitled && name != "_" {
            // The id still comes from the previous fallback, for saved values and links.
            self.spec.title = owned(name.to_owned());
            self.untitled = false;
        }
    }
}

/// A plot's declaration (`plot`, `plotshape`, `plotchar`, `plotarrow`, …).
#[derive(Clone, Debug)]
pub(crate) struct PlotDef {
    /// The plot's title.
    pub title: String,
    /// How the plot is drawn.
    pub style: PlotStyle,
    /// The colours it may take; each bar's colour is an index into these.
    pub palette: Vec<u32>,
    /// The line width.
    pub width: u8,
    /// How far the plot is shifted, in bars.
    pub offset: Offset,
    /// Whether it shows in the chart pane.
    pub visible: bool,
    /// The base of histograms and columns (`histbase`).
    pub base: f64,
    /// The shape, location, text and size of a `plotshape` or `plotchar`.
    pub shape: Option<(ShapeKind, Location, String, f32)>,
    /// The remaining options (editable, `show_last`, display, format, …).
    pub options: PlotOptions,
}

/// A `fill` declaration.
#[derive(Clone, Debug)]
pub(crate) struct FillDef {
    /// The fill's title.
    pub title: String,
    /// The two plots or hlines it fills between.
    pub between: FillBetween,
    /// The colours it may take; each bar's colour is an index into these.
    pub palette: Vec<u32>,
    /// Whether it shows in the chart pane.
    pub visible: bool,
    /// A rule that decides visibility from the input values.
    pub visibility: Option<FillVisibility>,
    /// For a gradient fill, the hidden plots holding its top and bottom values.
    pub gradient: Option<[usize; 2]>,
    /// Whether gaps in the plots are filled over.
    pub fill_gaps: bool,
    /// How many of the last bars it shows, when limited.
    pub show_last: Option<usize>,
    /// Whether the user may edit it in the settings.
    pub editable: bool,
}

/// An `alertcondition` declaration.
#[derive(Clone, Debug)]
pub(crate) struct AlertCondDef {
    /// The alert's title.
    pub title: String,
    /// The alert's message.
    pub message: String,
}

/// A compiled script: its declaration, outputs and executable tree.
#[derive(Clone, Debug)]
pub(crate) struct Program {
    /// What the script declares itself to be.
    pub kind: Kind,
    /// The Pine Script version (`//@version=`).
    pub version: u8,
    /// The declaration's title.
    pub title: String,
    /// The declaration's short title (empty when not given).
    pub short: String,
    /// Whether it draws over the price chart rather than in its own pane.
    pub overlay: bool,
    /// How its values are formatted.
    pub format: Format,
    /// The declaration's other arguments (strategy properties among them), as JSON.
    pub props: serde_json::Value,
    /// The inputs, in declaration order.
    pub inputs: Vec<InputDef>,
    /// The plots, by index.
    pub plots: Vec<PlotDef>,
    /// The horizontal lines.
    pub hlines: Vec<HLineSpec>,
    /// The hlines' prices and colours, in terms of the inputs.
    pub levels: Vec<(E, Option<E>)>,
    /// The fills, by index.
    pub fills: Vec<FillDef>,
    /// The alert conditions, by index.
    pub alertconditions: Vec<AlertCondDef>,
    /// The user functions (and their per-call copies), by id.
    pub funcs: Vec<Func>,
    /// The user-defined types, by id.
    pub types: Vec<TypeDef>,
    /// The top-level statements.
    pub root: Block,
    /// The root frame.
    pub layout: Layout,
    /// How many bars of OHLCV history the script keeps.
    pub bar_hist: usize,
    /// The host environment it was compiled for.
    pub env: Arc<Env>,
    /// The most labels, lines, boxes, tables, linefills and polylines kept, in that order.
    pub limits: [usize; 6],
    /// `indicator(timeframe = …)`: the script runs on these bars.
    pub timeframe: Option<String>,
    /// `indicator(timeframe_gaps = …)`: whether bars without a new value read `na`.
    pub timeframe_gaps: bool,
    /// It makes requests.
    pub requests: bool,
    /// The requests with constant symbol and timeframe, for prefetching.
    pub prefetch: Vec<crate::Request>,
    /// The `request.financial` calls with constant arguments, for prefetching.
    pub financial_prefetch: Vec<crate::FinancialRequest>,
    /// Some request may look ahead, so the runtime keeps the chart's
    /// later bars for it.
    pub lookahead: bool,
    /// Request bodies compiled last (see [`Body::Late`]).
    pub late: Vec<SecBody>,
    /// The script's top-level variables (name, line, root slot), in the
    /// order they're written: what the debugger shows.
    pub vars: Vec<(String, usize, u16)>,
    /// A strategy's `//@strategy_alert_message` annotation: the message
    /// template of its order-fill alerts.
    pub strategy_alert_message: Option<String>,
}

/// What a name is bound to in a scope.
#[derive(Clone, Copy, Debug)]
enum Bind {
    /// A variable: the frame it lives in and its slot there.
    Slot {
        /// The depth of the frame the variable lives in.
        depth: usize,
        /// The variable's slot in that frame.
        slot: u16,
    },
    /// A plot handle (`p = plot(…)`): the plot's index.
    Plot(u16),
    /// An hline handle (`h = hline(…)`): the hline's index.
    HLine(u16),
}

/// A variable: its frame (numbered as compiled) and slot.
type Var = (u32, u16);
/// A scope: the frame depth it belongs to, and its names.
type Scope = (usize, HashMap<String, Bind>);
/// An argument, and the scopes it's read in.
type CallArg = (Rc<Expr>, Rc<Vec<Scope>>);

/// Where a variable that's never reassigned gets its value, so that
/// `request.security` can compute it on other bars.
#[derive(Clone)]
enum Def {
    /// `x = value`
    Value(Rc<Expr>, usize),
    /// One of `[x, y] = value`
    Tuple(Rc<Expr>, usize, Rc<Vec<Option<Var>>>),
    /// A parameter: the argument, and the scopes it's read in.
    Arg(Rc<Expr>, usize, Rc<Vec<Scope>>),
    /// A parameter of a function that's being compiled by itself.
    Param,
}

/// A `request.security` expression being compiled.
struct SecCx {
    /// The depth of its frame.
    depth: usize,
    /// The script's variables recomputed in its frame, and where.
    hoisted: HashMap<Var, u16>,
    /// Statements that recompute those variables, run before the expression.
    prelude: Block,
    /// Whether it contains other requests.
    nested: bool,
}

/// A function being compiled for one call: its parameters, the call's
/// arguments and its body.
type Calling = (Rc<Vec<Param>>, Vec<Rc<Expr>>, Rc<ast::Block>);

/// A request to compile once the whole script has been, and where it is.
struct LateRequest {
    /// The requested expression.
    expr: Expr,
    /// The statements before it that the request depends on.
    before: Vec<Stmt>,
    /// The statements below it that change the variables it uses.
    after: Vec<Stmt>,
    /// The scopes where it's written.
    scopes: Vec<Scope>,
    /// The frame numbers where it's written.
    uids: Vec<u32>,
    /// The alias of the library it's in, if any.
    lib: Option<String>,
    /// The variables its source reassigns.
    mutable: Rc<HashSet<(usize, String)>>,
    /// The functions being compiled for one call where it's written.
    calls: Vec<Calling>,
    /// The line it's on.
    line: usize,
    /// The index of the top-level statement it's in.
    at: usize,
}

/// A function's source, to compile it again for one call.
#[derive(Clone)]
struct FnInfo {
    /// The parameters: name, default and declared type.
    params: Rc<Vec<Param>>,
    /// The body.
    body: Rc<ast::Block>,
    /// The line of the declaration.
    line: usize,
    /// The alias of the library it comes from, if any.
    lib: Option<String>,
    /// The variables its source reassigns.
    mutable: Rc<HashSet<(usize, String)>>,
    /// What the function does that matters to requests.
    flags: Flags,
}

/// What a function does that matters to `request.security`.
#[derive(Clone, Copy, Default)]
struct Flags {
    /// Reads the script's own variables, so a `request.security` needs its
    /// own copy of the function that reads them on its bars.
    globals: bool,
    /// Requests something that depends on its arguments, so each call
    /// needs its own copy.
    per_call: bool,
    /// Contains a request.
    requests: bool,
}

/// The most copies of functions made for `request.security`.
const MAX_INSTANCES: usize = 4000;

/// Rewrites every `once [cond]` block in `b` into Pine it already runs:
///
/// ```text
/// var bool once#L#C = false
/// if not once#L#C
///     if cond
///         once#L#C := true
///         …the block…
/// ```
///
/// The flag is a `var`, so a block that fires on a forming realtime bar is
/// rolled back with the bar and may fire again on its next tick, as
/// TradingView documents; once it fires on a closed bar it never runs again.
/// The condition is not evaluated after that. `#` keeps the flag's name out
/// of the script's namespace.
pub(crate) fn desugar(b: &mut ast::Block) {
    /// Rewrites the `once` blocks inside expression `e`.
    fn expr(e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Call { args, .. } => args.iter_mut().for_each(|a| expr(&mut a.value)),
            ExprKind::MethodCall { recv, args, .. } => {
                expr(recv);
                args.iter_mut().for_each(|a| expr(&mut a.value));
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                expr(a);
                expr(b);
            }
            ExprKind::Dot(a, _) | ExprKind::Unary(_, a) => expr(a),
            ExprKind::Ternary(a, b, c) => {
                expr(a);
                expr(b);
                expr(c);
            }
            ExprKind::If(branches, other) => {
                for (c, b) in branches {
                    expr(c);
                    desugar(b);
                }
                if let Some(b) = other {
                    desugar(b);
                }
            }
            ExprKind::Switch(subject, cases) => {
                if let Some(x) = subject {
                    expr(x);
                }
                for (c, b) in cases {
                    if let Some(c) = c {
                        expr(c);
                    }
                    desugar(b);
                }
            }
            ExprKind::Loop(s) => stmt(s),
            ExprKind::Tuple(xs) => xs.iter_mut().for_each(expr),
            _ => {}
        }
    }
    /// Rewrites the `once` blocks inside statement `s`.
    fn stmt(s: &mut Stmt) {
        match &mut s.kind {
            StmtKind::Decl { value, .. }
            | StmtKind::Assign { value, .. }
            | StmtKind::Expr(value, _) => expr(value),
            StmtKind::AssignField { obj, value, .. } => {
                expr(obj);
                expr(value);
            }
            StmtKind::For {
                from,
                to,
                step,
                body,
                ..
            } => {
                expr(from);
                expr(to);
                if let Some(x) = step {
                    expr(x);
                }
                desugar(body);
            }
            StmtKind::ForIn { over, body, .. } => {
                expr(over);
                desugar(body);
            }
            StmtKind::While { cond, body, .. } => {
                expr(cond);
                desugar(body);
            }
            StmtKind::Func { body, .. } | StmtKind::Once { body, .. } => desugar(body),
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(b.len());
    for mut s in std::mem::take(b) {
        stmt(&mut s);
        let at = s.span;
        let export = s.export;
        let StmtKind::Once { cond, body, line } = s.kind else {
            out.push(s);
            continue;
        };
        let flag = format!("once#{}#{}", at.line, at.col);
        let node = |kind: ExprKind| Expr::new(kind, at);
        let stmt_at = |kind: StmtKind| Stmt {
            kind,
            span: at,
            export,
        };
        out.push(stmt_at(StmtKind::Decl {
            persist: ast::Persist::Var,
            names: vec![flag.clone()],
            ty: Some("bool".into()),
            qual: None,
            value: node(ExprKind::Bool(false)),
            line,
        }));
        let mut inner = vec![stmt_at(StmtKind::Assign {
            name: flag.clone(),
            op: ":=",
            value: node(ExprKind::Bool(true)),
            line,
        })];
        inner.extend(body);
        let fire = match cond {
            Some(c) => vec![stmt_at(StmtKind::Expr(
                node(ExprKind::If(vec![(c, inner)], None)),
                line,
            ))],
            None => inner,
        };
        let not_fired = node(ExprKind::Unary("not", Box::new(node(ExprKind::Name(flag)))));
        out.push(stmt_at(StmtKind::Expr(
            node(ExprKind::If(vec![(not_fired, fire)], None)),
            line,
        )));
    }
    *b = out;
}

/// The variables some `:=` changes, by declaration (line, name).
pub(crate) fn reassigned(b: &ast::Block) -> HashSet<(usize, String)> {
    /// The scopes being walked, innermost last, each mapping a name to its declaration line.
    type Names = Vec<HashMap<String, usize>>;
    /// Declares `n`, declared on `line`, in the innermost scope of `s`.
    fn declare(s: &mut Names, n: &str, line: usize) {
        if let Some(t) = s.last_mut() {
            t.insert(n.to_string(), line);
        }
    }
    /// Walks block `b` in a new scope of `s`, adding reassigned declarations to `out`.
    fn block(b: &ast::Block, s: &mut Names, out: &mut HashSet<(usize, String)>) {
        s.push(HashMap::new());
        for st in b {
            stmt(st, s, out);
        }
        s.pop();
    }
    /// Walks statement `st` with scopes `s`, adding reassigned declarations to `out`.
    fn stmt(st: &Stmt, s: &mut Names, out: &mut HashSet<(usize, String)>) {
        match &st.kind {
            StmtKind::Decl {
                names, value, line, ..
            } => {
                expr(value, s, out);
                for n in names {
                    declare(s, n, *line);
                }
            }
            StmtKind::Assign { name, value, .. } => {
                expr(value, s, out);
                if let Some(line) = s.iter().rev().find_map(|t| t.get(name)) {
                    out.insert((*line, name.clone()));
                }
            }
            StmtKind::AssignField { obj, value, .. } => {
                expr(obj, s, out);
                expr(value, s, out);
            }
            StmtKind::Expr(e, _) => expr(e, s, out),
            StmtKind::For {
                var,
                from,
                to,
                step,
                body,
                line,
            } => {
                for e in [Some(from), Some(to), step.as_ref()].into_iter().flatten() {
                    expr(e, s, out);
                }
                s.push(HashMap::from([(var.clone(), *line)]));
                block(body, s, out);
                s.pop();
            }
            StmtKind::ForIn { over, body, .. } => {
                expr(over, s, out);
                block(body, s, out);
            }
            StmtKind::While { cond, body, .. } => {
                expr(cond, s, out);
                block(body, s, out);
            }
            StmtKind::Func {
                params, body, line, ..
            } => {
                s.push(params.iter().map(|p| (p.0.clone(), *line)).collect());
                block(body, s, out);
                s.pop();
            }
            _ => {}
        }
    }
    /// Walks expression `e` with scopes `s`, adding reassigned declarations to `out`.
    fn expr(e: &Expr, s: &mut Names, out: &mut HashSet<(usize, String)>) {
        match &e.kind {
            ExprKind::Call { args, .. } => args.iter().for_each(|a| expr(&a.value, s, out)),
            ExprKind::MethodCall { recv, args, .. } => {
                expr(recv, s, out);
                args.iter().for_each(|a| expr(&a.value, s, out));
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                expr(a, s, out);
                expr(b, s, out);
            }
            ExprKind::Dot(a, _) | ExprKind::Unary(_, a) => expr(a, s, out),
            ExprKind::Ternary(a, b, c) => [a, b, c].into_iter().for_each(|x| expr(x, s, out)),
            ExprKind::If(branches, o) => {
                for (c, b) in branches {
                    expr(c, s, out);
                    block(b, s, out);
                }
                if let Some(b) = o {
                    block(b, s, out);
                }
            }
            ExprKind::Switch(subj, cases) => {
                if let Some(x) = subj {
                    expr(x, s, out);
                }
                for (c, b) in cases {
                    if let Some(c) = c {
                        expr(c, s, out);
                    }
                    block(b, s, out);
                }
            }
            ExprKind::Loop(l) => stmt(l, s, out),
            ExprKind::Tuple(xs) => xs.iter().for_each(|x| expr(x, s, out)),
            _ => {}
        }
    }
    let mut out = HashSet::new();
    block(b, &mut Vec::new(), &mut out);
    out
}

/// The compiler's state while it compiles one script and its libraries.
struct Cx {
    /// The Pine Script version being compiled.
    version: u8,
    /// The host environment.
    env: Arc<Env>,
    /// Scopes, innermost last, each with the frame depth it belongs to.
    scopes: Vec<Scope>,
    /// The layouts of the frames being compiled, innermost last.
    frames: Vec<Layout>,
    /// Each frame's number.
    uids: Vec<u32>,
    /// The number the next frame gets.
    next_uid: u32,
    /// Local-block nesting in the current frame (plots must be global).
    local: usize,
    /// The compiled user functions, by id.
    funcs: Vec<Func>,
    /// The source of the functions in `funcs`.
    fn_info: Vec<FnInfo>,
    /// How many copies of functions were made for requests (at most `MAX_INSTANCES`).
    instances: usize,
    /// The script, and the top-level statement being compiled.
    ast: Rc<ast::Block>,
    /// The index of the top-level statement being compiled.
    root_at: usize,
    /// Whether `root_at` is a statement in the script's flow. Inside a
    /// function's own body (its declaration is where it's compiled) it
    /// isn't: a request there has no place in the flow to slice against
    /// until the function is called, so the call site compiles it again.
    at_flow: bool,
    /// The script's slices for requests, made when first needed.
    slices: Option<Rc<crate::slice::Program>>,
    /// Where the top-level variables are, by declaration (line, name).
    root_slots: HashMap<(usize, String), u16>,
    /// A request needs a variable that's reassigned.
    wants_slice: bool,
    /// Requests to compile after the rest of the script.
    late: Vec<LateRequest>,
    /// The functions being compiled for one call: their arguments, bodies.
    calls: Vec<Calling>,
    /// What the functions being compiled do, innermost last.
    flags: Vec<Flags>,
    /// Variables this script (or library) reassigns.
    mutable: Rc<HashSet<(usize, String)>>,
    /// Each function's id by name (the latest declaration).
    fnames: HashMap<String, u16>,
    /// Every function declared under a name, in order (overloads).
    overloads: HashMap<String, Vec<u16>>,
    /// Methods by name.
    methods: HashMap<String, Vec<u16>>,
    /// The user-defined types, by id.
    types: Vec<TypeDef>,
    /// The types' field defaults.
    type_defaults: Vec<Vec<Option<Rc<Expr>>>>,
    /// What variables made only of constants and inputs are, in terms of
    /// those.
    known: HashMap<Var, E>,
    // Fixed-expression consumers may resolve these, but runtime reads keep the var slot.
    /// What immutable `var` variables made of constants and inputs are, in terms of those.
    input_vars: HashMap<Var, E>,
    /// Set when a ternary with a constant condition dropped a series
    /// branch: the folded value is fixed, but Pine still types the whole
    /// expression as a series (`true ? 0 : bar_index` is no plot offset).
    dropped_series: bool,
    /// Keep the same qualifier through aliases used as input arguments.
    series_folded_vars: HashSet<Var>,
    /// Set when the expression being compiled read one of `series_folded_vars`.
    used_series_folded_var: bool,
    /// Types of variables, for overloads and methods.
    slot_types: HashMap<Var, String>,
    /// Slots whose original expression also meets the qualifier rules for `active`.
    input_qualified: HashSet<Var>,
    /// Colour constants in a variable's defining expression, so a plot
    /// coloured by that variable gets the palette (`color = zoneColor`).
    palettes: HashMap<Var, Vec<u32>>,
    /// The line being compiled.
    line: usize,
    /// Where the statement or expression being compiled starts, for errors.
    pos: ast::Span,
    /// History kept for a series read with a non-constant offset: the
    /// declaration's `max_bars_back`, or the host's default.
    dyn_hist: usize,
    // declarations
    /// What the script declares itself to be, once it has.
    kind: Option<Kind>,
    /// The declaration's title.
    title: String,
    /// The declaration's short title.
    short: String,
    /// Whether it draws over the price chart.
    overlay: bool,
    /// How its values are formatted.
    format: Format,
    /// The declaration's other arguments, as JSON.
    props: serde_json::Map<String, serde_json::Value>,
    /// The inputs, in declaration order.
    inputs: Vec<InputDef>,
    /// Each input id taken so far, with the input's index.
    input_ids: HashMap<String, usize>,
    /// The plots, by index.
    plots: Vec<PlotDef>,
    /// The horizontal lines.
    hlines: Vec<HLineSpec>,
    /// The hlines' prices and colours, in terms of the inputs.
    levels: Vec<(E, Option<E>)>,
    /// The fills, by index.
    fills: Vec<FillDef>,
    /// The alert conditions, by index.
    alertconditions: Vec<AlertCondDef>,
    /// How many bars of OHLCV history the script keeps.
    bar_hist: usize,
    /// The most labels, lines, boxes, tables, linefills and polylines kept, in that order.
    limits: [usize; 6],
    /// How many `request.security` expressions the code being compiled is inside.
    sec_depth: usize,
    /// Bar history needed inside the `request.security` being compiled.
    sec_bar_hist: usize,
    /// Where variables that are never reassigned get their values.
    defs: HashMap<Var, Def>,
    /// The `request.security` expressions being compiled.
    secs: Vec<SecCx>,
    /// Definitions being recomputed (to catch cycles).
    inlining: Vec<Var>,
    /// Compiling source for a second time: its inputs exist already.
    again: usize,
    /// Inputs made the first time, by line and call, reused when the source compiles again.
    input_cache: HashMap<(usize, String), E>,
    /// Constants of the imported libraries, as `alias.NAME`.
    lib_consts: HashMap<String, V>,
    /// `indicator(timeframe = …)`: the bars the script runs on.
    timeframe: Option<String>,
    /// `indicator(timeframe_gaps = …)`: whether bars without a new value read `na`.
    timeframe_gaps: bool,
    /// Whether the script makes requests.
    requests: bool,
    /// Requests with constant symbol and timeframe.
    prefetch: Vec<crate::Request>,
    /// `request.financial` calls with constant arguments.
    financial_prefetch: Vec<crate::FinancialRequest>,
    /// Some request may look ahead (`barmerge.lookahead_on`).
    lookahead: bool,
    /// Enums: members and their titles (a member's value is its title).
    enums: HashMap<String, Vec<(String, String)>>,
    /// Each enum's id, which its members' values carry.
    enum_ids: HashMap<String, u16>,
    /// Library functions, types and enums that aren't exported, as
    /// `alias.name`: reachable only from inside their library.
    private: HashSet<String>,
    /// Library methods that aren't exported, by function id.
    private_methods: HashSet<u16>,
    /// While compiling an imported library: its alias, so its own names
    /// resolve to `alias.name`.
    lib_prefix: Option<String>,
    /// Libraries being imported (to catch cycles).
    importing: Vec<String>,
}

/// The compiler's result: a `T`, or an error at a source position.
type R<T> = Result<T, Error>;

/// Compiles the parsed script `prog` for Pine `version` in `env` into a program.
pub(crate) fn compile(prog: &ast::Block, version: u8, env: Env, _file: &str) -> R<Program> {
    let dyn_hist = env.limits.max_bars_back.max(1);
    let mut cx = Cx {
        version,
        env: Arc::new(env),
        scopes: vec![(0, HashMap::new())],
        frames: vec![Layout::default()],
        uids: vec![0],
        next_uid: 1,
        local: 0,
        funcs: Vec::new(),
        fn_info: Vec::new(),
        instances: 0,
        ast: Rc::new(prog.clone()),
        root_at: 0,
        at_flow: true,
        slices: None,
        root_slots: HashMap::new(),
        wants_slice: false,
        late: Vec::new(),
        calls: Vec::new(),
        flags: Vec::new(),
        mutable: Rc::new(reassigned(prog)),
        fnames: HashMap::new(),
        overloads: HashMap::new(),
        methods: HashMap::new(),
        types: Vec::new(),
        type_defaults: Vec::new(),
        known: HashMap::new(),
        input_vars: HashMap::new(),
        dropped_series: false,
        series_folded_vars: HashSet::new(),
        used_series_folded_var: false,
        slot_types: HashMap::new(),
        input_qualified: HashSet::new(),
        palettes: HashMap::new(),
        line: 0,
        pos: ast::Span::default(),
        dyn_hist,
        kind: None,
        title: String::new(),
        short: String::new(),
        overlay: false,
        format: Format::Price,
        props: serde_json::Map::new(),
        inputs: Vec::new(),
        input_ids: HashMap::new(),
        plots: Vec::new(),
        hlines: Vec::new(),
        levels: Vec::new(),
        fills: Vec::new(),
        alertconditions: Vec::new(),
        bar_hist: 1,
        limits: [50, 50, 50, 40, 50, 50],
        sec_depth: 0,
        sec_bar_hist: 1,
        defs: HashMap::new(),
        secs: Vec::new(),
        inlining: Vec::new(),
        again: 0,
        input_cache: HashMap::new(),
        lib_consts: HashMap::new(),
        timeframe: None,
        timeframe_gaps: true,
        requests: false,
        prefetch: Vec::new(),
        financial_prefetch: Vec::new(),
        lookahead: false,
        enums: HashMap::new(),
        enum_ids: HashMap::new(),
        private: HashSet::new(),
        private_methods: HashSet::new(),
        lib_prefix: None,
        importing: Vec::new(),
    };
    let mut root = Vec::new();
    for (k, s) in prog.iter().enumerate() {
        cx.root_at = k;
        cx.at_flow = !matches!(
            &s.kind,
            StmtKind::Func { .. }
                | StmtKind::Type { .. }
                | StmtKind::Enum { .. }
                | StmtKind::Import { .. }
        );
        root.extend(cx.block(std::slice::from_ref(s))?);
    }
    let Some(kind) = cx.kind else {
        return Err(Error::at(
            1,
            "Start the script with indicator(\"Name\") or strategy(\"Name\").",
        ));
    };
    let layout = cx.frames.remove(0);
    let late = cx.compile_late()?;
    let mut vars: Vec<(String, usize, u16)> = cx
        .root_slots
        .iter()
        .map(|((line, name), slot)| (name.clone(), *line, *slot))
        .collect();
    vars.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    if kind == Kind::Strategy {
        // The broker follows this version's rules (margin, exit levels).
        cx.props
            .insert("pine_version".into(), serde_json::json!(version));
    }
    Ok(Program {
        kind,
        version,
        title: cx.title,
        short: cx.short,
        overlay: cx.overlay,
        format: cx.format,
        props: serde_json::Value::Object(cx.props),
        inputs: cx.inputs,
        plots: cx.plots,
        hlines: cx.hlines,
        levels: cx.levels,
        fills: cx.fills,
        alertconditions: cx.alertconditions,
        funcs: cx.funcs,
        types: cx.types,
        root,
        layout,
        bar_hist: cx.bar_hist,
        env: cx.env,
        limits: cx.limits,
        timeframe: cx.timeframe,
        timeframe_gaps: cx.timeframe_gaps,
        requests: cx.requests,
        prefetch: cx.prefetch,
        financial_prefetch: cx.financial_prefetch,
        lookahead: cx.lookahead,
        late,
        vars,
        strategy_alert_message: None,
    })
}

/// Returns a block whose value is `false`.
fn false_block() -> Block {
    vec![(ast::Span::default(), S::Expr(E::K(V::Bool(false))))]
}

/// Returns `s` as an owned string (OpenTern leaked these; Joseph owns them).
fn owned(s: impl Into<String>) -> String {
    s.into()
}

/// The study declaration for a compiled program.
pub(crate) fn meta(p: &Program, file: &str) -> Meta {
    let pal = |palette: &[u32], what: &str| -> Vec<(String, u32)> {
        if palette.is_empty() {
            return vec![(owned(what), 0)];
        }
        palette
            .iter()
            .enumerate()
            .map(|(k, c)| {
                let name = if palette.len() == 1 {
                    what.to_string()
                } else {
                    format!("{what} {k}")
                };
                (owned(name), *c)
            })
            .collect()
    };
    let plots = p
        .plots
        .iter()
        .map(|d| PlotSpec {
            title: owned(d.title.clone()),
            style: d.style,
            colors: pal(&d.palette, "Color"),
            width: d.width,
            offset: d.offset.clone(),
            visible: d.visible,
            base: d.base,
            options: Some(d.options.clone()),
            shape: d
                .shape
                .as_ref()
                .map(|(kind, location, text, size)| ShapeSpec {
                    kind: *kind,
                    location: *location,
                    text: owned(text.clone()),
                    size: *size,
                }),
        })
        .collect();
    let fills = p
        .fills
        .iter()
        .map(|f| FillSpec {
            title: owned(f.title.clone()),
            between: f.between,
            colors: pal(&f.palette, "Color"),
            visible: f.visible,
            visibility: f.visibility.clone(),
            gradient: f.gradient,
            fill_gaps: f.fill_gaps,
            show_last: f.show_last,
            editable: f.editable,
        })
        .collect();
    Meta {
        id: owned(format!("pine:{file}")),
        name: owned(p.title.clone()),
        short: owned(if p.short.is_empty() {
            p.title.clone()
        } else {
            p.short.clone()
        }),
        placement: if p.overlay {
            Placement::Overlay
        } else {
            Placement::Pane
        },
        format: p.format,
        inputs: p.inputs.iter().map(|i| i.spec.clone()).collect(),
        plots,
        hlines: p.hlines.clone(),
        fills,
        declaration: crate::study::Declaration::from_props(&p.props),
    }
}

// ------------------------------------------------------------ helpers

/// Returns the plot style that the constant `name` names (a line by default).
fn plot_style(name: Option<&str>) -> PlotStyle {
    match name {
        Some("plot.style_linebr") => PlotStyle::LineBr,
        Some("plot.style_stepline") => PlotStyle::StepLine,
        Some("plot.style_stepline_diamond") => PlotStyle::StepLineDiamond,
        Some("plot.style_steplinebr") => PlotStyle::StepLineBr,
        Some("plot.style_histogram") => PlotStyle::Histogram,
        Some("plot.style_columns") => PlotStyle::Columns,
        Some("plot.style_area") => PlotStyle::Area,
        Some("plot.style_areabr") => PlotStyle::AreaBr,
        Some("plot.style_circles") => PlotStyle::Circles,
        Some("plot.style_cross") => PlotStyle::Cross,
        _ => PlotStyle::Line,
    }
}

/// Returns the shape that the constant `name` names (an x-cross by default).
fn shape_kind(name: Option<&str>) -> ShapeKind {
    match name {
        Some("shape.cross") => ShapeKind::Cross,
        Some("shape.triangleup") => ShapeKind::TriangleUp,
        Some("shape.triangledown") => ShapeKind::TriangleDown,
        Some("shape.flag") => ShapeKind::Flag,
        Some("shape.circle") => ShapeKind::Circle,
        Some("shape.arrowup") => ShapeKind::ArrowUp,
        Some("shape.arrowdown") => ShapeKind::ArrowDown,
        Some("shape.labelup") => ShapeKind::LabelUp,
        Some("shape.labeldown") => ShapeKind::LabelDown,
        Some("shape.square") => ShapeKind::Square,
        Some("shape.diamond") => ShapeKind::Diamond,
        _ => ShapeKind::XCross,
    }
}

/// Returns the location that the constant `name` names (above the bar by default).
fn shape_location(name: Option<&str>) -> Location {
    match name {
        Some("location.belowbar") => Location::BelowBar,
        Some("location.top") => Location::Top,
        Some("location.bottom") => Location::Bottom,
        Some("location.absolute") => Location::Absolute,
        _ => Location::AboveBar,
    }
}

/// Returns the value format that the constant `name` names, if it's one.
fn plot_format(name: Option<&str>) -> Option<Format> {
    match name {
        Some("format.price" | "format.mintick") => Some(Format::Price),
        Some("format.percent") => Some(Format::Percent(2)),
        Some("format.volume") => Some(Format::Volume),
        _ => None,
    }
}

/// Returns the line style that the constant `name` names (solid by default).
fn plot_linestyle(name: Option<&str>) -> LineStyle {
    match name {
        Some("plot.linestyle_dashed") => LineStyle::Dashed,
        Some("plot.linestyle_dotted") => LineStyle::Dotted,
        _ => LineStyle::Solid,
    }
}

/// Evaluates `e` without bars, reading inputs through `input`, slots through `resolve`
/// and pure built-ins in `env` for `version`; returns `None` when it needs more.
fn eval_fixed(
    e: &E,
    input: &impl Fn(u16) -> V,
    resolve: &impl Fn(&E) -> Option<E>,
    env: &Arc<Env>,
    version: u8,
) -> Option<V> {
    let evaluate = |e: &E| eval_fixed(e, input, resolve, env, version);
    Some(match e {
        E::K(v) => v.clone(),
        E::In(i) => input(*i),
        E::L(_) | E::G(_) => return evaluate(&resolve(e)?),
        E::Neg(x) => crate::run::neg(&evaluate(x)?),
        E::Not(x) => V::Bool(!evaluate(x)?.truthy()),
        E::Bin(op, a, b) => crate::run::binary(*op, &evaluate(a)?, &evaluate(b)?),
        E::And(a, b, _) => V::Bool(evaluate(a)?.truthy() && evaluate(b)?.truthy()),
        E::Or(a, b, _) => V::Bool(evaluate(a)?.truthy() || evaluate(b)?.truthy()),
        E::Tern(c, a, b) => {
            if evaluate(c)?.truthy() {
                evaluate(a)?
            } else {
                evaluate(b)?
            }
        }
        E::Nat { f, args, .. } if f.pure => {
            let vals: Vec<V> = args.iter().map(&evaluate).collect::<Option<_>>()?;
            let mut g = crate::run::G::scratch(env.clone(), version);
            (f.f)(&mut g, &vals, &mut None).ok()?
        }
        E::If(branches, otherwise) => {
            let one = |b: &Block| match b.as_slice() {
                [(_, S::Expr(x))] => evaluate(x),
                _ => None,
            };
            for (c, b) in branches {
                if evaluate(c)?.truthy() {
                    return one(b);
                }
            }
            return one(otherwise.as_ref()?);
        }
        E::Switch(subj, cases) => {
            let subj = match subj {
                Some(x) => Some(evaluate(x)?),
                None => None,
            };
            for (c, b) in cases {
                let hit = match (c, &subj) {
                    (None, _) => true,
                    (Some(c), Some(v)) => evaluate(c)?.same(v),
                    (Some(c), None) => evaluate(c)?.truthy(),
                };
                if hit {
                    return match b.as_slice() {
                        [(_, S::Expr(x))] => evaluate(x),
                        _ => None,
                    };
                }
            }
            return None;
        }
        _ => return None,
    })
}

/// Matches call arguments to parameter names (`args::bind`): one entry per
/// parameter.
fn bind<'a>(
    fname: &str,
    params: &[&str],
    args: &'a [Arg],
    line: usize,
) -> R<Vec<Option<&'a Expr>>> {
    crate::args::bind(
        fname,
        params,
        args.iter().map(|a| (a.name.as_deref(), &a.value)),
    )
    .map_err(|m| Error::at(line, m))
}

/// Arguments that only matter to TradingView's own interface, accepted and dropped.
pub(crate) const IGNORED_ARGS: &[&str] = &[
    "editable",
    "show_last",
    "tooltip",
    "inline",
    "confirm",
    "display",
    "force_overlay",
    "alert_message",
    "disable_alert",
    "explicit_plot_zorder",
    "behind_chart",
    "dynamic_requests",
    "calc_bars_count",
    "format",
    "precision",
    "active",
];

/// Returns `title` as an input id: lower-case words joined by `_` (`input` if empty).
fn slug(title: &str) -> String {
    let mut s = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            s.extend(c.to_lowercase());
        } else if !s.ends_with('_') && !s.is_empty() {
            s.push('_');
        }
    }
    let s = s.trim_end_matches('_').to_string();
    if s.is_empty() { "input".into() } else { s }
}

/// Returns whether `callee` names `input` or an `input.*` function.
fn is_input_call(callee: &str) -> bool {
    callee == "input" || callee.starts_with("input.")
}

/// Returns whether `e` calls an `input` function anywhere inside it.
fn has_input_call(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            is_input_call(callee) || args.iter().any(|a| has_input_call(&a.value))
        }
        ExprKind::Unary(_, x) | ExprKind::Dot(x, _) => has_input_call(x),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => has_input_call(a) || has_input_call(b),
        ExprKind::Ternary(c, a, b) => has_input_call(c) || has_input_call(a) || has_input_call(b),
        ExprKind::MethodCall { recv, args, .. } => {
            has_input_call(recv) || args.iter().any(|a| has_input_call(&a.value))
        }
        ExprKind::If(branches, other) => {
            branches
                .iter()
                .any(|(c, b)| has_input_call(c) || block_has_input_call(b))
                || other.as_ref().is_some_and(block_has_input_call)
        }
        ExprKind::Switch(subject, cases) => {
            subject.as_deref().is_some_and(has_input_call)
                || cases
                    .iter()
                    .any(|(c, b)| c.as_ref().is_some_and(has_input_call) || block_has_input_call(b))
        }
        ExprKind::Tuple(items) => items.iter().any(has_input_call),
        _ => false,
    }
}

/// Returns whether a statement of `b` calls an `input` function.
fn block_has_input_call(b: &ast::Block) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Decl { value, .. }
        | StmtKind::Assign { value, .. }
        | StmtKind::Expr(value, _) => has_input_call(value),
        StmtKind::AssignField { obj, value, .. } => has_input_call(obj) || has_input_call(value),
        _ => false,
    })
}

/// Keep established option keys where they represent the value exactly.
fn input_option(v: &V) -> String {
    match v {
        V::Str(s) | V::Enum(_, s) => s.to_string(),
        V::Int(n) => n.to_string(),
        V::Float(n) => {
            let text = value::fmt_num(*n);
            if text.parse::<f64>() == Ok(*n) {
                text
            } else {
                n.to_string()
            }
        }
        v => value::fmt_num(v.f()),
    }
}

/// Returns the input kind of numeric `options` whose `values` printed
/// differently in older versions, keeping the old keys as legacy names.
fn numeric_choices(values: &[V], options: Vec<String>) -> InputKind {
    let old: Vec<_> = values
        .iter()
        .map(|value| value::fmt_num(value.f()))
        .collect();
    let mut counts = HashMap::new();
    for key in &old {
        *counts.entry(key.as_str()).or_insert(0_usize) += 1;
    }
    let legacy: Vec<_> = old
        .iter()
        .zip(&options)
        .filter(|(old, current)| old.as_str() != current.as_str() && counts[old.as_str()] == 1)
        .map(|(old, current)| (old.clone(), current.clone()))
        .collect();
    if legacy.is_empty() {
        InputKind::Choice { options }
    } else {
        InputKind::NumericChoice { options, legacy }
    }
}

/// A constant's value (`color.red`, `plot.style_line`, `math.pi`, …).
pub(crate) fn constant(name: &str) -> Option<V> {
    if let Some(c) = name.strip_prefix("color.")
        && let Some((_, rgb)) = value::COLORS.iter().find(|(n, _)| *n == c)
    {
        return Some(V::Color(value::opaque(*rgb)));
    }
    if let Some(display) = Display::from_name(name) {
        return Some(V::Display(display));
    }
    let v = match name {
        "math.pi" => V::Float(std::f64::consts::PI),
        "math.e" => V::Float(std::f64::consts::E),
        "math.phi" => V::Float(std::f64::consts::GOLDEN_RATIO),
        "math.rphi" => V::Float(0.618_033_988_749_895),
        "dayofweek.sunday" => V::Int(1),
        "dayofweek.monday" => V::Int(2),
        "dayofweek.tuesday" => V::Int(3),
        "dayofweek.wednesday" => V::Int(4),
        "dayofweek.thursday" => V::Int(5),
        "dayofweek.friday" => V::Int(6),
        "dayofweek.saturday" => V::Int(7),
        "barmerge.gaps_on" | "barmerge.lookahead_on" => V::Bool(true),
        "barmerge.gaps_off" | "barmerge.lookahead_off" => V::Bool(false),
        "strategy.long" => V::str("long"),
        "strategy.short" => V::str("short"),
        "order.ascending" => V::Int(1),
        "order.descending" => V::Int(-1),
        // Equal to what `syminfo.session` and `runtime.calculation.mode`
        // return, so scripts can compare them.
        "session.regular" => V::str("regular"),
        "session.extended" => V::str("extended"),
        "adjustment.none" => V::str("none"),
        "adjustment.splits" => V::str("splits"),
        "adjustment.dividends" => V::str("dividends"),
        "runtime.calculation.mode.chart" => V::str("chart"),
        "runtime.calculation.mode.alert" => V::str("alert"),
        // A currency is its code, as `syminfo.currency` gives it.
        _ if name.starts_with("currency.") => {
            let code = &name["currency.".len()..];
            if !natives::CURRENCIES.contains(&code) {
                return None;
            }
            V::str(code)
        }
        _ => {
            /// The prefixes of the built-in constants whose value is their own name.
            const ENUMS: &[&str] = &[
                "plot.style_",
                "plot.linestyle_",
                "shape.",
                "location.",
                "size.",
                "display.",
                "format.",
                "hline.style_",
                "line.style_",
                "extend.",
                "xloc.",
                "yloc.",
                "label.style_",
                "position.",
                "text.align_",
                "text.wrap_",
                "text.format_",
                "font.family_",
                "alert.freq_",
                "strategy.commission.",
                "strategy.direction.",
                "strategy.oca.",
                "adjustment.",
                "session.",
                "scale.",
                "settlement_as_close.",
                "backadjustment.",
                "dividends.",
                "earnings.",
                "splits.",
            ];
            /// The `strategy.*` constants whose value is their own name.
            const STRATEGY: &[&str] = &[
                "strategy.fixed",
                "strategy.cash",
                "strategy.percent_of_equity",
            ];
            if ENUMS.iter().any(|p| name.starts_with(p)) || STRATEGY.contains(&name) {
                // Constants that are functions on the prefix are excluded by
                // the caller (it tries natives first).
                V::str(name)
            } else {
                return None;
            }
        }
    };
    Some(v)
}

/// [`constant`] in a Pine version: v6 changed a few colours.
pub(crate) fn constant_in(version: u8, name: &str) -> Option<V> {
    if version >= 6 {
        let rgb = match name {
            "color.red" => 0xF23645,
            "color.teal" => 0x089981,
            "color.yellow" => 0xFDD835,
            _ => return constant(name),
        };
        return Some(V::Color(value::opaque(rgb)));
    }
    constant(name)
}

/// The v5 name of a built-in from v4 or before (`sma` → `ta.sma`).
fn renamed(name: &str) -> Option<String> {
    if name.contains('.') {
        return None;
    }
    let full = match name {
        "n" => "bar_index".to_string(),
        "tickerid" | "ticker" => format!("syminfo.{name}"),
        "period" | "interval" | "isintraday" | "isdaily" | "isweekly" | "ismonthly" | "isdwm" => {
            match name {
                "interval" => "timeframe.multiplier".into(),
                _ => format!("timeframe.{name}"),
            }
        }
        "heikinashi" => "ticker.heikinashi".into(),
        _ => ["math", "ta", "str"]
            .iter()
            .map(|ns| format!("{ns}.{name}"))
            .find(|f| natives::lookup(f).is_some())?,
    };
    Some(full)
}

/// Constants v3 had without a namespace (`red`, `histogram`, `integer`).
fn bare_constant(name: &str) -> Option<V> {
    if let Some(c) = constant(&format!("color.{name}")).filter(|v| matches!(v, V::Color(_))) {
        return Some(c);
    }
    Some(match name {
        "line" | "stepline" | "histogram" | "cross" | "area" | "columns" | "circles" | "linebr"
        | "areabr" => V::str(format!("plot.style_{name}")),
        "dashed" | "dotted" | "solid" => V::str(format!("hline.style_{name}")),
        "integer" | "float" | "bool" | "source" | "resolution" | "string" | "symbol"
        | "session" => V::str(format!("input.{name}")),
        _ => return None,
    })
}

/// `array<float>` → `array`; user and primitive types as written.
fn base_type(t: &str) -> String {
    t.split('<').next().unwrap_or(t).to_string()
}

/// Returns the expression that `block` gives as a value, when it's all the block holds.
fn block_value(block: &Block) -> Option<&E> {
    match block.as_slice() {
        [(_, S::Expr(expr))] => Some(expr),
        _ => None,
    }
}

/// Returns whether `e` reads an `input.source` input.
fn has_source(e: &E) -> bool {
    match e {
        E::InSrc(_) => true,
        E::Neg(x) | E::Not(x) => has_source(x),
        E::Bin(_, a, b) | E::And(a, b, _) | E::Or(a, b, _) => has_source(a) || has_source(b),
        E::Tern(a, b, c) => has_source(a) || has_source(b) || has_source(c),
        E::Nat { args, .. } => args.iter().any(has_source),
        E::If(branches, fallback) => {
            branches
                .iter()
                .any(|(cond, block)| has_source(cond) || block_value(block).is_some_and(has_source))
                || fallback
                    .as_ref()
                    .and_then(block_value)
                    .is_some_and(has_source)
        }
        E::Switch(subject, branches) => {
            subject.as_deref().is_some_and(has_source)
                || branches.iter().any(|(cond, block)| {
                    cond.as_ref().is_some_and(has_source)
                        || block_value(block).is_some_and(has_source)
                })
        }
        _ => false,
    }
}

/// Calls `visit` with the index of each input that `e` reads.
fn visit_input_indices(e: &E, visit: &mut impl FnMut(u16)) {
    match e {
        E::In(i) | E::InSrc(i) => visit(*i),
        E::Neg(x) | E::Not(x) => visit_input_indices(x, visit),
        E::Bin(_, a, b) | E::And(a, b, _) | E::Or(a, b, _) => {
            visit_input_indices(a, visit);
            visit_input_indices(b, visit);
        }
        E::Tern(c, a, b) => {
            visit_input_indices(c, visit);
            visit_input_indices(a, visit);
            visit_input_indices(b, visit);
        }
        E::Nat { args, .. } => {
            for arg in args {
                visit_input_indices(arg, visit);
            }
        }
        E::If(branches, fallback) => {
            for (cond, body) in branches {
                visit_input_indices(cond, visit);
                if let Some(value) = block_value(body) {
                    visit_input_indices(value, visit);
                }
            }
            if let Some(value) = fallback.as_ref().and_then(block_value) {
                visit_input_indices(value, visit);
            }
        }
        E::Switch(subject, branches) => {
            if let Some(subject) = subject {
                visit_input_indices(subject, visit);
            }
            for (cond, body) in branches {
                if let Some(cond) = cond {
                    visit_input_indices(cond, visit);
                }
                if let Some(value) = block_value(body) {
                    visit_input_indices(value, visit);
                }
            }
        }
        _ => {}
    }
}

/// Returns the value of `e` when it's a constant.
fn const_of(e: &E) -> Option<V> {
    match e {
        E::K(v) => Some(v.clone()),
        _ => None,
    }
}

/// Whether an expression could be a constant: no calls but pure ones.
fn constant_like(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            natives::lookup(callee).is_some_and(|d| d.pure)
                && args.iter().all(|a| constant_like(&a.value))
        }
        ExprKind::Unary(_, a) => constant_like(a),
        ExprKind::Binary(_, a, b) => constant_like(a) && constant_like(b),
        ExprKind::Ternary(a, b, c) => [a, b, c].into_iter().all(|x| constant_like(x)),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Color(_)
        | ExprKind::Na
        | ExprKind::Name(_) => true,
        _ => false,
    }
}

impl Cx {
    /// Returns an error `msg` at the expression or statement being compiled.
    fn err(&self, msg: impl Into<String>) -> Error {
        if self.pos.line as usize == self.line && self.line > 0 {
            Error::at_span(self.pos, msg)
        } else {
            Error::at(self.line, msg)
        }
    }

    /// Returns the synthesized expression `kind` at the current position.
    fn node(&self, kind: ExprKind) -> Expr {
        Expr::new(kind, self.pos)
    }

    /// Returns the depth of the current frame (0 for the root).
    fn depth(&self) -> usize {
        self.frames.len() - 1
    }

    /// Returns the current frame's layout.
    fn frame(&mut self) -> &mut Layout {
        self.frames.last_mut().expect("a frame")
    }

    /// Returns the current frame's number.
    fn uid(&self) -> u32 {
        self.uids[self.depth()]
    }

    /// Starts a new frame for a function or request.
    fn push_frame(&mut self) {
        self.frames.push(Layout::default());
        self.uids.push(self.next_uid);
        self.next_uid += 1;
    }

    /// Ends the current frame and returns its layout.
    fn pop_frame(&mut self) -> Layout {
        self.uids.pop();
        self.frames.pop().unwrap_or_default()
    }

    /// Returns a new slot in the current frame.
    fn new_slot(&mut self) -> u16 {
        let f = self.frame();
        f.slots += 1;
        f.hist.push(0);
        (f.slots - 1) as u16
    }

    /// Returns a new built-in state slot in the current frame.
    fn new_state(&mut self) -> u16 {
        let f = self.frame();
        f.states += 1;
        (f.states - 1) as u16
    }

    /// Keeps at least `n` bars of history for `slot` of the frame at `depth`.
    fn need_hist(&mut self, depth: usize, slot: u16, n: usize) {
        let h = &mut self.frames[depth].hist[slot as usize];
        *h = (*h).max(n);
    }

    /// Keeps `n` bars of OHLCV history back (in the request being compiled, if any).
    fn need_bar_hist(&mut self, n: usize) {
        if self.sec_depth > 0 {
            self.sec_bar_hist = self.sec_bar_hist.max(n + 1);
        } else {
            self.bar_hist = self.bar_hist.max(n + 1);
        }
    }

    /// Binds `name` to `b` in the innermost scope (`_` binds nothing).
    fn declare(&mut self, name: &str, b: Bind) {
        if name == "_" {
            return;
        }
        if let Some((_, s)) = self.scopes.last_mut() {
            s.insert(name.to_string(), b);
        }
    }

    /// Returns what `name` is bound to.
    fn lookup(&self, name: &str) -> Option<Bind> {
        self.lookup_at(name).map(|(b, _)| b)
    }

    /// What `name` is, and the scope it's declared in.
    fn lookup_at(&self, name: &str) -> Option<(Bind, usize)> {
        let k = self
            .scopes
            .iter()
            .rposition(|(_, s)| s.contains_key(name))?;
        Some((self.scopes[k].1[name], k))
    }

    /// Opens a scope in the current frame.
    fn push_scope(&mut self) {
        let d = self.depth();
        self.scopes.push((d, HashMap::new()));
    }

    /// Closes the innermost scope.
    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    /// A slot reference from the current frame.
    fn slot_ref(&self, depth: usize, slot: u16) -> R<E> {
        if depth == self.depth() {
            Ok(E::L(slot))
        } else if depth == 0 {
            Ok(E::G(slot))
        } else {
            Err(self.err("A function can't use another function's variables."))
        }
    }

    // -------------------------------------------------------- statements

    /// Compiles the statements `b` into a block, each with where it starts.
    fn block(&mut self, b: &[Stmt]) -> R<Block> {
        let mut out = Vec::with_capacity(b.len());
        for s in b {
            let line = match &s.kind {
                StmtKind::Decl { line, .. }
                | StmtKind::Assign { line, .. }
                | StmtKind::AssignField { line, .. }
                | StmtKind::Expr(_, line)
                | StmtKind::For { line, .. }
                | StmtKind::ForIn { line, .. }
                | StmtKind::While { line, .. } => *line,
                _ => self.line,
            };
            if let Some(st) = self.stmt(s)? {
                let col = if s.span.line as usize == line {
                    s.span.col
                } else {
                    0
                };
                out.push((ast::Span::new(line as u32, col), st));
            }
        }
        Ok(out)
    }

    /// A nested block (if/for/while body) with its own scope.
    fn local_block(&mut self, b: &ast::Block) -> R<Block> {
        self.push_scope();
        self.local += 1;
        let r = self.block(b);
        self.local -= 1;
        self.pop_scope();
        r
    }

    /// Compiles statement `s`, keeping its position for errors.
    fn stmt(&mut self, s: &Stmt) -> R<Option<S>> {
        let saved = self.pos;
        self.pos = s.span;
        let r = self.stmt_kind(s);
        if r.is_ok() {
            self.pos = saved;
        }
        r
    }

    /// Compiles statement `s` (see [`Cx::stmt`]).
    fn stmt_kind(&mut self, s: &Stmt) -> R<Option<S>> {
        match &s.kind {
            StmtKind::Once { .. } => {
                Err(self.err("A once block must be rewritten before compiling."))
            }
            StmtKind::Decl {
                persist,
                names,
                ty,
                qual,
                value,
                line,
            } => {
                self.line = *line;
                self.decl(
                    *persist,
                    names,
                    ty.as_deref(),
                    value,
                    qual.is_some_and(|q| q.chart_qualified()),
                )
                .map(Some)
            }
            StmtKind::Assign {
                name,
                op,
                value,
                line,
            } => {
                self.line = *line;
                let e = self.expr(value)?;
                let op = if *op == ":=" { None } else { Bin::of(op) };
                // Field assignment: obj.field := v
                if self.lookup(name).is_none()
                    && let Some((obj, field)) = name.rsplit_once('.')
                {
                    let (oe, fi) = self.field_path(obj, field)?;
                    return Ok(Some(S::SetField(oe, fi, op, e)));
                }
                match self.lookup(name) {
                    Some(Bind::Slot { depth, slot }) => {
                        if depth != self.depth() {
                            return Err(self.err(format!(
                                "\"{name}\" is a global variable; functions can't change it (Pine's rule)."
                            )));
                        }
                        Ok(Some(S::Set(slot, op, e)))
                    }
                    _ => Err(self.err(format!(
                        "\"{name}\" isn't declared yet. Declare it with \"=\" first."
                    ))),
                }
            }
            StmtKind::AssignField {
                obj,
                field,
                op,
                value,
                line,
            } => {
                self.line = *line;
                let o = self.expr(obj)?;
                self.check_field(field)?;
                let e = self.expr(value)?;
                let op = if *op == ":=" { None } else { Bin::of(op) };
                Ok(Some(S::SetField(o, Arc::from(field.as_str()), op, e)))
            }
            StmtKind::Expr(e, line) => {
                self.line = *line;
                if let ExprKind::Call { callee, args } = &e.kind
                    && let Some(st) = self.output_call(callee, args)?
                {
                    return Ok(st);
                }
                Ok(Some(S::Expr(self.expr(e)?)))
            }
            StmtKind::For {
                var,
                from,
                to,
                step,
                body,
                line,
            } => {
                self.line = *line;
                let from = self.expr(from)?;
                let to = self.expr(to)?;
                let step = step.as_ref().map(|s| self.expr(s)).transpose()?;
                self.push_scope();
                let slot = self.new_slot();
                let d = self.depth();
                self.declare(var, Bind::Slot { depth: d, slot });
                self.local += 1;
                let body = self.block(body);
                self.local -= 1;
                self.pop_scope();
                Ok(Some(S::For {
                    var: slot,
                    from,
                    to,
                    step,
                    body: body?,
                }))
            }
            StmtKind::ForIn {
                idx,
                var,
                over,
                body,
                line,
            } => {
                self.line = *line;
                let kind = self.infer(over);
                let over = self.expr(over)?;
                self.push_scope();
                let d = self.depth();
                let idx = idx.as_ref().map(|n| {
                    let s = self.new_slot();
                    self.declare(n, Bind::Slot { depth: d, slot: s });
                    s
                });
                let slot = self.new_slot();
                if let Some(t) = kind.and_then(|k| self.method_type(&k, "get")) {
                    let var = (self.uid(), slot);
                    self.slot_types.insert(var, t);
                }
                self.declare(var, Bind::Slot { depth: d, slot });
                self.local += 1;
                let body = self.block(body);
                self.local -= 1;
                self.pop_scope();
                Ok(Some(S::ForIn {
                    idx,
                    var: slot,
                    over,
                    body: body?,
                }))
            }
            StmtKind::While { cond, body, line } => {
                self.line = *line;
                let cond = self.expr(cond)?;
                let body = self.local_block(body)?;
                Ok(Some(S::While { cond, body }))
            }
            StmtKind::Break => Ok(Some(S::Break)),
            StmtKind::Continue => Ok(Some(S::Continue)),
            StmtKind::Func {
                name,
                params,
                body,
                line,
                method,
            } => {
                self.line = *line;
                self.func(name, params, body, *method)?;
                Ok(None)
            }
            StmtKind::Type { name, fields, line } => {
                self.line = *line;
                for field in fields {
                    if let Some(e) = &field.default {
                        self.expr(e)?;
                    }
                }
                self.types.push(TypeDef {
                    name: name.clone(),
                    fields: fields.iter().map(|field| field.name.clone()).collect(),
                    ftypes: fields.iter().map(|field| field.ty.clone()).collect(),
                    varip_fields: fields
                        .iter()
                        .enumerate()
                        .filter_map(|(i, field)| field.varip.then_some(i))
                        .collect(),
                });
                self.type_defaults.push(
                    fields
                        .iter()
                        .map(|field| field.default.clone().map(Rc::new))
                        .collect(),
                );
                Ok(None)
            }
            StmtKind::Enum {
                name,
                members,
                line,
            } => {
                self.line = *line;
                let mut seen = std::collections::HashSet::new();
                for (_, t) in members {
                    if !seen.insert(t) {
                        return Err(
                            self.err(format!("Two members of {name} have the title \"{t}\"."))
                        );
                    }
                }
                self.enums.insert(name.clone(), members.clone());
                let id = self.enum_ids.len() as u16;
                self.enum_ids.insert(name.clone(), id);
                Ok(None)
            }
            StmtKind::Import { path, alias, line } => {
                self.line = *line;
                self.import(path, alias)?;
                Ok(None)
            }
        }
    }

    /// `import user/Name/1 as alias`: the library's functions, methods,
    /// types and enums, under `alias.`. Libraries are scripts in the user's
    /// scripts folder, found by their `library("Name")` title, or ones that
    /// ship with the app (`TradingView/ta/9`), matched by the whole path.
    fn import(&mut self, path: &str, alias: &str) -> R<()> {
        let name = path.split('/').nth(1).unwrap_or(path).to_string();
        let Some(lib_path) = crate::host::LibraryPath::parse(path) else {
            return Err(self.err(format!(
                "\"{path}\" isn't a library path. Write it as publisher/name/version, as in import TradingView/ta/9."
            )));
        };
        let key = lib_path.to_string();
        let Some(src) = crate::libs::bundled(path)
            .map(str::to_string)
            .or_else(|| self.env.host.library(&lib_path))
        else {
            let publisher_name = path.rsplit_once('/').map_or(path, |(pn, _)| pn);
            if let Some(have) = crate::libs::bundled_versions(publisher_name).first() {
                return Err(self.err(format!(
                    "The bundled library is {have}, not {path}. Change the import to {have}."
                )));
            }
            return Err(self.err(format!(
                "There's no library {path}. Publish it, or check its publisher and version."
            )));
        };
        if self.importing.contains(&key) {
            return Err(self.err(format!("The library {path} imports itself.")));
        }
        let line = self.line;
        let mut ast = crate::lexer::lines(&src)
            .and_then(|l| crate::parser::Parser::new(l).program())
            .map_err(|e| self.err(format!("In the library \"{name}\": {e}")))?;
        desugar(&mut ast);
        self.importing.push(key.clone());
        let saved = self.lib_prefix.replace(alias.to_string());
        let saved_mutable = std::mem::replace(&mut self.mutable, Rc::new(reassigned(&ast)));
        let r = (|| {
            for s in &ast {
                match &s.kind {
                    StmtKind::Func {
                        name: f,
                        params,
                        body,
                        line,
                        method,
                    } => {
                        self.line = *line;
                        let full = if *method {
                            f.clone()
                        } else {
                            format!("{alias}.{f}")
                        };
                        self.func(&full, params, body, *method)?;
                        if !s.export {
                            if *method {
                                self.private_methods.insert((self.funcs.len() - 1) as u16);
                            } else {
                                self.private.insert(full);
                            }
                        }
                    }
                    StmtKind::Type { name: t, .. } | StmtKind::Enum { name: t, .. } => {
                        // Registered under the alias.
                        let kind = match &s.kind {
                            StmtKind::Type { fields, line, .. } => StmtKind::Type {
                                name: format!("{alias}.{t}"),
                                fields: fields.clone(),
                                line: *line,
                            },
                            StmtKind::Enum { members, line, .. } => StmtKind::Enum {
                                name: format!("{alias}.{t}"),
                                members: members.clone(),
                                line: *line,
                            },
                            _ => unreachable!(),
                        };
                        let renamed = Stmt { kind, ..s.clone() };
                        self.stmt(&renamed)?;
                        if !s.export {
                            self.private.insert(format!("{alias}.{t}"));
                        }
                    }
                    StmtKind::Import {
                        path,
                        alias: a,
                        line,
                    } => {
                        self.line = *line;
                        self.import(path, a)?;
                    }
                    // Its constants, for its functions and (exported) for us.
                    StmtKind::Decl {
                        persist: Persist::No,
                        names,
                        value,
                        line,
                        ..
                    } if names.len() == 1 && !self.mutable.contains(&(*line, names[0].clone())) => {
                        self.line = *line;
                        if constant_like(value)
                            && let Ok(e) = self.expr(value)
                            && let Some(v) = self.const_value(&e)
                        {
                            self.lib_consts.insert(format!("{alias}.{}", names[0]), v);
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        })();
        self.lib_prefix = saved;
        self.mutable = saved_mutable;
        self.importing.pop();
        self.line = line;
        r.map_err(|e: Error| {
            if e.message.starts_with("In the library") {
                e
            } else {
                Error::at(
                    line,
                    format!("In the library \"{name}\" (line {}): {}", e.line, e.message),
                )
            }
        })
    }

    /// Returns whether `full` (`alias.name`) is a library's non-exported
    /// name used from outside that library.
    fn hidden(&self, full: &str) -> bool {
        self.private.contains(full)
            && self.lib_prefix.as_deref() != full.rsplit_once('.').map(|(a, _)| a)
    }

    /// Returns whether method `id` may be called here: methods of the script
    /// itself, exported library methods, and a library's own methods inside
    /// it.
    fn method_visible(&self, id: u16) -> bool {
        !self.private_methods.contains(&id) || self.fn_info[id as usize].lib == self.lib_prefix
    }

    /// Returns whether method `id` may be called as a plain function here: a
    /// library's methods are not in the script's namespace.
    fn method_in_scope(&self, id: u16) -> bool {
        let lib = &self.fn_info[id as usize].lib;
        lib.is_none() || *lib == self.lib_prefix
    }

    /// `name` as the library being compiled knows it (`alias.name`), when
    /// `exists` finds that; else `name`.
    fn in_lib(&self, name: &str, exists: impl Fn(&Self, &str) -> bool) -> String {
        if let Some(p) = &self.lib_prefix {
            let full = format!("{p}.{name}");
            if exists(self, &full) {
                return full;
            }
        }
        name.to_string()
    }

    /// Returns the id of the type called `t`, unless it's a library's unexported one.
    fn type_id(&self, t: &str) -> Option<usize> {
        let t = self.in_lib(t, |cx, n| cx.types.iter().any(|x| x.name == n));
        if self.hidden(&t) {
            return None;
        }
        self.types.iter().position(|x| x.name == t)
    }

    /// Compiles a declaration of `names` from `value`, with `persist` and the `declared`
    /// type; `chart_qualified` marks a `simple` or `series` one, never an input.
    fn decl(
        &mut self,
        persist: Persist,
        names: &[String],
        declared: Option<&str>,
        value: &Expr,
        chart_qualified: bool,
    ) -> R<S> {
        // Outputs that return a handle: p = plot(...), h = hline(...).
        if names.len() == 1
            && let ExprKind::Call { callee, args } = &value.kind
            && matches!(callee.as_str(), "plot" | "hline")
        {
            let st = self.output_call(callee, args)?;
            let b = if callee == "plot" {
                Bind::Plot((self.plots.len() - 1) as u16)
            } else {
                Bind::HLine((self.hlines.len() - 1) as u16)
            };
            self.declare(&names[0], b);
            // plot() is a statement; hline() has no per-bar part.
            return Ok(st.flatten().unwrap_or(S::Expr(E::K(V::Na))));
        }
        // Other outputs give nothing to keep.
        if names.len() == 1
            && let ExprKind::Call { callee, args } = &value.kind
            && matches!(
                callee.as_str(),
                "plotshape"
                    | "plotchar"
                    | "plotarrow"
                    | "plotcandle"
                    | "plotbar"
                    | "fill"
                    | "bgcolor"
                    | "barcolor"
            )
            && !self.fnames.contains_key(callee)
        {
            let st = self.output_call(callee, args)?;
            return Ok(st.flatten().unwrap_or(S::Expr(E::K(V::Na))));
        }
        let first_input = self.inputs.len();
        let (mut e, dropped_series) = self.expr_and_dropped_series(value)?;
        let added = &mut self.inputs[first_input..];
        if let [name] = names
            && has_input_call(value)
            && let [input] = added
        {
            input.infer_title(name);
        } else if let (ExprKind::Tuple(items), E::Tuple(values)) = (&value.kind, &e)
            && names.len() == items.len()
        {
            for ((name, item), compiled) in names.iter().zip(items).zip(values) {
                if has_input_call(item) {
                    let mut ids = HashSet::new();
                    visit_input_indices(compiled, &mut |id| {
                        if id as usize >= first_input {
                            ids.insert(id as usize - first_input);
                        }
                    });
                    if ids.len() == 1 {
                        added[*ids.iter().next().unwrap()].infer_title(name);
                    }
                }
            }
        }
        let d = self.depth();
        let uid = self.uid();
        let line = self.line;
        // A `var` that's a constant and never changes is one too.
        let constant =
            persist == Persist::Var && names.len() == 1 && self.const_value(&e).is_some();
        let immutable = |cx: &Cx, n: &str| !cx.mutable.contains(&(line, n.to_string()));
        let fixed = |cx: &Cx, n: &str| (persist == Persist::No || constant) && immutable(cx, n);
        if names.len() == 1 {
            let ty = declared.map(str::to_string).or_else(|| self.infer(value));
            // `float x = 5` is 5.0 (it matters to v5's division).
            if declared == Some("float")
                && let Some(V::Int(i)) = self.const_value(&e)
            {
                e = E::K(V::Float(i as f64));
            }
            let known = self.resolve(&e);
            let slot = self.new_slot();
            let var = (uid, slot);
            if dropped_series {
                self.series_folded_vars.insert(var);
            }
            if d == 0 && self.local == 0 {
                self.root_slots.insert((line, names[0].clone()), slot);
            }
            let fixed = fixed(self, &names[0]);
            let input_var = persist == Persist::Var && immutable(self, &names[0]);
            if !chart_qualified
                && (fixed || input_var)
                && known.as_ref().is_some_and(|expr| !has_source(expr))
                && self.is_input_qualified(value)
            {
                self.input_qualified.insert(var);
            }
            if fixed {
                if let Some(k) = known {
                    self.known.insert(var, k);
                }
                self.defs
                    .insert(var, Def::Value(Rc::new(value.clone()), line));
            } else if input_var && let Some(k) = known.filter(|k| !has_source(k)) {
                self.input_vars.insert(var, k);
            }
            if let Some(t) = ty {
                self.slot_types.insert(var, t);
            }
            let mut pal = Vec::new();
            self.palette(&e, &mut pal);
            if !pal.is_empty() {
                self.palettes.insert(var, pal);
            }
            self.declare(&names[0], Bind::Slot { depth: d, slot });
            if persist == Persist::Varip {
                self.frame().varips.push(slot);
            }
            return Ok(match persist {
                Persist::No => S::Let(slot, e),
                _ => S::Var(slot, e),
            });
        }
        let slots: Vec<Option<u16>> = names
            .iter()
            .map(|n| {
                (n != "_").then(|| {
                    let s = self.new_slot();
                    self.declare(n, Bind::Slot { depth: d, slot: s });
                    if d == 0 && self.local == 0 {
                        self.root_slots.insert((line, n.clone()), s);
                    }
                    s
                })
            })
            .collect();
        let vars: Rc<Vec<Option<Var>>> =
            Rc::new(slots.iter().map(|s| s.map(|s| (uid, s))).collect());
        let value = Rc::new(value.clone());
        for (n, v) in names.iter().zip(vars.iter()) {
            if let Some(v) = v
                && fixed(self, n)
            {
                self.defs
                    .insert(*v, Def::Tuple(value.clone(), line, vars.clone()));
            }
        }
        Ok(S::LetTuple(slots, e))
    }

    /// The type of field `f` of a value of type `t`.
    fn field_type(&self, t: &str, f: &str) -> Option<String> {
        if t == "chart.point" {
            return Some(if f == "price" { "float" } else { "int" }.into());
        }
        let d = &self.types[self.type_id(t)?];
        let k = d.fields.iter().position(|x| x == f)?;
        let ty = d.ftypes[k].clone()?;
        // A library's own types are known by its alias here.
        if let Some((lib, _)) = d.name.rsplit_once('.') {
            let full = format!("{lib}.{ty}");
            if self.types.iter().any(|x| x.name == full) {
                return Some(full);
            }
        }
        Some(ty)
    }

    /// What a built-in method of a value of type `t` returns.
    fn method_type(&self, t: &str, m: &str) -> Option<String> {
        let elem = || Some(t.strip_prefix("array<")?.strip_suffix('>')?.to_string());
        match m {
            "copy" | "concat" | "slice" => Some(t.to_string()),
            "get" | "first" | "last" | "pop" | "shift" | "remove" if t.starts_with("array<") => {
                elem()
            }
            "get" | "remove" | "put" if t.starts_with("map<") => {
                let v = t
                    .strip_prefix("map<")?
                    .strip_suffix('>')?
                    .split_once(',')?
                    .1;
                Some(v.trim().to_string())
            }
            "get" if t.starts_with("matrix<") => {
                Some(t.strip_prefix("matrix<")?.strip_suffix('>')?.to_string())
            }
            "row" | "col" if t.starts_with("matrix<") => Some(format!(
                "array<{}>",
                t.strip_prefix("matrix<")?.strip_suffix('>')?
            )),
            "size" | "indexof" | "rows" | "columns" => Some("int".into()),
            _ => None,
        }
    }

    /// Returns whether, in v6, a branch of `blocks` gives a bool, so the
    /// value when none runs is `false` rather than `na`.
    fn bool_valued<'b>(&self, mut blocks: impl Iterator<Item = &'b ast::Block>) -> bool {
        self.version >= 6
            && blocks.any(|b| match b.last().map(|s| &s.kind) {
                Some(StmtKind::Expr(e, _)) => self.infer(e).as_deref() == Some("bool"),
                _ => false,
            })
    }

    /// Returns the type of `e` when it's plain from the source.
    fn infer(&self, e: &Expr) -> Option<String> {
        let t = match &e.kind {
            ExprKind::Int(_) => "int",
            ExprKind::Float(_) => "float",
            ExprKind::Str(_) => "string",
            ExprKind::Bool(_) => "bool",
            ExprKind::Color(_) => "color",
            ExprKind::Na => "na",
            ExprKind::Unary("not", _) => "bool",
            ExprKind::Unary(_, x) => return self.infer(x),
            ExprKind::Binary("==" | "!=" | "<" | ">" | "<=" | ">=" | "and" | "or", ..) => "bool",
            ExprKind::Binary(op, a, b) => {
                match (self.infer(a)?.as_str(), self.infer(b)?.as_str()) {
                    ("string", _) | (_, "string") if *op == "+" => "string",
                    ("int", "int") if *op != "/" => "int",
                    ("int" | "float", "int" | "float") => "float",
                    _ => return None,
                }
            }
            ExprKind::Ternary(_, a, b) => match (self.infer(a)?, self.infer(b)?) {
                (a, b) if a == b || b == "na" => return Some(a),
                (a, b) if a == "na" => return Some(b),
                (a, b) if (a == "int" || a == "float") && (b == "int" || b == "float") => "float",
                _ => return None,
            },
            ExprKind::Index(x, _) => return self.infer(x),
            ExprKind::Name(n) => {
                // obj.field.field
                if let Some((obj, f)) = n.rsplit_once('.')
                    && self.lookup(n.split('.').next().unwrap_or(n)).is_some()
                {
                    let t = self.infer(&self.node(ExprKind::Name(obj.to_string())))?;
                    return self.field_type(&t, f);
                }
                if let Some(b) = self.lookup(n) {
                    return match b {
                        Bind::Slot { depth, slot } => {
                            self.slot_types.get(&(self.uids[depth], slot)).cloned()
                        }
                        _ => None,
                    };
                }
                match n.as_str() {
                    "time" | "time_close" | "bar_index" | "last_bar_index" | "timenow" | "year"
                    | "month" | "dayofmonth" | "dayofweek" | "hour" | "minute" | "second" => "int",
                    n if Field::by_name(n).is_some() => "float",
                    n if n.starts_with("barstate.")
                        || n.starts_with("timeframe.is")
                        || n.starts_with("session.is") =>
                    {
                        "bool"
                    }
                    "syminfo.mintick" | "syminfo.pointvalue" => "float",
                    "timeframe.multiplier" => "int",
                    n if n.starts_with("syminfo.") || n.starts_with("timeframe.") => "string",
                    n => match constant_in(self.version, n) {
                        Some(V::Color(_)) => "color",
                        Some(V::Float(_)) => "float",
                        Some(V::Int(_)) => "int",
                        Some(V::Str(_)) => "string",
                        _ => return None,
                    },
                }
            }
            ExprKind::Call { callee, args } => {
                let (name, generic) = match callee.split_once('<') {
                    Some((n, g)) => (n, g.strip_suffix('>')),
                    None => (callee.as_str(), None),
                };
                if let Some(t) = name.strip_suffix(".new")
                    && let Some(i) = self.type_id(t)
                {
                    return Some(self.types[i].name.clone());
                }
                if let Some((obj, m)) = name.rsplit_once('.')
                    && natives::lookup(name).is_none()
                    && self.lookup(obj.split('.').next().unwrap_or(obj)).is_some()
                {
                    let t = self.infer(&self.node(ExprKind::Name(obj.to_string())))?;
                    return self.method_type(&t, m);
                }
                if let Some((fam @ ("array" | "map" | "matrix"), m)) = name.split_once('.')
                    && let Some(t) = args.first().and_then(|a| self.infer(&a.value))
                    && t.starts_with(fam)
                    && let Some(t) = self.method_type(&t, m)
                {
                    return Some(t);
                }
                if self
                    .fnames
                    .contains_key(&self.in_lib(name, |cx, n| cx.fnames.contains_key(n)))
                {
                    return None;
                }
                match name {
                    "array.new" => return Some(format!("array<{}>", generic?)),
                    "matrix.new" | "map.new" => {
                        return Some(format!("{}<{}>", name.strip_suffix(".new")?, generic?));
                    }
                    "array.from" => {
                        return Some(format!("array<{}>", self.infer(&args.first()?.value)?));
                    }
                    n if n.starts_with("array.new_") => {
                        return Some(format!("array<{}>", &n[10..]));
                    }
                    "label.new" | "line.new" | "box.new" | "table.new" | "linefill.new"
                    | "polyline.new" => name.strip_suffix(".new")?,
                    "input.int" | "input.time" | "int" | "math.floor" | "math.ceil"
                    | "ta.barssince" | "ta.highestbars" | "ta.lowestbars" | "timestamp"
                    | "str.length" | "array.size" => "int",
                    "math.round" if args.len() == 1 => "int",
                    "input.float" | "input.price" | "input.source" | "float" => "float",
                    "input.bool" | "bool" | "na" | "ta.crossover" | "ta.crossunder"
                    | "ta.cross" | "ta.rising" | "ta.falling" | "timeframe.change"
                    | "str.contains" | "str.startswith" | "str.endswith" => "bool",
                    "input.string" | "input.symbol" | "input.timeframe" | "input.session"
                    | "input.text_area" | "string" | "str.tostring" | "str.format"
                    | "str.lower" | "str.upper" | "str.replace" | "str.replace_all"
                    | "str.substring" | "str.trim" | "str.repeat" | "str.format_time"
                    | "str.match" | "array.join" => "string",
                    "input.color" | "color.new" | "color.rgb" | "color.from_gradient" => "color",
                    "chart.point.from_index"
                    | "chart.point.from_time"
                    | "chart.point.now"
                    | "chart.point.copy" => "chart.point",
                    "input" => {
                        let defval = args
                            .iter()
                            .find(|a| a.name.as_deref() == Some("defval"))
                            .or_else(|| args.first().filter(|a| a.name.is_none()))?;
                        return self.infer(&defval.value);
                    }
                    "nz" | "fixnan" | "ta.valuewhen" => return self.infer(&args.first()?.value),
                    "ta.change" | "math.abs" | "math.max" | "math.min" => {
                        match self.infer(&args.first()?.value)? {
                            t if t == "bool" => "bool",
                            _ => "float",
                        }
                    }
                    "ta.macd" | "ta.bb" | "ta.kc" | "ta.dmi" | "ta.supertrend" | "ta.vwap" => {
                        return None;
                    }
                    n if n.starts_with("ta.")
                        || n.starts_with("math.")
                        || n.starts_with("color.") =>
                    {
                        "float"
                    }
                    _ => return None,
                }
            }
            ExprKind::Dot(obj, f) => return self.field_type(&self.infer(obj)?, f),
            ExprKind::MethodCall { recv, name, .. } => {
                return self.method_type(&self.infer(recv)?, name);
            }
            _ => return None,
        };
        Some(t.to_string())
    }

    /// `e` in terms of constants and inputs only, if that's all it's made
    /// of: an expression that means the same in any frame.
    fn resolve(&self, e: &E) -> Option<E> {
        let fixed = |var| {
            self.known
                .get(&var)
                .or_else(|| self.input_vars.get(&var))
                .cloned()
        };
        let sub = |x: &E| self.resolve(x).map(Box::new);
        let block = |body: &Block| match body.as_slice() {
            [(line, S::Expr(value))] => Some(vec![(*line, S::Expr(self.resolve(value)?))]),
            _ => None,
        };
        Some(match e {
            E::K(_) | E::In(_) | E::InSrc(_) => e.clone(),
            E::L(s) => fixed((self.uid(), *s))?,
            E::G(s) => fixed((0, *s))?,
            E::Neg(x) => E::Neg(sub(x)?),
            E::Not(x) => E::Not(sub(x)?),
            E::Bin(op, a, b) => E::Bin(*op, sub(a)?, sub(b)?),
            E::And(a, b, l) => E::And(sub(a)?, sub(b)?, *l),
            E::Or(a, b, l) => E::Or(sub(a)?, sub(b)?, *l),
            E::Tern(c, a, b) => E::Tern(sub(c)?, sub(a)?, sub(b)?),
            E::If(branches, fallback) => E::If(
                branches
                    .iter()
                    .map(|(cond, body)| Some((self.resolve(cond)?, block(body)?)))
                    .collect::<Option<_>>()?,
                match fallback {
                    Some(body) => Some(block(body)?),
                    None => None,
                },
            ),
            E::Switch(subject, branches) => E::Switch(
                match subject {
                    Some(subject) => Some(sub(subject)?),
                    None => None,
                },
                branches
                    .iter()
                    .map(|(cond, body)| {
                        let cond = match cond {
                            Some(cond) => Some(self.resolve(cond)?),
                            None => None,
                        };
                        Some((cond, block(body)?))
                    })
                    .collect::<Option<_>>()?,
            ),
            E::Nat { f, args, site } if f.pure => E::Nat {
                f,
                args: args
                    .iter()
                    .map(|a| self.resolve(a))
                    .collect::<Option<_>>()?,
                site: *site,
            },
            _ => return None,
        })
        // A series mixed into the rest isn't fixed.
        .filter(|r| matches!(r, E::InSrc(_)) || !has_source(r))
    }

    /// Check the source too: folding a ternary must not hide a series or a reassigned
    /// variable in its unused branch.
    fn is_input_qualified(&self, e: &Expr) -> bool {
        let qualified = |e: &Expr| self.is_input_qualified(e);
        let bool_arg = |e: &Expr| self.version < 6 || self.infer(e).is_none_or(|t| t == "bool");
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Color(_)
            | ExprKind::Na => true,
            ExprKind::Name(n) => match self.lookup(n) {
                Some(Bind::Slot { depth, slot }) => {
                    self.input_qualified.contains(&(self.uids[depth], slot))
                }
                Some(_) => false,
                None => {
                    constant_in(self.version, n).is_some()
                        || natives::lookup(n).is_some_and(|d| d.var && d.pure)
                        || self
                            .lib_consts
                            .contains_key(&self.in_lib(n, |cx, n| cx.lib_consts.contains_key(n)))
                        || n.rsplit_once('.').is_some_and(|(en, member)| {
                            self.enums
                                .get(&self.in_lib(en, |cx, n| cx.enums.contains_key(n)))
                                .is_some_and(|members| members.iter().any(|(m, _)| m == member))
                        })
                }
            },
            ExprKind::Call { callee, args } => {
                !self
                    .fnames
                    .contains_key(&self.in_lib(callee, |cx, n| cx.fnames.contains_key(n)))
                    && ((is_input_call(callee) && callee != "input.source")
                        || natives::lookup(callee).is_some_and(|f| f.pure))
                    && args.iter().all(|a| qualified(&a.value))
            }
            ExprKind::Unary("not", x) => bool_arg(x) && qualified(x),
            ExprKind::Unary(_, x) => qualified(x),
            ExprKind::Binary("and" | "or", a, b) => {
                bool_arg(a) && bool_arg(b) && qualified(a) && qualified(b)
            }
            ExprKind::Binary(_, a, b) => qualified(a) && qualified(b),
            ExprKind::Ternary(c, a, b) => {
                let compatible = match (self.infer(a).as_deref(), self.infer(b).as_deref()) {
                    (Some(a), Some(b)) if a == "bool" || b == "bool" => a == b,
                    _ => true,
                };
                compatible && bool_arg(c) && qualified(c) && qualified(a) && qualified(b)
            }
            ExprKind::Tuple(items) => items.iter().all(qualified),
            _ => false,
        }
    }

    /// Compiles the input's `active` argument `e` into a rule over the input values
    /// (`None` when always active).
    fn input_condition(&mut self, e: &Expr) -> R<Option<InputCondition>> {
        let error = |cx: &Self| cx.err("The input's \"active\" must be a constant or input bool.");
        if !self.is_input_qualified(e) {
            return Err(error(self));
        }
        let compiled = self.expr(e)?;
        let expr = self
            .resolve(&compiled)
            .filter(|e| !has_source(e))
            .ok_or_else(|| error(self))?;
        let Some(V::Bool(default)) = self.eval_default(&expr) else {
            return Err(error(self));
        };
        let mut deps = HashMap::new();
        visit_input_indices(&expr, &mut |i| {
            let input = &self.inputs[i as usize];
            deps.insert(
                i,
                (
                    input.spec.id.clone(),
                    input.spec.default.clone(),
                    input.conv,
                ),
            );
        });
        if deps.is_empty() {
            return Ok((!default).then(|| InputCondition::new(|_| false)));
        }
        // Metadata outlives the program. Keep the environment needed by pure
        // natives and legacy input times, without retaining its feeds or libraries.
        let env = Arc::new(Env::new(self.env.symbol_info()).with_limits(self.env.limits));
        let version = self.version;
        Ok(Some(InputCondition::new(move |inputs| {
            let read = |i| {
                let (id, default, conv) = &deps[&i];
                conv.read(id, default, &env, inputs)
            };
            matches!(
                eval_fixed(&expr, &read, &|_| None, &env, version),
                Some(V::Bool(true))
            )
        })))
    }

    /// A compile-time constant's value, through named constants. An
    /// input's value isn't one.
    fn const_value(&self, e: &E) -> Option<V> {
        let r = self.resolve(e)?;
        let mut has_inputs = false;
        visit_input_indices(&r, &mut |_| has_inputs = true);
        (!has_inputs).then(|| self.eval_default(&r)).flatten()
    }

    /// Returns the constant value of `source`, unless compiling it folded away a series.
    fn input_const_value(&mut self, source: &Expr) -> R<Option<V>> {
        let (expr, dropped_series) = self.expr_and_dropped_series(source)?;
        Ok((!dropped_series).then(|| self.const_value(&expr)).flatten())
    }

    /// Compiles `source`, and returns whether a series was folded away in it.
    fn expr_and_dropped_series(&mut self, source: &Expr) -> R<(E, bool)> {
        let previous_series = std::mem::take(&mut self.dropped_series);
        let previous_alias = std::mem::take(&mut self.used_series_folded_var);
        let expr = self.expr(source);
        let dropped = self.dropped_series || self.used_series_folded_var;
        self.dropped_series |= previous_series;
        self.used_series_folded_var |= previous_alias;
        Ok((expr?, dropped))
    }

    /// Compiles the function `name` with `params` and `body` (a `method` when set) and
    /// registers it.
    fn func(&mut self, name: &str, params: &[Param], body: &ast::Block, method: bool) -> R<()> {
        if self.depth() != 0 || self.local > 0 {
            return Err(self.err("Functions can only be declared at the top level of the script."));
        }
        for (_, d, _, _) in params {
            if let Some(e) = d {
                let e = self.expr(e)?;
                // Pine allows built-in series (`source = close`) too.
                let ok = match &e {
                    E::Bar(_) => true,
                    E::Nat { args, .. } => args.iter().all(|a| matches!(a, E::K(_) | E::Bar(_))),
                    e => self.const_value(e).is_some(),
                };
                if !ok {
                    return Err(self.err("A parameter's default value must be a constant."));
                }
            }
        }
        // Registered after its body, so it can't see itself (Pine forbids
        // recursion) but later code can call it.
        let line = self.line;
        let (body_s, layout, flags) = self.func_body(params, body, line, None)?;
        let id = self.funcs.len() as u16;
        self.funcs.push(Func {
            name: name.to_string(),
            params: params.iter().map(|p| p.0.clone()).collect(),
            body: body_s,
            layout,
        });
        self.fn_info.push(FnInfo {
            params: Rc::new(params.to_vec()),
            body: Rc::new(body.clone()),
            line,
            lib: self.lib_prefix.clone(),
            mutable: self.mutable.clone(),
            flags,
        });
        if method {
            self.methods.entry(name.to_string()).or_default().push(id);
        } else {
            self.fnames.insert(name.to_string(), id);
            self.overloads.entry(name.to_string()).or_default().push(id);
        }
        Ok(())
    }

    /// Compiles a function's body in a frame of its own. `args` are one
    /// call's arguments (and the scopes they're read in).
    fn func_body(
        &mut self,
        params: &[Param],
        body: &ast::Block,
        line: usize,
        args: Option<&[CallArg]>,
    ) -> R<(Block, Layout, Flags)> {
        self.push_frame();
        let d = self.depth();
        let uid = self.uid();
        self.scopes.push((d, HashMap::new()));
        self.flags.push(Flags::default());
        let local = std::mem::take(&mut self.local);
        for (k, (p, _, ty, _)) in params.iter().enumerate() {
            let slot = self.new_slot();
            if let Some(t) = ty {
                self.slot_types.insert((uid, slot), t.clone());
            }
            if !self.mutable.contains(&(line, p.clone())) {
                let def = match args {
                    Some(a) => Def::Arg(a[k].0.clone(), self.line, a[k].1.clone()),
                    None => Def::Param,
                };
                self.defs.insert((uid, slot), def);
            }
            self.declare(p, Bind::Slot { depth: d, slot });
        }
        let body = self.block(body);
        self.local = local;
        self.scopes.pop();
        let layout = self.pop_frame();
        let flags = self.flags.pop().unwrap_or_default();
        Ok((body?, layout, flags))
    }

    /// A copy of function `f` for one call.
    fn instance(&mut self, f: u16, args: &[CallArg]) -> R<u16> {
        self.instances += 1;
        if self.instances > MAX_INSTANCES {
            return Err(
                self.err("Too many functions calling request.security() inside each other.")
            );
        }
        let info = self.fn_info[f as usize].clone();
        let globals = vec![self.scopes[0].clone()];
        let scopes = std::mem::replace(&mut self.scopes, globals);
        let lib = std::mem::replace(&mut self.lib_prefix, info.lib.clone());
        let mutable = std::mem::replace(&mut self.mutable, info.mutable.clone());
        let line = self.line;
        self.again += 1;
        self.calls.push((
            info.params.clone(),
            args.iter().map(|a| a.0.clone()).collect(),
            info.body.clone(),
        ));
        let r = self.func_body(&info.params, &info.body, info.line, Some(args));
        self.calls.pop();
        self.again -= 1;
        self.line = line;
        self.mutable = mutable;
        self.lib_prefix = lib;
        self.scopes = scopes;
        let (body, layout, flags) = r?;
        // What it does, its caller does.
        if let Some(top) = self.flags.last_mut() {
            top.per_call |= flags.per_call;
        }
        let base = &self.funcs[f as usize];
        let func = Func {
            name: base.name.clone(),
            params: base.params.clone(),
            body,
            layout,
        };
        self.funcs.push(func);
        self.fn_info.push(info);
        Ok((self.funcs.len() - 1) as u16)
    }

    /// The function to call for `f` here: itself, or a copy for this call
    /// when a `request.security` depends on it.
    fn callee(&mut self, f: u16, args: &[Option<&Expr>]) -> R<u16> {
        let info = &self.fn_info[f as usize];
        let flags = info.flags;
        let in_sec = !self.secs.is_empty();
        if let Some(top) = self.flags.last_mut() {
            top.globals |= flags.globals;
            top.requests |= flags.requests;
        }
        if flags.requests
            && let Some(s) = self.secs.last_mut()
        {
            s.nested = true;
        }
        if !(flags.per_call || (in_sec && flags.globals)) {
            return Ok(f);
        }
        let params = info.params.clone();
        let here = Rc::new(self.scopes.clone());
        let globals = Rc::new(vec![self.scopes[0].clone()]);
        let args: Vec<CallArg> = params
            .iter()
            .enumerate()
            .map(|(k, p)| match args.get(k).copied().flatten() {
                Some(e) => (Rc::new(e.clone()), here.clone()),
                None => (
                    Rc::new(p.1.clone().unwrap_or_else(|| self.node(ExprKind::Na))),
                    globals.clone(),
                ),
            })
            .collect();
        self.instance(f, &args)
    }

    /// A default argument, compiled for a call.
    fn default_arg(&mut self, e: &Expr, lib: Option<String>) -> R<E> {
        let tail = self.scopes.split_off(1);
        let lib = std::mem::replace(&mut self.lib_prefix, lib);
        let r = self.expr(e);
        self.lib_prefix = lib;
        self.scopes.extend(tail);
        r
    }

    // -------------------------------------------------------- expressions

    /// Compiles expression `e`; an error keeps the innermost position.
    fn expr(&mut self, e: &Expr) -> R<E> {
        let saved = self.pos;
        self.pos = e.span;
        let r = self.expr_kind(e);
        if r.is_ok() {
            self.pos = saved;
        }
        r
    }

    /// Compiles expression `e` (see [`Cx::expr`]).
    fn expr_kind(&mut self, e: &Expr) -> R<E> {
        Ok(match &e.kind {
            ExprKind::Int(i) => E::K(V::Int(*i)),
            ExprKind::Float(f) => E::K(V::Float(*f)),
            ExprKind::Str(s) => E::K(V::str(s.as_str())),
            ExprKind::Bool(b) => E::K(V::Bool(*b)),
            ExprKind::Color(c) => E::K(V::Color(*c)),
            ExprKind::Na => E::K(V::Na),
            ExprKind::Name(n) => self.name(n)?,
            ExprKind::Call { callee, args } => self.call(callee, args)?,
            ExprKind::Index(target, idx) => self.index(target, idx)?,
            ExprKind::Unary(op, x) => {
                let x = self.expr(x)?;
                let neg = *op == "-";
                if let E::K(v) = &x {
                    return Ok(E::K(if neg {
                        crate::run::neg(v)
                    } else {
                        V::Bool(!v.truthy())
                    }));
                }
                if neg {
                    E::Neg(Box::new(x))
                } else {
                    E::Not(Box::new(x))
                }
            }
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                let lazy = self.version >= 6;
                match *op {
                    "and" => E::And(Box::new(a), Box::new(b), lazy),
                    "or" => E::Or(Box::new(a), Box::new(b), lazy),
                    _ => {
                        let bop = Bin::of(op)
                            .ok_or_else(|| self.err(format!("Unknown operator {op}.")))?;
                        // v5 divides constant ints as ints.
                        if bop == Bin::Div
                            && self.version < 6
                            && let (Some(V::Int(p)), Some(V::Int(q))) =
                                (self.const_value(&a), self.const_value(&b))
                            && q != 0
                        {
                            return Ok(E::K(V::Int(p.wrapping_div(q))));
                        }
                        if let (E::K(x), E::K(y)) = (&a, &b) {
                            return Ok(E::K(crate::run::binary(bop, x, y)));
                        }
                        E::Bin(bop, Box::new(a), Box::new(b))
                    }
                }
            }
            ExprKind::Ternary(c, a, b) => {
                let c = self.expr(c)?;
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                if let E::K(v) = &c {
                    let dropped = if v.truthy() { &b } else { &a };
                    if self.resolve(dropped).is_none_or(|e| has_source(&e)) {
                        self.dropped_series = true;
                    }
                    return Ok(if v.truthy() { a } else { b });
                }
                E::Tern(Box::new(c), Box::new(a), Box::new(b))
            }
            ExprKind::If(branches, otherwise) => {
                let mut bs = Vec::new();
                for (c, b) in branches {
                    let c = self.expr(c)?;
                    bs.push((c, self.local_block(b)?));
                }
                let o = match otherwise {
                    Some(b) => Some(self.local_block(b)?),
                    // v6: an `if` that gives a bool gives false, never na,
                    // when no branch runs.
                    None => self
                        .bool_valued(branches.iter().map(|(_, b)| b))
                        .then(false_block),
                };
                E::If(bs, o)
            }
            ExprKind::Switch(subject, cases) => {
                let subj = subject
                    .as_ref()
                    .map(|s| self.expr(s))
                    .transpose()?
                    .map(Box::new);
                let mut cs = Vec::new();
                for (c, b) in cases {
                    let c = c.as_ref().map(|c| self.expr(c)).transpose()?;
                    cs.push((c, self.local_block(b)?));
                }
                // v6: a bool `switch` without a default gives false.
                if cases.iter().all(|(c, _)| c.is_some())
                    && self.bool_valued(cases.iter().map(|(_, b)| b))
                {
                    cs.push((None, false_block()));
                }
                E::Switch(subj, cs)
            }
            ExprKind::Loop(l) => match self.stmt(l)? {
                Some(s) => E::Loop(Box::new(s)),
                None => E::K(V::Na),
            },
            ExprKind::Tuple(items) => {
                E::Tuple(items.iter().map(|x| self.expr(x)).collect::<R<_>>()?)
            }
            ExprKind::Dot(obj, field) => {
                let o = self.expr(obj)?;
                self.check_field(field)?;
                E::Get(Box::new(o), Arc::from(field.as_str()))
            }
            ExprKind::MethodCall { recv, name, args } => self.method(recv, name, args)?,
        })
    }

    /// Reads a variable found in scope `k`.
    fn var(&mut self, n: &str, k: usize, depth: usize, slot: u16) -> R<E> {
        let var = (self.uids[depth], slot);
        self.used_series_folded_var |= self.series_folded_vars.contains(&var);
        let known = self.known.get(&var);
        if let Some(sd) = self.secs.last().map(|s| s.depth)
            && depth < sd
        {
            if let Some(e) = known {
                return Ok(e.clone());
            }
            let s = self.hoist(n, k, depth, slot)?;
            return Ok(if self.depth() == sd { E::L(s) } else { E::G(s) });
        }
        if depth == 0 && self.depth() > 0 {
            // Constants and inputs are the same everywhere.
            if let Some(e @ (E::K(_) | E::In(_) | E::InSrc(_))) = known {
                return Ok(e.clone());
            }
            if let Some(f) = self.flags.last_mut() {
                f.globals = true;
            }
        }
        self.slot_ref(depth, slot)
    }

    /// Recomputes a variable from outside the `request.security` being
    /// compiled in its frame, from the variable's definition, and returns
    /// its slot there.
    fn hoist(&mut self, n: &str, k: usize, depth: usize, slot: u16) -> R<u16> {
        let var = (self.uids[depth], slot);
        let sec = self.secs.last().expect("in a request");
        if let Some(s) = sec.hoisted.get(&var) {
            return Ok(*s);
        }
        let sd = sec.depth;
        let Some(def) = self.defs.get(&var).cloned() else {
            self.wants_slice |= depth == 0;
            return Err(self.err(format!(
                "request.security() can't recompute \"{n}\" on other bars because it changes with := or var. Put the calculation in a function and call that inside request.security()."
            )));
        };
        if self.inlining.contains(&var) {
            return Err(self.err(format!("\"{n}\" depends on itself.")));
        }
        self.inlining.push(var);
        // Compiled as if written in the request, at the top of its frame.
        let above = (self.frames.split_off(sd + 1), self.uids.split_off(sd + 1));
        let line = self.line;
        let local = std::mem::take(&mut self.local);
        self.again += 1;
        let mut tail = self.scopes.split_off(k + 1);
        let r = (|| match &def {
            Def::Param => {
                // Not known until it's called.
                self.flags.iter_mut().for_each(|f| f.per_call = true);
                Ok(vec![(var, self.new_slot())])
            }
            Def::Value(e, at) => {
                self.line = *at;
                let v = self.in_request(sd, e)?;
                let s = self.new_slot();
                self.prelude(*at, S::Let(s, v));
                Ok(vec![(var, s)])
            }
            Def::Arg(e, at, scopes) => {
                self.line = *at;
                let own = std::mem::replace(&mut self.scopes, (**scopes).clone());
                let v = self.in_request(sd, e);
                self.scopes = own;
                let v = v?;
                let s = self.new_slot();
                self.prelude(*at, S::Let(s, v));
                Ok(vec![(var, s)])
            }
            Def::Tuple(e, at, vars) => {
                self.line = *at;
                let v = self.in_request(sd, e)?;
                let slots: Vec<Option<u16>> =
                    vars.iter().map(|v| v.map(|_| self.new_slot())).collect();
                self.prelude(*at, S::LetTuple(slots.clone(), v));
                Ok(vars
                    .iter()
                    .zip(&slots)
                    .filter_map(|(v, s)| Some(((*v)?, (*s)?)))
                    .collect())
            }
        })();
        self.scopes.append(&mut tail);
        self.again -= 1;
        self.local = local;
        self.line = line;
        self.frames.extend(above.0);
        self.uids.extend(above.1);
        self.inlining.pop();
        let uid = self.uids[sd];
        for (v, s) in r? {
            if let Some(t) = self.slot_types.get(&v).cloned() {
                self.slot_types.insert((uid, s), t);
            }
            if let Some(sec) = self.secs.last_mut() {
                sec.hoisted.insert(v, s);
            }
        }
        match self.secs.last().and_then(|s| s.hoisted.get(&var)) {
            Some(s) => Ok(*s),
            None => Err(self.err(format!("request.security() can't recompute \"{n}\"."))),
        }
    }

    /// Compiles `e` in a request's scope at frame `depth`.
    fn in_request(&mut self, depth: usize, e: &Expr) -> R<E> {
        self.scopes.push((depth, HashMap::new()));
        let r = self.expr(e);
        self.scopes.pop();
        r
    }

    /// Adds `s` (at `line`) to the prelude of the request being compiled.
    fn prelude(&mut self, line: usize, s: S) {
        if let Some(sec) = self.secs.last_mut() {
            sec.prelude.push((ast::Span::new(line as u32, 0), s));
        }
    }

    /// Compiles the name `n`: a variable, bar field, built-in variable, constant or field.
    fn name(&mut self, n: &str) -> R<E> {
        match self.lookup_at(n) {
            Some((Bind::Slot { depth, slot }, k)) => return self.var(n, k, depth, slot),
            Some((Bind::Plot(_) | Bind::HLine(_), _)) => {
                return Err(self.err(format!("\"{n}\" is a plot; use it in fill().")));
            }
            None => {}
        }
        if let Some(f) = Field::by_name(n) {
            if self.sec_depth > 0 {
                self.need_bar_hist(0);
            }
            return Ok(E::Bar(f));
        }
        // A built-in variable (`ta.tr`, `barstate.islast`, `syminfo.mintick`).
        if let Some(def) = natives::lookup(n)
            && def.var
        {
            let args = match n {
                "ta.vwap" => vec![E::Bar(Field::Hlc3)],
                _ => vec![E::K(V::Na); def.params.len()],
            };
            return Ok(self.nat(def, args));
        }
        if let Some(v) = constant_in(self.version, n) {
            return Ok(E::K(v));
        }
        let lib = self.in_lib(n, |cx, n| cx.lib_consts.contains_key(n));
        if let Some(v) = self.lib_consts.get(&lib) {
            return Ok(E::K(v.clone()));
        }
        if let Some((en, m)) = n.rsplit_once('.')
            && let en = self.in_lib(en, |cx, e| cx.enums.contains_key(e))
            && let Some(members) = self.enums.get(&en)
        {
            if self.hidden(&en) {
                return Err(self.err(format!("{en} isn't exported by its library.")));
            }
            let id = self.enum_ids.get(&en).copied().unwrap_or(u16::MAX);
            return match members.iter().find(|(name, _)| name == m) {
                Some((_, t)) => Ok(E::K(V::Enum(id, t.as_str().into()))),
                None => Err(self.err(format!("{en} has no member called \"{m}\"."))),
            };
        }
        // obj.field
        if let Some((obj, field)) = n.rsplit_once('.')
            && self.lookup(obj.split('.').next().unwrap_or(obj)).is_some()
        {
            let (oe, fi) = self.field_path(obj, field)?;
            return Ok(E::Get(Box::new(oe), fi));
        }
        if self.version < 4
            && let Some(v) = bare_constant(n)
        {
            return Ok(E::K(v));
        }
        if natives::lookup(n).is_some() || self.fnames.contains_key(n) {
            return Err(self.err(format!("{n} is a function; call it with brackets: {n}(…).")));
        }
        if let Some(full) = renamed(n)
            && (full == "bar_index" || natives::lookup(&full).is_some_and(|d| d.var))
        {
            if self.version < 5 {
                return self.name(&full);
            }
            return Err(self.err(format!("Unknown name \"{n}\". Did you mean {full}?")));
        }
        if self.version < 5 && n.starts_with("input.") {
            return Ok(E::K(V::str(n)));
        }
        Err(self.err(format!("Unknown name \"{n}\".")))
    }

    /// `a.b.c` → (expression for `a.b`, field `c`), checking that some
    /// type has such a field.
    fn field_path(&mut self, obj: &str, field: &str) -> R<(E, Arc<str>)> {
        let oe = self.name(obj)?;
        self.check_field(field)?;
        Ok((oe, Arc::from(field)))
    }

    /// Returns an error unless some type has a field called `field`.
    fn check_field(&self, field: &str) -> R<()> {
        let known = crate::run::CHART_POINT_FIELDS.contains(&field)
            || self
                .types
                .iter()
                .any(|t| t.fields.iter().any(|f| f == field));
        if known {
            Ok(())
        } else {
            Err(self.err(format!("No type has a field called \"{field}\".")))
        }
    }

    /// Compiles a call of built-in `f` with `args`, folding it when it's pure and constant.
    fn nat(&mut self, f: &'static NatDef, mut args: Vec<E>) -> E {
        // A window whose length can change from bar to bar keeps the values
        // a longer one will need.
        if f.window
            && f.params
                .iter()
                .zip(&args)
                .any(|(p, a)| natives::LENGTHS.contains(p) && self.resolve(a).is_none())
        {
            args.resize(f.params.len(), E::K(V::Na));
            args.push(E::K(V::Bool(true)));
        }
        if f.pure && args.iter().all(|a| matches!(a, E::K(_))) {
            let vals: Vec<V> = args
                .iter()
                .map(|a| const_of(a).unwrap_or_default())
                .collect();
            let mut g = crate::run::G::scratch(self.env.clone(), self.version);
            let mut st = None;
            if let Ok(v) = (f.f)(&mut g, &vals, &mut st) {
                return E::K(v);
            }
        }
        let site = if f.state { self.new_state() } else { u16::MAX };
        E::Nat { f, args, site }
    }

    /// Compiles `target[idx]`, the value of `target` `idx` bars back.
    fn index(&mut self, target: &Expr, idx: &Expr) -> R<E> {
        let i = self.expr(idx)?;
        let n = match &i {
            E::K(v) => match v.i() {
                Some(k) if k >= 0 => k as usize,
                Some(_) => return Err(self.err("History offsets can't be negative.")),
                None => 0,
            },
            _ => self.dyn_hist,
        };
        if let ExprKind::Name(name) = &target.kind {
            match self.lookup_at(name) {
                Some((Bind::Slot { depth, slot }, k)) => {
                    // An input.source variable reads bar history directly.
                    if let Some(E::InSrc(k)) = self.known.get(&(self.uids[depth], slot)) {
                        let k = *k;
                        self.need_bar_hist(n);
                        return Ok(E::InSrcH(k, Box::new(i)));
                    }
                    let sd = self.secs.last().map(|s| s.depth).filter(|sd| depth < *sd);
                    let Some(sd) = sd else {
                        self.need_hist(depth, slot, n);
                        if depth == 0
                            && self.depth() > 0
                            && let Some(f) = self.flags.last_mut()
                        {
                            f.globals = true;
                        }
                        return Ok(match self.slot_ref(depth, slot)? {
                            E::L(s) => E::LH(s, Box::new(i)),
                            E::G(s) => E::GH(s, Box::new(i)),
                            e => e,
                        });
                    };
                    if !self.known.contains_key(&(self.uids[depth], slot)) {
                        let s = self.hoist(name, k, depth, slot)?;
                        self.need_hist(sd, s, n);
                        return Ok(if self.depth() == sd {
                            E::LH(s, Box::new(i))
                        } else {
                            E::GH(s, Box::new(i))
                        });
                    }
                }
                None => {
                    if let Some(f) = Field::by_name(name) {
                        self.need_bar_hist(n);
                        return Ok(E::BarH(f, Box::new(i)));
                    }
                }
                _ => {}
            }
        }
        let val = self.expr(target)?;
        if let E::InSrc(k) = val {
            self.need_bar_hist(n);
            return Ok(E::InSrcH(k, Box::new(i)));
        }
        if let E::K(_) = val {
            return Ok(val);
        }
        let slot = self.new_slot();
        let d = self.depth();
        self.need_hist(d, slot, n);
        Ok(E::HistOf {
            slot,
            val: Box::new(val),
            idx: Box::new(i),
        })
    }

    /// Compiles a call of `callee` with `args`: a user function, a built-in or a declaration.
    fn call(&mut self, callee: &str, args: &[Arg]) -> R<E> {
        // Generic arguments only matter to the type checker.
        let plain;
        // v6 bool arrays default to false, as array.new_bool does.
        let callee = if callee.replace(' ', "") == "array.new<bool>" {
            "array.new_bool"
        } else {
            callee
        };
        let callee = match callee.find('<') {
            Some(k) => {
                plain = callee[..k].to_string();
                plain.as_str()
            }
            None => callee,
        };
        if callee == "max_bars_back" {
            return self.max_bars_back(args);
        }
        // User functions shadow built-ins.
        let user = self.in_lib(callee, |cx, n| cx.fnames.contains_key(n));
        if self.hidden(&user) {
            return Err(self.err(format!("{callee} isn't exported by its library.")));
        }
        if self.fnames.contains_key(&user) {
            let f = self.overload(&user, args)?;
            return self.user_call(f, args);
        }
        if let Some(t) = callee.strip_suffix(".new")
            && let Some(ti) = self.type_id(t)
        {
            return self.new_udt(ti, args);
        }
        if is_input_call(callee) {
            return self.input(callee, args);
        }
        if matches!(
            callee,
            "plot"
                | "plotshape"
                | "plotchar"
                | "plotarrow"
                | "plotcandle"
                | "plotbar"
                | "hline"
                | "fill"
                | "bgcolor"
                | "barcolor"
                | "alertcondition"
                | "indicator"
                | "strategy"
                | "study"
                | "library"
        ) {
            return Err(self.err(format!("{callee}() can't be used inside an expression.")));
        }
        if matches!(
            callee,
            "request.security" | "security" | "request.security_lower_tf"
        ) {
            return self.security(callee, args);
        }
        if callee == "request.financial" {
            self.financial(callee, args)?;
        }
        // Method call on a variable: `arr.push(x)`, `obj.method()`.
        if let Some((obj, m)) = callee.rsplit_once('.')
            && natives::lookup(callee).is_none()
        {
            let var = self.lookup(obj.split('.').next().unwrap_or(obj)).is_some();
            let built_in = (self.methods.contains_key(m)
                || !natives::NativeMethods::new(m).is_empty())
                && (Field::by_name(obj).is_some()
                    || natives::lookup(obj).is_some_and(|d| d.var)
                    || constant_in(self.version, obj).is_some());
            if var || built_in {
                return self.method(&self.node(ExprKind::Name(obj.to_string())), m, args);
            }
            // Type.copy(obj)
            if m == "copy" && self.type_id(obj).is_some() && args.len() == 1 {
                return self.method(&args[0].value, "copy", &[]);
            }
        }
        // v3's color(red, 80).
        if callee == "color" && args.len() == 2 {
            return self.call("color.new", args);
        }
        if let Some(def) = natives::lookup(callee) {
            let mut argv = self.nat_args(def, args)?;
            // Overloads with a different first argument.
            match callee {
                "ta.pivothigh" | "ta.pivotlow"
                    if args.iter().filter(|a| a.name.is_none()).count() == 2 =>
                {
                    argv.rotate_right(1);
                    argv[0] = E::Bar(if callee == "ta.pivothigh" {
                        Field::High
                    } else {
                        Field::Low
                    });
                }
                "ta.highest" | "ta.lowest" | "ta.highestbars" | "ta.lowestbars"
                    if args.len() == 1 && args[0].name.is_none() =>
                {
                    argv[1] = argv[0].clone();
                    argv[0] = E::Bar(if callee.starts_with("ta.highest") {
                        Field::High
                    } else {
                        Field::Low
                    });
                }
                _ => {}
            }
            return Ok(self.nat(def, argv));
        }
        // A library's method called as a function through its alias:
        // `lib.f(x, …)` is `x.f(…)`.
        if let Some((alias, m)) = callee.split_once('.')
            && let Some(first) = args.first().filter(|a| a.name.is_none())
            && self.methods.get(m).is_some_and(|ids| {
                ids.iter().any(|id| {
                    self.fn_info[*id as usize].lib.as_deref() == Some(alias)
                        && self.method_visible(*id)
                })
            })
        {
            return self.method(&first.value, m, &args[1..]);
        }
        let in_scope = self
            .methods
            .get(callee)
            .is_some_and(|ids| ids.iter().any(|id| self.method_in_scope(*id)));
        // A method called as a function: `f(x, …)` is `x.f(…)`.
        if in_scope && let Some(first) = args.first().filter(|a| a.name.is_none()) {
            return self.method(&first.value, callee, &args[1..]);
        }
        if in_scope {
            return Err(self.err(format!(
                "{callee} is a method; call it on a value: x.{callee}(…)."
            )));
        }
        if self.version < 5 {
            match (callee, args) {
                ("iff", [c, a, b]) => {
                    return self.expr(&self.node(ExprKind::Ternary(
                        Box::new(c.value.clone()),
                        Box::new(a.value.clone()),
                        Box::new(b.value.clone()),
                    )));
                }
                ("offset", [x, k]) => {
                    return self.expr(&self.node(ExprKind::Index(
                        Box::new(x.value.clone()),
                        Box::new(k.value.clone()),
                    )));
                }
                _ => {}
            }
        }
        if let Some(full) = renamed(callee)
            && natives::lookup(&full).is_some()
        {
            if self.version < 5 {
                // tostring(x, y)'s names.
                let mut args = args.to_vec();
                if full == "str.tostring" {
                    for a in &mut args {
                        match a.name.as_deref() {
                            Some("x") => a.name = Some("value".into()),
                            Some("y") => a.name = Some("format".into()),
                            _ => {}
                        }
                    }
                }
                return self.call(&full, &args);
            }
            return Err(self.err(format!(
                "Unknown function \"{callee}\". Did you mean {full}()?"
            )));
        }
        Err(self.err(format!("Unknown function \"{callee}\".")))
    }

    /// Compiles `args` for the built-in `def`, in its parameters' order.
    fn nat_args(&mut self, def: &'static NatDef, args: &[Arg]) -> R<Vec<E>> {
        if def.name == "timestamp" && args.iter().any(|a| a.name.is_some()) {
            /// The parameters of `timestamp` with named arguments, in order, the zone first.
            const PARTS: &[&str] = &[
                "timezone", "year", "month", "day", "hour", "minute", "second",
            ];
            let zoned = args.iter().any(|a| a.name.as_deref() == Some("timezone"));
            let params = if zoned { PARTS } else { &PARTS[1..] };
            let mut params = params.to_vec();
            if args.len() == 1 {
                params = vec!["dateString"];
            }
            let bound = bind(def.name, &params, args, self.line)?;
            let last = bound.iter().rposition(|b| b.is_some()).map_or(0, |k| k + 1);
            return bound[..last]
                .iter()
                .enumerate()
                .map(|(k, a)| match a {
                    Some(e) => self.expr(e),
                    None => Ok(E::K(V::Int(if params[k] == "day" { 1 } else { 0 }))),
                })
                .collect();
        }
        if def.params == ["*"] {
            return args.iter().map(|a| self.expr(&a.value)).collect();
        }
        // v4's strategy.entry(long = true).
        let mut own: Vec<Arg>;
        let mut args = args;
        if self.version < 5 && matches!(def.name, "strategy.entry" | "strategy.order") {
            own = args.to_vec();
            for a in &mut own {
                if a.name.as_deref() == Some("long") {
                    a.name = Some("direction".into());
                }
            }
            args = &own;
        }
        if let Some(points) = natives::point_names(def.name)
            && self.takes_points(points, args)
        {
            return self.point_args(def, points, args);
        }
        let bound = bind(def.name, def.params, args, self.line)?;
        let given: Vec<bool> = bound.iter().map(|b| b.is_some()).collect();
        if let Some(k) = natives::missing(def, &given) {
            return Err(self.err(format!(
                "{}() needs a value for \"{}\".",
                def.name, def.params[k]
            )));
        }
        let mut out: Vec<E> = bound
            .into_iter()
            .map(|a| match a {
                Some(e) => self.expr(e),
                None => Ok(E::K(V::Na)),
            })
            .collect::<R<_>>()?;
        // Drawings tell a colour left out (the default) from an explicit
        // `na` (none): the left-out ones as a mask after the arguments.
        // `time(…, bars_back)` reads that many chart bars back (the third
        // argument is `bars_back` when it is a number).
        if matches!(def.name, "time" | "time_close") {
            for e in &out[2..4] {
                match e {
                    E::K(V::Int(n)) => {
                        self.need_bar_hist((*n).clamp(0, MAX_BARS_BACK as i64) as usize)
                    }
                    E::K(_) => {}
                    _ => self.need_bar_hist(self.dyn_hist),
                }
            }
        }
        if natives::OMITTED_MASK.contains(&def.name) {
            let mask = given
                .iter()
                .enumerate()
                .filter(|(_, g)| !**g)
                .fold(0i64, |m, (k, _)| m | (1 << k));
            out.push(E::K(V::Int(mask)));
        }
        // A point may still turn up first at run time (from a function, say):
        // the drawing then needs to know which arguments were positional.
        if natives::point_names(def.name).is_some() {
            let positional = args.iter().filter(|a| a.name.is_none()).count();
            out.push(E::K(V::Int(positional as i64)));
        }
        Ok(out)
    }

    /// Whether a drawing constructor call is its `chart.point` version: a
    /// point named, or a first argument known to be a point. When neither
    /// tells, a coordinate named means the coordinates' version, and
    /// otherwise the drawing decides when it sees its first argument.
    fn takes_points(&self, points: &[&str], args: &[Arg]) -> bool {
        let first = args.first().filter(|a| a.name.is_none());
        args.iter()
            .any(|a| a.name.as_deref().is_some_and(|n| points.contains(&n)))
            || first.and_then(|a| self.infer(&a.value)).as_deref() == Some("chart.point")
    }

    /// The `chart.point` version's arguments, bound to its own parameters
    /// and laid out in the coordinates' order (`natives::POINTS_LAID_OUT`):
    /// the points first, the coordinates they replace empty, the rest in
    /// their slots.
    fn point_args(&mut self, def: &NatDef, points: &[&str], args: &[Arg]) -> R<Vec<E>> {
        let np = points.len();
        let params: Vec<&str> = points
            .iter()
            .chain(&def.params[2 * np..])
            .copied()
            .collect();
        let bound = bind(def.name, &params, args, self.line)?;
        if let Some(k) = bound[..np].iter().position(Option::is_none) {
            return Err(self.err(format!(
                "{}() needs a value for \"{}\".",
                def.name, points[k]
            )));
        }
        let mut out = Vec::with_capacity(def.params.len() + 2);
        let mut mask = 0i64;
        for (k, b) in bound.into_iter().enumerate() {
            if k == np {
                out.extend((0..np).map(|_| E::K(V::Na)));
            }
            match b {
                Some(e) => out.push(self.expr(e)?),
                None => {
                    mask |= 1 << out.len();
                    out.push(E::K(V::Na));
                }
            }
        }
        out.push(E::K(V::Int(mask)));
        out.push(E::K(V::Int(natives::POINTS_LAID_OUT)));
        Ok(out)
    }

    /// Which of the functions declared as `name` takes `args`: the first
    /// whose parameters bind them and whose declared types don't clash
    /// with the arguments' evident types.
    fn overload(&self, name: &str, args: &[Arg]) -> R<u16> {
        let all = &self.overloads[name];
        if all.len() < 2 {
            return Ok(self.fnames[name]);
        }
        let fits = |f: u16| {
            let func = &self.funcs[f as usize];
            let info = &self.fn_info[f as usize];
            let params: Vec<&str> = func.params.iter().map(|s| s.as_str()).collect();
            let Ok(bound) = bind(name, &params, args, self.line) else {
                return None;
            };
            // How many conversions it takes.
            let mut cost = 0;
            for (k, a) in bound.iter().enumerate() {
                match a {
                    None if info.params[k].1.is_some() => {}
                    None => return None,
                    Some(e) => match (self.infer(e), info.params[k].2.as_deref()) {
                        (Some(have), Some(want)) if have == want || have == "na" => {}
                        (Some(have), Some("float")) if have == "int" => cost += 1,
                        (Some(have), Some(want))
                            if base_type(&have) == want || have == base_type(want) =>
                        {
                            cost += 1
                        }
                        (Some(_), Some(_)) => return None,
                        _ => cost += 1,
                    },
                }
            }
            Some(cost)
        };
        all.iter()
            .copied()
            .filter_map(|f| Some((fits(f)?, f)))
            .min_by_key(|(c, _)| *c)
            .map(|(_, f)| f)
            .ok_or_else(|| self.err(format!("No version of {name}() takes these arguments.")))
    }

    /// Compiles a call of user function `f` with `args`, at a new call site.
    fn user_call(&mut self, f: u16, args: &[Arg]) -> R<E> {
        let name = self.funcs[f as usize].name.clone();
        let info = self.fn_info[f as usize].clone();
        let params: Vec<&str> = info.params.iter().map(|p| p.0.as_str()).collect();
        let bound = bind(&name, &params, args, self.line)?;
        let mut argv = Vec::new();
        for (k, a) in bound.iter().enumerate() {
            argv.push(match (a, &info.params[k].1) {
                (Some(e), _) => self.expr(e)?,
                (None, Some(e)) => self.default_arg(e, info.lib.clone())?,
                (None, None) => {
                    return Err(self.err(format!("{name}() needs a value for \"{}\".", params[k])));
                }
            });
        }
        let f = self.callee(f, &bound)?;
        let frame = self.frame();
        frame.calls.push(f);
        let site = (frame.calls.len() - 1) as u16;
        Ok(E::Call {
            f,
            site,
            args: argv,
        })
    }

    /// Compiles `Type.new(args)` for the type with id `ti`, filling in the field defaults.
    fn new_udt(&mut self, ti: usize, args: &[Arg]) -> R<E> {
        let t = self.types[ti].clone();
        let params: Vec<&str> = t.fields.iter().map(|s| s.as_str()).collect();
        let bound = bind(&format!("{}.new", t.name), &params, args, self.line)?;
        let mut vals = Vec::new();
        for (k, a) in bound.into_iter().enumerate() {
            vals.push(match a {
                Some(e) => self.expr(e)?,
                None => match self.type_defaults[ti][k].clone() {
                    Some(d) => {
                        self.default_arg(&d, t.name.rsplit_once('.').map(|(p, _)| p.to_string()))?
                    }
                    None => E::K(V::Na),
                },
            });
        }
        Ok(E::New(ti as u16, vals))
    }

    /// What a method's first parameter takes.
    fn this_of(&self, f: u16) -> This {
        let info = &self.fn_info[f as usize];
        let Some(t) = info.params.first().and_then(|p| p.2.as_deref()) else {
            return This::Any;
        };
        let full = match &info.lib {
            Some(p) if self.types.iter().any(|x| x.name == format!("{p}.{t}")) => {
                format!("{p}.{t}")
            }
            _ => t.to_string(),
        };
        if let Some(i) = self.types.iter().position(|x| x.name == full) {
            return This::Udt(i as u16);
        }
        let elem = t
            .strip_prefix("array<")
            .and_then(|x| x.strip_suffix('>'))
            .map(Arc::from);
        This::Of(Arc::from(base_type(t)), elem)
    }

    /// Compiles the call of method `m` on `recv` with `args`.
    fn method(&mut self, recv: &Expr, m: &str, args: &[Arg]) -> R<E> {
        let r = self.expr(recv)?;
        let hint = self.infer(recv).map(Arc::from);
        let mut argv = Vec::new();
        let mut names = Vec::new();
        for a in args {
            names.push(a.name.as_deref().map(Arc::from));
            argv.push(self.expr(&a.value)?);
        }
        // One call site (its own frame) per method it could be.
        let mut user = Vec::new();
        let mut mismatch = None;
        for f in self.methods.get(m).cloned().unwrap_or_default() {
            if !self.method_visible(f) {
                continue;
            }
            let info = self.fn_info[f as usize].clone();
            let params: Vec<&str> = info.params.iter().skip(1).map(|p| p.0.as_str()).collect();
            let bound = match bind(m, &params, args, self.line) {
                Ok(b) => b,
                Err(e) => {
                    mismatch.get_or_insert(e);
                    continue;
                }
            };
            let this = self.this_of(f);
            let all: Vec<Option<&Expr>> = std::iter::once(Some(recv)).chain(bound).collect();
            let mut defaults = Vec::new();
            for p in info.params.iter() {
                defaults.push(match &p.1 {
                    Some(e) => Some(self.default_arg(e, info.lib.clone())?),
                    None => None,
                });
            }
            let f = self.callee(f, &all)?;
            let frame = self.frame();
            frame.calls.push(f);
            user.push(MethodCand {
                f,
                this,
                site: (frame.calls.len() - 1) as u16,
                defaults,
            });
        }
        let native = natives::NativeMethods::new(m);
        // Only user methods by this name, and the arguments fit none of them:
        // say why (`p.scale(2, k = 3)` has "k" twice), not that there's no method.
        if let Some(e) = mismatch
            && user.is_empty()
            && native.is_empty()
        {
            return Err(e);
        }
        Ok(E::Method {
            recv: Box::new(r),
            args: argv,
            site: Box::new(MethodSite {
                name: Arc::from(m),
                native,
                names,
                user,
                hint,
            }),
        })
    }

    /// Validates a `request.financial` call and records it for prefetching.
    /// The call itself compiles through the `request.financial` native,
    /// which steps the host-prefetched points by the current bar.
    ///
    /// # Errors
    ///
    /// Returns a compile error when the call is nested in a
    /// `request.security`, when symbol, financial id or period is not a
    /// constant, or when the registry rejects the id or period.
    fn financial(&mut self, callee: &str, args: &[Arg]) -> R<()> {
        if !self.secs.is_empty() {
            return Err(self.err(
                "request.financial() can't be used inside request.security(): it reads period history of the chart's own bars.",
            ));
        }
        let params: &[&str] = &[
            "symbol",
            "financial_id",
            "period",
            "gaps",
            "ignore_invalid_symbol",
            "currency",
        ];
        let b = bind(callee, params, args, self.line)?;
        let (Some(sym), Some(id), Some(period)) = (b[0], b[1], b[2]) else {
            return Err(
                self.err("request.financial() needs a symbol, a financial_id and a period.")
            );
        };
        let sym = self.expr(sym)?;
        let id = self.expr(id)?;
        let period = self.expr(period)?;
        let const_str = |e: &E| match e {
            E::K(V::Str(s)) => Some(s.to_string()),
            _ => None,
        };
        let Some(financial_id) = const_str(&id) else {
            return Err(self.err("request.financial() financial_id must be a constant string."));
        };
        let Some(period_text) = const_str(&period) else {
            return Err(self.err("request.financial() period must be a constant string."));
        };
        crate::financial::validate(&financial_id, &period_text)
            .map_err(|message| self.err(message))?;
        let symbol = match &sym {
            E::K(V::Str(s)) => {
                let parsed = crate::host::TickerId::parse(s);
                if parsed.symbol.is_empty() || parsed.symbol == self.env.tickerid {
                    self.env.tickerid.clone()
                } else {
                    parsed.data_symbol()
                }
            }
            E::Nat { f, .. } if f.name == "syminfo.tickerid" || f.name == "syminfo.ticker" => {
                self.env.tickerid.clone()
            }
            _ => {
                return Err(self.err(
                    "request.financial() symbol must be a constant string or syminfo.tickerid.",
                ));
            }
        };
        let request = crate::FinancialRequest {
            symbol,
            financial_id,
            period: period_text,
        };
        if !self.financial_prefetch.contains(&request) {
            self.financial_prefetch.push(request);
        }
        Ok(())
    }

    /// Compiles a `request.security` or `request.security_lower_tf` call (`callee`) with
    /// `args`.
    fn security(&mut self, callee: &str, args: &[Arg]) -> R<E> {
        let lower = callee == "request.security_lower_tf";
        let params: &[&str] = if lower {
            &[
                "symbol",
                "timeframe",
                "expression",
                "ignore_invalid_symbol",
                "currency",
                "ignore_invalid_timeframe",
                "calc_bars_count",
            ]
        } else {
            &[
                "symbol",
                "timeframe",
                "expression",
                "gaps",
                "lookahead",
                "ignore_invalid_symbol",
                "currency",
                "calc_bars_count",
            ]
        };
        let b = bind(callee, params, args, self.line)?;
        let (Some(sym), Some(tf), Some(expr)) = (b[0], b[1], b[2]) else {
            return Err(self.err(format!(
                "{callee}() needs a symbol, a timeframe and an expression."
            )));
        };
        let sym = self.expr(sym)?;
        // This chart's symbol is known now; anything else is looked up when
        // the script runs (its bars are fetched on demand).
        let symbol = match &sym {
            E::K(V::Str(s)) => {
                let same = s.as_ref() == self.env.tickerid
                    || s.as_ref() == self.env.ticker()
                    || s.is_empty();
                (!same).then_some(sym)
            }
            E::Nat { f, .. } if f.name == "syminfo.tickerid" || f.name == "syminfo.ticker" => None,
            _ => Some(sym),
        };
        let tf = self.expr(tf)?;
        let gaps = match b.get(3).copied().flatten().filter(|_| !lower) {
            Some(g) => self.expr(g)?,
            None => E::K(V::Bool(false)),
        };
        let lookahead = match b.get(4).copied().flatten().filter(|_| !lower) {
            Some(g) => self.expr(g)?,
            None => E::K(V::Bool(false)),
        };
        let currency = match b[if lower { 4 } else { 6 }] {
            Some(c) => self.expr(c)?,
            None => E::K(V::Na),
        };
        if !matches!(&lookahead, E::K(V::Bool(false) | V::Na))
            && !matches!(&lookahead, E::K(V::Str(s)) if s.ends_with("_off"))
        {
            self.lookahead = true;
        }
        self.requests = true;
        if let Some(f) = self.flags.last_mut() {
            f.requests = true;
        }
        if let Some(s) = self.secs.last_mut() {
            s.nested = true;
        }
        // The expression gets its own frame, as if it were a function
        // called on the other timeframe's bars.
        let outer = std::mem::take(&mut self.wants_slice);
        let mut done = self
            .request_body(expr, &[], &[])
            .map(|b| Body::Here(Box::new(b)));
        if done.is_err() && std::mem::take(&mut self.wants_slice) {
            if !self.flags.is_empty() && (self.calls.is_empty() || !self.at_flow) {
                // In a function (or in one it calls, while the function's
                // declaration is what's being compiled): what the state is
                // depends on where it's called.
                self.flags.iter_mut().for_each(|f| f.per_call = true);
                done = Ok(Body::Here(Box::default()));
            } else {
                let (before, after) = self.slice_for(expr);
                if after.is_empty() {
                    self.again += 1;
                    done = self
                        .request_body(expr, &before, &[])
                        .map(|b| Body::Here(Box::new(b)));
                    self.again -= 1;
                } else if self.secs.is_empty() {
                    self.late.push(LateRequest {
                        expr: expr.clone(),
                        before,
                        after,
                        scopes: self.scopes.clone(),
                        uids: self.uids.clone(),
                        lib: self.lib_prefix.clone(),
                        mutable: self.mutable.clone(),
                        calls: self.calls.clone(),
                        line: self.line,
                        at: self.root_at,
                    });
                    done = Ok(Body::Late((self.late.len() - 1) as u16));
                }
            }
        }
        self.wants_slice = outer;
        let body = done?;
        self.note_prefetch(symbol.as_ref(), &tf);
        let frame = self.frame();
        frame.secs += 1;
        let site = (frame.secs - 1) as u16;
        Ok(E::Security(Box::new(Sec {
            symbol,
            tf,
            body,
            gaps,
            lookahead,
            currency,
            site,
            lower,
        })))
    }

    /// Records a request whose `symbol` (none for the chart's) and `tf` are
    /// constants, so the host can load the series before the script runs.
    fn note_prefetch(&mut self, symbol: Option<&E>, tf: &E) {
        let symbol = match symbol {
            None => self.env.tickerid.clone(),
            Some(E::K(V::Str(s))) => {
                // The series the host serves: without the chart type and
                // currency the engine applies itself.
                let id = crate::host::TickerId::parse(s);
                if id.symbol.is_empty() {
                    self.env.tickerid.clone()
                } else {
                    id.data_symbol()
                }
            }
            Some(_) => return,
        };
        let E::K(V::Str(tf)) = tf else { return };
        let Some(timeframe) = natives::parse_tf(tf.trim()) else {
            return;
        };
        let r = crate::Request { symbol, timeframe };
        if !self.prefetch.contains(&r) {
            self.prefetch.push(r);
        }
    }

    /// Compiles the requests that were left for last.
    fn compile_late(&mut self) -> R<Vec<SecBody>> {
        let globals = self.scopes[0].clone();
        let mut out = Vec::new();
        self.again += 1;
        for l in std::mem::take(&mut self.late) {
            // A late request belongs to the top-level statement that holds it.
            // `at_flow` was left as the last statement the main loop compiled;
            // set it again so a request in a late statement is not mistaken for
            // one inside a function declaration (which has no flow position).
            self.at_flow = !matches!(
                &self.ast[l.at].kind,
                StmtKind::Func { .. }
                    | StmtKind::Type { .. }
                    | StmtKind::Enum { .. }
                    | StmtKind::Import { .. }
            );
            self.frames = vec![Layout::default(); l.uids.len()];
            self.uids = l.uids;
            self.scopes = l.scopes;
            // Everything declared by now, for the statements below it.
            self.scopes[0] = globals.clone();
            self.lib_prefix = l.lib;
            self.mutable = l.mutable;
            self.calls = l.calls;
            self.line = l.line;
            self.root_at = l.at;
            self.local = 0;
            out.push(self.request_body(&l.expr, &l.before, &l.after)?);
        }
        Ok(out)
    }

    /// The top-level statements a request's expression depends on, when it
    /// uses variables that are reassigned.
    fn slice_for(&mut self, expr: &Expr) -> (Vec<Stmt>, Vec<Stmt>) {
        let ast = self.ast.clone();
        let p = match &self.slices {
            Some(p) => p.clone(),
            None => {
                let p = Rc::new(crate::slice::Program::new(&ast));
                self.slices = Some(p.clone());
                p
            }
        };
        let mut names = p.names(std::iter::once(expr));
        // Through the functions it's in, innermost first.
        for (params, args, body) in self.calls.iter().rev() {
            names = p.outside(names, params, args, body);
        }
        let (before, after): (Vec<usize>, Vec<usize>) = p
            .needed(self.root_at, names)
            .into_iter()
            .filter(|k| {
                !matches!(&ast[*k].kind, StmtKind::Decl { value: Expr { kind: ExprKind::Call { callee, .. }, .. }, .. } if callee == "plot" || callee == "hline")
            })
            .partition(|k| *k < self.root_at);
        let get = |ks: Vec<usize>| ks.into_iter().map(|k| ast[k].clone()).collect();
        (get(before), get(after))
    }

    /// Compiles a request's expression, between the top-level statements it
    /// depends on (see [`Cx::slice_for`]).
    fn request_body(&mut self, expr: &Expr, before: &[Stmt], after: &[Stmt]) -> R<SecBody> {
        if self.secs.len() >= 4 {
            return Err(self.err("Too many request.security() calls inside each other."));
        }
        self.push_frame();
        let depth = self.depth();
        self.sec_depth += 1;
        self.secs.push(SecCx {
            depth,
            hoisted: HashMap::new(),
            prelude: Vec::new(),
            nested: false,
        });
        let saved_bar = std::mem::replace(&mut self.sec_bar_hist, 1);
        let line = self.line;
        let r = self.request_parts(expr, before, after, depth);
        self.line = line;
        let bar_hist = std::mem::replace(&mut self.sec_bar_hist, saved_bar);
        self.sec_depth -= 1;
        let cx = self.secs.pop();
        let layout = self.pop_frame();
        let (e, post) = r?;
        let (prelude, nested) = cx.map(|c| (c.prelude, c.nested)).unwrap_or_default();
        Ok(SecBody {
            prelude,
            expr: Some(e),
            post,
            nested,
            layout,
            bar_hist,
        })
    }

    /// Compiles `expr` in a request's frame at `depth` with the statements `before` and
    /// `after` it, and returns the expression and the statements after it.
    fn request_parts(
        &mut self,
        expr: &Expr,
        before: &[Stmt],
        after: &[Stmt],
        depth: usize,
    ) -> R<(E, Block)> {
        let mut own = (depth, HashMap::new());
        let pre = self.request_stmts(before, &mut own)?;
        if let Some(sec) = self.secs.last_mut() {
            // Variables the statements recomputed come before them.
            sec.prelude.extend(pre);
        }
        self.scopes.push((depth, HashMap::new()));
        let e = self.expr(expr);
        self.scopes.pop();
        let e = e?;
        let post = self.request_stmts(after, &mut own)?;
        Ok((e, post))
    }

    /// Top-level statements, compiled into a request's frame.
    fn request_stmts(&mut self, stmts: &[Stmt], own: &mut Scope) -> R<Block> {
        if stmts.is_empty() {
            return Ok(Vec::new());
        }
        let scopes = vec![self.scopes[0].clone(), std::mem::take(own)];
        let scopes = std::mem::replace(&mut self.scopes, scopes);
        let local = std::mem::take(&mut self.local);
        let mut out = Vec::new();
        let r = stmts.iter().try_for_each(|s| -> R<()> {
            let at = self.secs.last().map_or(0, |c| c.prelude.len());
            let compiled = self.block(std::slice::from_ref(s))?;
            // What it needed recomputed, then it.
            if let Some(sec) = self.secs.last_mut() {
                out.extend(sec.prelude.drain(at..));
            }
            out.extend(compiled);
            // From here on the script's variable is this one.
            if let StmtKind::Decl { names, line, .. } = &s.kind {
                for n in names {
                    let Some(g) = self.root_slots.get(&(*line, n.clone())).copied() else {
                        continue;
                    };
                    if let Some(Bind::Slot { slot, .. }) = self.scopes[1].1.get(n).copied()
                        && let Some(sec) = self.secs.last_mut()
                    {
                        sec.hoisted.insert((0, g), slot);
                    }
                }
            }
            Ok(())
        });
        *own = std::mem::take(&mut self.scopes[1]);
        self.scopes = scopes;
        self.local = local;
        r.map(|_| out)
    }

    // -------------------------------------------------------- inputs

    /// Compiles the input call `callee` with `args`, and declares the input.
    fn input(&mut self, callee: &str, args: &[Arg]) -> R<E> {
        // Source compiled a second time (for request.security) means the
        // inputs it made the first time.
        let cache = (self.line, format!("{callee}{args:?}"));
        if self.again > 0
            && let Some(e) = self.input_cache.get(&cache)
        {
            return Ok(e.clone());
        }
        // Parameter order follows the overloads in the reference manual.
        /// The parameters of `input.int` and `input.float` without options.
        const NUMBER: &[&str] = &[
            "defval", "title", "minval", "maxval", "step", "tooltip", "inline", "group", "confirm",
            "display", "active",
        ];
        /// The parameters of an input with a list of options.
        const CHOICE: &[&str] = &[
            "defval", "title", "options", "tooltip", "inline", "group", "confirm", "display",
            "active",
        ];
        /// The parameters of the inputs with no range or options.
        const PLAIN: &[&str] = &[
            "defval", "title", "tooltip", "inline", "group", "confirm", "display", "active",
        ];
        /// The parameters of v4's `input` with a `type` argument.
        const V4: &[&str] = &[
            "defval", "title", "type", "minval", "maxval", "confirm", "step", "options", "tooltip",
            "inline", "group",
        ];
        /// The parameters of a plain `input`.
        const ANY: &[&str] = &[
            "defval", "title", "tooltip", "inline", "group", "display", "active",
        ];
        /// The parameters of v6's `input.source`.
        const SOURCE: &[&str] = &[
            "defval", "title", "tooltip", "inline", "group", "display", "active", "confirm",
        ];
        /// The parameters of v6's `input.text_area`.
        const TEXT_AREA: &[&str] = &[
            "defval", "title", "tooltip", "group", "confirm", "display", "active",
        ];
        let options_third = matches!(
            args.get(2),
            Some(Arg {
                name: None,
                value: Expr {
                    kind: ExprKind::Tuple(_),
                    ..
                }
            })
        ) || args.iter().any(|a| a.name.as_deref() == Some("options"));
        let params: &[&str] = match callee {
            "input"
                if args.iter().any(|a| {
                    matches!(
                        a.name.as_deref(),
                        Some("type" | "minval" | "maxval" | "step" | "options")
                    )
                }) =>
            {
                V4
            }
            "input" => ANY,
            "input.int" | "input.float" if options_third => CHOICE,
            "input.int" | "input.float" => NUMBER,
            "input.string" | "input.session" | "input.timeframe" | "input.enum" => CHOICE,
            "input.source" if self.version >= 6 => SOURCE,
            "input.text_area" if self.version >= 6 => TEXT_AREA,
            "input.bool" | "input.color" | "input.source" | "input.symbol" | "input.text_area"
            | "input.time" | "input.price" => PLAIN,
            _ => return Err(self.err(format!("Unknown input type \"{callee}\"."))),
        };
        let b = bind(callee, params, args, self.line)?;
        let arg = |name: &str| params.iter().position(|p| *p == name).and_then(|k| b[k]);
        let get = |cx: &mut Cx, name: &str| -> R<Option<V>> {
            match arg(name) {
                Some(e) => Ok(Some(cx.input_const_value(e)?.ok_or_else(|| {
                    cx.err(format!("The input's \"{name}\" must be a constant."))
                })?)),
                None => Ok(None),
            }
        };
        let text = |cx: &mut Cx, name: &str| -> R<Option<String>> {
            get(cx, name)?
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| cx.err(format!("The input's \"{name}\" must be a string.")))
                })
                .transpose()
        };
        let title = text(self, "title")?;
        let untitled = title.is_none();
        let group = text(self, "group")?;
        let tooltip = text(self, "tooltip")?;
        let inline = text(self, "inline")?;
        let minval = get(self, "minval")?;
        let maxval = get(self, "maxval")?;
        let step = get(self, "step")?;
        let confirm = match get(self, "confirm")? {
            None | Some(V::Bool(false)) => false,
            Some(V::Bool(true)) => true,
            _ => return Err(self.err("The input's \"confirm\" must be a constant bool.")),
        };
        // Any constant display value, as in TradingView (`display.all - display.status_line`,
        // even `display.status_line + display.pane`); an input only uses the status-line
        // and Data Window parts.
        let display = match get(self, "display")? {
            None => None,
            Some(V::Display(mask)) => Some(mask),
            _ => return Err(self.err("Input display must be a constant display value.")),
        };
        let active = arg("active")
            .map(|e| self.input_condition(e))
            .transpose()?
            .flatten();
        // input.source's default is a bar field.
        let defval_expr =
            b[0].ok_or_else(|| self.err(format!("{callee}() needs a default value.")))?;
        let options: Vec<V> = match arg("options").map(|e| &e.kind) {
            Some(ExprKind::Tuple(items)) => {
                if callee == "input.enum"
                    && let ExprKind::Name(default) = &defval_expr.kind
                    && let Some((en, _)) = default.rsplit_once('.')
                    && (!items
                        .iter()
                        .all(|e| matches!(&e.kind, ExprKind::Name(n) if n.rsplit_once('.').is_some_and(|(ty, _)| ty == en)))
                        || !items.contains(defval_expr))
                {
                    return Err(self.err("Input options must contain the default member and belong to its enum."));
                }
                let mut out = Vec::new();
                for it in items {
                    out.push(
                        self.input_const_value(it)?
                            .ok_or_else(|| self.err("Input options must be constants."))?,
                    );
                }
                out
            }
            Some(_) => {
                return Err(
                    self.err("Input options go in square brackets: options = [\"A\", \"B\"].")
                );
            }
            None => Vec::new(),
        };
        let options = if callee == "input.enum" {
            let en = match &defval_expr.kind {
                ExprKind::Name(n) => n.rsplit_once('.').map(|(e, _)| e.to_string()),
                _ => None,
            }
            .filter(|e| self.enums.contains_key(e))
            .ok_or_else(|| {
                self.err("input.enum() needs an enum member as its default, like Signal.buy.")
            })?;
            if arg("options").is_none() {
                let id = self.enum_ids.get(&en).copied().unwrap_or(u16::MAX);
                self.enums[&en]
                    .iter()
                    .map(|(_, t)| V::Enum(id, t.as_str().into()))
                    .collect()
            } else {
                options
            }
        } else {
            options
        };
        let src_default = match &defval_expr.kind {
            ExprKind::Name(n) if Field::by_name(n).is_some() => Some(n.clone()),
            _ => None,
        };
        let is_source = callee == "input.source" || (callee == "input" && src_default.is_some());
        let defval = if is_source {
            V::str(src_default.clone().unwrap_or_else(|| "close".into()))
        } else {
            self.input_const_value(defval_expr)?
                .ok_or_else(|| self.err("An input's default value must be a constant."))?
        };
        let selected = options.iter().find(|o| {
            (o.type_name() == defval.type_name() || (o.is_number() && defval.is_number()))
                && o.equals(&defval)
        });
        if arg("options").is_some() && selected.is_none() {
            return Err(self.err("The input's default value must be in its options."));
        }
        let choice_default = || Value::Text(input_option(selected.unwrap_or(&defval)));
        let opts_text = || -> Vec<String> { options.iter().map(input_option).collect() };
        let (kind, default, conv) = if is_source {
            (
                InputKind::Source,
                Value::Text(defval.as_str().unwrap_or("close").into()),
                Conv::Source,
            )
        } else {
            match (callee, &defval) {
                ("input.color", _) | ("input", V::Color(_)) => (
                    InputKind::Color,
                    Value::Text(format!("#{:08X}", defval.color().unwrap_or(0))),
                    Conv::Color,
                ),
                ("input.bool", _) | ("input", V::Bool(_)) => {
                    (InputKind::Bool, Value::Bool(defval.truthy()), Conv::Bool)
                }
                ("input.int", _) | ("input", V::Int(_)) if !options.is_empty() => (
                    numeric_choices(&options, opts_text()),
                    choice_default(),
                    Conv::IntChoice,
                ),
                ("input.float", _) | ("input", V::Float(_)) if !options.is_empty() => (
                    numeric_choices(&options, opts_text()),
                    choice_default(),
                    Conv::FloatChoice,
                ),
                ("input.int", _) | ("input", V::Int(_)) => (
                    InputKind::Int {
                        min: minval
                            .as_ref()
                            .and_then(|v| v.i())
                            .unwrap_or(-1_000_000_000_000),
                        max: maxval
                            .as_ref()
                            .and_then(|v| v.i())
                            .unwrap_or(1_000_000_000_000),
                        step: step
                            .as_ref()
                            .and_then(|v| v.i())
                            .filter(|s| *s > 0)
                            .unwrap_or(1),
                    },
                    Value::Int(defval.i().unwrap_or(0)),
                    Conv::Int,
                ),
                ("input.float", _) | ("input", V::Float(_)) => (
                    InputKind::Float {
                        min: minval
                            .as_ref()
                            .map(|v| v.f())
                            .filter(|f| !f.is_nan())
                            .unwrap_or(-1e15),
                        max: maxval
                            .as_ref()
                            .map(|v| v.f())
                            .filter(|f| !f.is_nan())
                            .unwrap_or(1e15),
                        step: step
                            .as_ref()
                            .map(|v| v.f())
                            .filter(|f| f.is_finite() && *f > 0.0)
                            .unwrap_or(1.0),
                    },
                    Value::Float(defval.f()),
                    Conv::Float,
                ),
                ("input.price", _) => (
                    InputKind::Price {
                        min: -1e15,
                        max: 1e15,
                        step: 0.1,
                    },
                    Value::Float(defval.f()),
                    Conv::Float,
                ),
                ("input.time", _) => (
                    InputKind::Time,
                    Value::Text(natives::input_date(&self.env, defval.i().unwrap_or(0))),
                    Conv::Time,
                ),
                ("input.text_area" | "input.timeframe" | "input.session" | "input.symbol", _) => (
                    match callee {
                        "input.text_area" => InputKind::TextArea,
                        "input.timeframe" => InputKind::Timeframe {
                            options: arg("options").map(|_| opts_text()),
                            version: self.version,
                        },
                        "input.session" => InputKind::Session {
                            options: arg("options").map(|_| opts_text()),
                        },
                        _ => InputKind::Symbol,
                    },
                    Value::Text(defval.as_str().unwrap_or("").into()),
                    Conv::Str,
                ),
                ("input.enum", V::Enum(id, title)) => (
                    InputKind::Choice {
                        options: opts_text(),
                    },
                    Value::Text(title.to_string()),
                    Conv::Enum(*id),
                ),
                (_, _) if !options.is_empty() => (
                    InputKind::Choice {
                        options: opts_text(),
                    },
                    Value::Text(defval.as_str().unwrap_or("").into()),
                    Conv::Str,
                ),
                (_, _) => (
                    InputKind::Text,
                    Value::Text(defval.as_str().unwrap_or("").into()),
                    Conv::Str,
                ),
            }
        };
        let title = title.unwrap_or_else(|| match conv {
            Conv::Source => "Source".into(),
            _ => format!("Input {}", self.inputs.len() + 1),
        });
        let display = display.unwrap_or(if matches!(kind, InputKind::Bool | InputKind::Color) {
            Display::NONE
        } else {
            Display::ALL
        });
        let mut id = slug(&title);
        let base = id.clone();
        let mut k = 2;
        while self.input_ids.contains_key(&id) {
            id = format!("{base}_{k}");
            k += 1;
        }
        self.input_ids.insert(id.clone(), self.inputs.len());
        self.inputs.push(InputDef {
            spec: InputSpec {
                id: owned(id),
                title: owned(title),
                kind,
                default,
                group: group.map(owned),
                presentation: InputPresentation {
                    tooltip: tooltip.map(owned),
                    inline: inline.map(owned),
                    display: InputDisplay::Mask(display),
                    has_active_rule: active.is_some(),
                    active,
                    confirm,
                },
            },
            conv,
            untitled,
        });
        let i = (self.inputs.len() - 1) as u16;
        let e = if conv == Conv::Source {
            E::InSrc(i)
        } else {
            E::In(i)
        };
        self.input_cache.insert(cache, e.clone());
        Ok(e)
    }

    /// An expression of constants and inputs, with the inputs' defaults
    /// (for declarations).
    fn const_or_default(&self, e: &E) -> Option<V> {
        self.eval_default(e)
    }

    /// Returns the default value of input `i`.
    fn input_default(&self, i: u16) -> V {
        let input = &self.inputs[i as usize];
        input.conv.read(
            &input.spec.id,
            &input.spec.default,
            &self.env,
            &Inputs::default(),
        )
    }

    /// `±input + k`, as (input, sign, k); constants have no input.
    fn linear(&self, e: &E) -> Option<(Option<u16>, i64, i64)> {
        match e {
            E::K(v) => Some((None, 0, v.i()?)),
            E::In(i) => Some((Some(*i), 1, 0)),
            E::L(_) | E::G(_) => self.linear(&self.resolve(e)?),
            E::Neg(x) => {
                let (i, s, k) = self.linear(x)?;
                Some((i, -s, -k))
            }
            E::Bin(op @ (Bin::Add | Bin::Sub), a, b) => {
                let (ia, sa, ka) = self.linear(a)?;
                let (ib, sb, kb) = self.linear(b)?;
                let (sb, kb) = if *op == Bin::Sub {
                    (-sb, -kb)
                } else {
                    (sb, kb)
                };
                match (ia, ib) {
                    (Some(_), Some(_)) => None,
                    (Some(i), None) => Some((Some(i), sa, ka + kb)),
                    (None, Some(i)) => Some((Some(i), sb, ka + kb)),
                    (None, None) => Some((None, 0, ka + kb)),
                }
            }
            _ => None,
        }
    }

    /// A plot offset: a constant or a linear function of one input
    /// (`offset = -displacement + 1`).
    fn offset_of(&self, e: &E) -> R<Offset> {
        match self.linear(e) {
            Some((None, _, k)) => Ok(Offset::Fixed(k)),
            Some((Some(i), sign, add)) => Ok(Offset::Input {
                id: self.inputs[i as usize].spec.id.clone(),
                sign,
                add,
            }),
            // Anything else is evaluated once with the inputs' defaults.
            None => match self.eval_default(e).and_then(|v| v.i()) {
                Some(k) => Ok(Offset::Fixed(k)),
                None => Err(self.err(
                    "A plot's offset must be a constant or an input (plus or minus a constant).",
                )),
            },
        }
    }

    /// Evaluates an expression of constants and inputs with the inputs'
    /// default values.
    fn eval_default(&self, e: &E) -> Option<V> {
        eval_fixed(
            e,
            &|i| self.input_default(i),
            &|e| self.resolve(e),
            &self.env,
            self.version,
        )
    }

    // -------------------------------------------------------- outputs

    /// Declaration and output calls. `Ok(None)` = not one of them;
    /// `Ok(Some(None))` = handled, nothing to run per bar.
    fn output_call(&mut self, callee: &str, args: &[Arg]) -> R<Option<Option<S>>> {
        let line = self.line;
        let is_output = matches!(
            callee,
            "plot"
                | "plotshape"
                | "plotchar"
                | "plotarrow"
                | "plotcandle"
                | "plotbar"
                | "hline"
                | "fill"
                | "bgcolor"
                | "barcolor"
                | "alertcondition"
        );
        if is_output && (self.local > 0 || self.depth() > 0) {
            return Err(self.err(format!(
                "{callee}() can't be used in a local block or function (Pine's rule)."
            )));
        }
        Ok(Some(match callee {
            "indicator" | "study" | "strategy" | "library" => {
                self.declaration(callee, args)?;
                None
            }
            "plot" => Some(self.plot(args)?),
            "plotshape" | "plotchar" => Some(self.plotshape(callee, args)?),
            "plotarrow" => Some(self.plotarrow(args)?),
            "plotcandle" | "plotbar" => Some(self.plotcandle(callee, args)?),
            "hline" => {
                self.hline(args)?;
                None
            }
            "fill" => self.fill(args)?,
            "bgcolor" | "barcolor" => Some(self.color_plot(callee, args)?),
            "alertcondition" => {
                let b = bind(callee, &["condition", "title", "message"], args, line)?;
                let Some(cond) = b[0] else {
                    return Err(self.err("alertcondition() needs a condition."));
                };
                let cond = self.expr(cond)?;
                let text = |cx: &mut Cx, e: Option<&Expr>| -> R<String> {
                    Ok(match e {
                        Some(e) => {
                            let e = cx.expr(e)?;
                            cx.eval_default(&e)
                                .and_then(|v| v.as_str().map(|s| s.to_string()))
                                .unwrap_or_default()
                        }
                        None => String::new(),
                    })
                };
                let title = text(self, b[1])?;
                let message = text(self, b[2])?;
                let title = if title.is_empty() {
                    format!("Alert {}", self.alertconditions.len() + 1)
                } else {
                    title
                };
                self.alertconditions.push(AlertCondDef { title, message });
                Some(S::AlertCond {
                    i: (self.alertconditions.len() - 1) as u16,
                    cond,
                })
            }
            _ => return Ok(None),
        }))
    }

    /// Reads the declaration `callee` (`indicator`, `strategy` or `library`) and its `args`.
    fn declaration(&mut self, callee: &str, args: &[Arg]) -> R<()> {
        if self.kind.is_some() {
            return Err(
                self.err("A script can only declare indicator(), strategy() or library() once.")
            );
        }
        self.kind = Some(match callee {
            "strategy" => Kind::Strategy,
            "library" => Kind::Library,
            _ => Kind::Indicator,
        });
        let params: &[&str] = match callee {
            "strategy" => &[
                "title",
                "shorttitle",
                "overlay",
                "format",
                "precision",
                "scale",
                "pyramiding",
                "calc_on_order_fills",
                "calc_on_every_tick",
                "max_bars_back",
                "backtest_fill_limits_assumption",
                "default_qty_type",
                "default_qty_value",
                "initial_capital",
                "currency",
                "slippage",
                "commission_type",
                "commission_value",
                "process_orders_on_close",
                "close_entries_rule",
                "margin_long",
                "margin_short",
                "explicit_plot_zorder",
                "max_lines_count",
                "max_labels_count",
                "max_boxes_count",
                "calc_bars_count",
                "risk_free_rate",
                "use_bar_magnifier",
                "fill_orders_on_standard_ohlc",
                "max_polylines_count",
                "dynamic_requests",
                "behind_chart",
                "calc_on_every_history_tick",
            ],
            "library" => &["title", "overlay", "dynamic_requests"],
            _ => &[
                "title",
                "shorttitle",
                "overlay",
                "format",
                "precision",
                "scale",
                "max_bars_back",
                "timeframe",
                "timeframe_gaps",
                "explicit_plot_zorder",
                "max_lines_count",
                "max_labels_count",
                "max_boxes_count",
                "calc_bars_count",
                "max_polylines_count",
                "dynamic_requests",
                "behind_chart",
            ],
        };
        // `format` and `precision` are ignored elsewhere but read here.
        let mut named: Vec<Arg> = Vec::new();
        let mut fmt = None;
        let mut precision = None;
        for a in args {
            match a.name.as_deref() {
                Some("format") => fmt = Some(a.value.clone()),
                Some("precision") => precision = Some(a.value.clone()),
                _ => named.push(a.clone()),
            }
        }
        // v4's name for it.
        for a in &mut named {
            match a.name.as_deref() {
                Some("resolution") => a.name = Some("timeframe".into()),
                Some("resolution_gaps") => a.name = Some("timeframe_gaps".into()),
                _ => {}
            }
        }
        let b = bind(callee, params, &named, self.line)?;
        let has_title = params
            .iter()
            .position(|p| *p == "title")
            .is_some_and(|k| b[k].is_some());
        for (k, p) in params.iter().enumerate() {
            let Some(e) = b[k] else { continue };
            let e = self.expr(e)?;
            let Some(v) = self.const_or_default(&e) else {
                return Err(self.err(format!("{callee}()'s \"{p}\" must be a constant.")));
            };
            match *p {
                "title" => self.title = v.as_str().unwrap_or("").to_string(),
                "shorttitle" => self.short = v.as_str().unwrap_or("").to_string(),
                "overlay" => self.overlay = v.truthy(),
                "format" => {
                    fmt = Some(self.node(ExprKind::Str(v.as_str().unwrap_or("").to_string())))
                }
                "precision" => precision = Some(self.node(ExprKind::Int(v.i().unwrap_or(2)))),
                "max_lines_count" => self.limits[1] = v.i_or(50).clamp(1, 500) as usize,
                "max_bars_back" => {
                    self.dyn_hist = v.i_or(1).clamp(1, MAX_BARS_BACK as i64) as usize;
                    self.props
                        .insert(p.to_string(), serde_json::json!(self.dyn_hist));
                }
                "max_labels_count" => self.limits[0] = v.i_or(50).clamp(1, 500) as usize,
                "max_boxes_count" => self.limits[2] = v.i_or(50).clamp(1, 500) as usize,
                "max_polylines_count" => self.limits[5] = v.i_or(50).clamp(1, 100) as usize,
                "timeframe" => {
                    self.timeframe = v.as_str().filter(|t| !t.is_empty()).map(str::to_string)
                }
                "timeframe_gaps" => self.timeframe_gaps = v.truthy(),
                _ => {
                    let j = match &v {
                        V::Int(i) => serde_json::json!(i),
                        V::Float(f) => serde_json::json!(f),
                        V::Bool(b) => serde_json::json!(b),
                        V::Str(s) => serde_json::json!(s.as_ref()),
                        _ => continue,
                    };
                    self.props.insert(p.to_string(), j);
                }
            }
        }
        if let Some(f) = fmt {
            let e = self.expr(&f)?;
            if let Some(V::Str(s)) = self.const_or_default(&e) {
                self.format = match s.as_ref() {
                    "format.price" | "format.mintick" => Format::Price,
                    "format.volume" => Format::Volume,
                    "format.percent" => Format::Percent(2),
                    _ => self.format,
                };
            }
        }
        if let Some(p) = precision {
            let e = self.expr(&p)?;
            if let Some(v) = self.const_or_default(&e).and_then(|v| v.i()) {
                let precision = v.clamp(0, 16) as u8;
                self.format = match self.format {
                    Format::Volume => Format::Volume,
                    Format::Percent(_) => Format::Percent(precision),
                    _ => Format::Fixed(precision),
                };
            }
        }
        // `indicator("")` is valid Pine; only a missing title is an error.
        if self.title.is_empty() && !has_title {
            return Err(self.err(format!(
                "{callee}() needs a title, e.g. {callee}(\"My script\")."
            )));
        }
        if self.version >= 6 && callee == "study" {
            return Err(self.err("study() is from Pine v4; use indicator()."));
        }
        Ok(())
    }

    /// The palette of a colour expression: every colour constant in it.
    fn palette(&self, e: &E, out: &mut Vec<u32>) {
        match e {
            E::K(V::Color(c)) => {
                if !out.contains(c) {
                    out.push(*c);
                }
            }
            E::In(i) if self.inputs[*i as usize].conv == Conv::Color => {
                if let Some(c) = self.input_default(*i).color()
                    && !out.contains(&c)
                {
                    out.push(c);
                }
            }
            E::Tern(_, a, b) => {
                self.palette(a, out);
                self.palette(b, out);
            }
            E::If(bs, o) => {
                for (_, b) in bs {
                    if let Some((_, S::Expr(x))) = b.last() {
                        self.palette(x, out);
                    }
                }
                if let Some(b) = o
                    && let Some((_, S::Expr(x))) = b.last()
                {
                    self.palette(x, out);
                }
            }
            E::Switch(_, cs) => {
                for (_, b) in cs {
                    if let Some((_, S::Expr(x))) = b.last() {
                        self.palette(x, out);
                    }
                }
            }
            E::L(s) | E::G(s) => {
                let uid = if matches!(e, E::G(_)) { 0 } else { self.uid() };
                if let Some(k) = self.known.get(&(uid, *s)) {
                    self.palette(k, out);
                }
                for c in self.palettes.get(&(uid, *s)).into_iter().flatten() {
                    if !out.contains(c) {
                        out.push(*c);
                    }
                }
            }
            _ => {}
        }
    }

    /// Compiles the colour argument `e` into its per-bar colour (when it changes) and its
    /// palette, using `default` when there's none.
    fn color_arg(&mut self, e: Option<&Expr>, default: u32) -> R<(Option<E>, Vec<u32>)> {
        match e {
            None => Ok((None, vec![default])),
            Some(e) => {
                let c = self.expr(e)?;
                let mut pal = Vec::new();
                self.palette(&c, &mut pal);
                if let E::K(V::Na) = c {
                    // Invisible.
                    return Ok((Some(c), vec![0]));
                }
                if pal.is_empty() {
                    pal.push(default);
                }
                // A constant colour needs no per-bar work.
                let dynamic = !matches!(c, E::K(_));
                Ok((dynamic.then_some(c), pal))
            }
        }
    }

    /// Returns the string `e`, if it's given and constant.
    fn const_str(&mut self, e: Option<&Expr>) -> R<Option<String>> {
        match e {
            None => Ok(None),
            Some(e) => {
                let e = self.expr(e)?;
                Ok(self
                    .const_or_default(&e)
                    .and_then(|v| v.as_str().map(|s| s.to_string())))
            }
        }
    }

    /// `max_bars_back(var, num)`: reserves `num` bars of history for the
    /// variable or bar field `var`. Does nothing at run time.
    fn max_bars_back(&mut self, args: &[Arg]) -> R<E> {
        let b = bind("max_bars_back", &["var", "num"], args, self.line)?;
        let (Some(var), Some(num)) = (b[0], b[1]) else {
            return Err(self.err("max_bars_back() needs a variable and a number of bars."));
        };
        let Some(n) = self.const_num(Some(num))? else {
            return Err(self.err("max_bars_back()'s \"num\" must be a constant."));
        };
        if !(0.0..=MAX_BARS_BACK as f64).contains(&n) {
            return Err(self.err(format!(
                "max_bars_back() can reserve 0 to {MAX_BARS_BACK} bars."
            )));
        }
        let n = n as usize;
        let ExprKind::Name(name) = &var.kind else {
            return Err(self.err("max_bars_back()'s first argument must be a variable."));
        };
        match self.lookup_at(name.as_str()) {
            Some((Bind::Slot { depth, slot }, _)) => self.need_hist(depth, slot, n),
            _ if Field::by_name(name.as_str()).is_some() => self.need_bar_hist(n),
            _ => return Err(self.err(format!("Unknown variable \"{name}\" in max_bars_back()."))),
        }
        Ok(E::K(V::Na))
    }

    /// Returns the number `e`, if it's given, constant and not `na`.
    fn const_num(&mut self, e: Option<&Expr>) -> R<Option<f64>> {
        match e {
            None => Ok(None),
            Some(e) => {
                let e = self.expr(e)?;
                Ok(self
                    .const_or_default(&e)
                    .map(|v| v.f())
                    .filter(|f| !f.is_nan()))
            }
        }
    }

    /// Returns the plot title `t`, or `Plot` when it's missing or empty.
    fn plot_title(&self, t: Option<String>) -> String {
        t.filter(|s| !s.is_empty()).unwrap_or_else(|| "Plot".into())
    }

    /// Compiles `source`, if given, into a rule that sets a plot option through `apply` from
    /// the input values.
    fn plot_input(
        &mut self,
        source: Option<&Expr>,
        apply: impl Fn(&mut PlotSpec, V) + Send + Sync + std::panic::RefUnwindSafe + 'static,
    ) -> R<Option<PlotInput>> {
        let Some(source) = source else {
            return Ok(None);
        };
        let expr = self.expr(source)?;
        Ok(self.plot_input_expr(&expr, apply))
    }

    /// Returns a rule that sets a plot option through `apply` from the value of `expr`.
    fn plot_input_expr(
        &self,
        expr: &E,
        apply: impl Fn(&mut PlotSpec, V) + Send + Sync + std::panic::RefUnwindSafe + 'static,
    ) -> Option<PlotInput> {
        let evaluate = self.input_expression(expr)?;
        Some(PlotInput::new(move |inputs, spec| {
            if let Some(value) = evaluate(inputs) {
                apply(spec, value);
            }
        }))
    }

    /// Returns a function that evaluates `expr` from input values, when it depends on them.
    fn input_expression(
        &self,
        expr: &E,
    ) -> Option<impl Fn(&Inputs) -> Option<V> + Send + Sync + std::panic::RefUnwindSafe + use<>>
    {
        let fixed = self
            .resolve(expr)
            .filter(|_| self.const_value(expr).is_none())?;
        let definitions: Vec<_> = self
            .inputs
            .iter()
            .map(|d| (d.spec.id.clone(), d.conv, d.spec.default.clone()))
            .collect();
        let env = self.env.clone();
        let version = self.version;
        Some(move |inputs: &Inputs| {
            let input = |i: u16| {
                let (id, conv, default) = &definitions[i as usize];
                conv.read(id, default, &env, inputs)
            };
            eval_fixed(&fixed, &input, &|_| None, &env, version)
        })
    }

    /// Compiles a plot's offset `source` into its default and, when it depends on inputs, a
    /// rule.
    fn plot_offset(&mut self, source: Option<&Expr>) -> R<(Offset, Option<PlotInput>)> {
        let Some(source) = source else {
            return Ok((Offset::Fixed(0), None));
        };
        let dropped = std::mem::take(&mut self.dropped_series);
        let expr = self.expr(source)?;
        let series = std::mem::replace(&mut self.dropped_series, dropped);
        let error =
            || self.err("A plot's offset must be a fixed expression of constants and inputs.");
        let fixed = self
            .resolve(&expr)
            .filter(|e| !series && !has_source(e))
            .ok_or_else(error)?;
        let offset = Offset::Fixed(
            self.eval_default(&fixed)
                .and_then(|v| v.i())
                .ok_or_else(error)?,
        );
        let input = self.plot_input_expr(&fixed, |plot, value| {
            if let Some(offset) = value.i() {
                plot.offset = Offset::Fixed(offset);
            }
        });
        Ok((offset, input))
    }

    /// Compiles the shared plot options in `bound` from index `first` (`formatted` when the
    /// call takes `format` and `precision`).
    fn plot_options(
        &mut self,
        bound: &[Option<&Expr>],
        first: usize,
        formatted: bool,
    ) -> R<PlotOptions> {
        let editable = self
            .const_num(bound[first])?
            .is_none_or(|value| value != 0.0);
        let show_last = bound[first + 1]
            .map(|e| self.expr(e))
            .transpose()?
            .and_then(|e| self.offset_of(&e).ok());
        let display = match bound[first + 2] {
            Some(e) => {
                let e = self.expr(e)?;
                match self.eval_default(&e) {
                    Some(V::Display(mask)) => mask,
                    _ => Display::ALL,
                }
            }
            None => Display::ALL,
        };
        let (format, precision, overlay) = if formatted {
            let format = plot_format(self.const_str(bound[first + 3])?.as_deref());
            (
                format,
                self.const_num(bound[first + 4])?
                    .map(|v| v.clamp(0.0, 16.0) as u8),
                first + 5,
            )
        } else {
            (None, None, first + 3)
        };
        let mut inputs = Vec::new();
        inputs.extend(self.plot_input(bound[first], |p, v| {
            p.options.as_mut().unwrap().editable = v.truthy()
        })?);
        inputs.extend(self.plot_input(bound[first + 1], |p, v| {
            if let Some(count) = v.i() {
                p.options.as_mut().unwrap().show_last = Some(Offset::Fixed(count));
            }
        })?);
        inputs.extend(self.plot_input(bound[first + 2], |p, v| {
            if let V::Display(mask) = v {
                p.options.as_mut().unwrap().display = mask;
            }
        })?);
        if formatted {
            inputs.extend(self.plot_input(bound[first + 3], |p, v| {
                p.options.as_mut().unwrap().format = plot_format(v.as_str());
            })?);
            inputs.extend(self.plot_input(bound[first + 4], |p, v| {
                p.options.as_mut().unwrap().precision = v.i().map(|v| v.clamp(0, 16) as u8);
            })?);
        }
        Ok(PlotOptions {
            inputs,
            editable,
            show_last,
            display,
            format,
            precision,
            force_overlay: self.const_num(bound[overlay])?.is_some_and(|v| v != 0.0),
            trackprice: false,
            join: false,
            linestyle: LineStyle::Solid,
            arrow: None,
            character: None,
            auxiliary_colors: false,
        })
    }

    /// An omitted auxiliary colour is left to the renderer's default.
    fn auxiliary_color(&mut self, e: Option<&Expr>) -> R<Option<E>> {
        e.map(|e| self.expr(e)).transpose()
    }

    /// Compiles a `plot` call with `args`.
    fn plot(&mut self, args: &[Arg]) -> R<S> {
        let b = bind(
            "plot",
            &[
                "series",
                "title",
                "color",
                "linewidth",
                "style",
                "trackprice",
                "histbase",
                "offset",
                "join",
                "editable",
                "show_last",
                "display",
                "format",
                "precision",
                "force_overlay",
                "linestyle",
                "transp",
            ],
            args,
            self.line,
        )?;
        let Some(series) = b[0] else {
            return Err(self.err("plot() needs a series to plot."));
        };
        let val = self.expr(series)?;
        let title = self.const_str(b[1])?;
        let (mut color, mut palette) = self.color_arg(b[2], crate::color::DEFAULT_BLUE)?;
        if let Some(t) = b[16] {
            // v4's transp argument.
            let t = self.expr(t)?;
            if let Some(tv) = self.const_or_default(&t) {
                palette = palette
                    .iter()
                    .map(|c| value::with_transp(*c, tv.f()))
                    .collect();
            }
            if let Some(c) = color.take() {
                let f = natives::lookup("color.new").expect("color.new");
                color = Some(self.nat(f, vec![c, t]));
            }
        }
        let width = self.const_num(b[3])?.unwrap_or(1.0).clamp(1.0, 10.0) as u8;
        let style = plot_style(self.const_str(b[4])?.as_deref());
        let base = self.const_num(b[6])?.unwrap_or(0.0);
        let (offset, offset_input) = self.plot_offset(b[7])?;
        let mut options = self.plot_options(&b, 9, true)?;
        options.inputs.extend(offset_input);
        options.inputs.extend(self.plot_input(b[3], |p, v| {
            p.width = v.f_or(1.0).clamp(1.0, 10.0) as u8;
        })?);
        options
            .inputs
            .extend(self.plot_input(b[4], |p, v| p.style = plot_style(v.as_str()))?);
        options.trackprice = self.const_num(b[5])?.is_some_and(|v| v != 0.0);
        options.join = self.const_num(b[8])?.is_some_and(|v| v != 0.0);
        options.linestyle = plot_linestyle(self.const_str(b[15])?.as_deref());
        options.inputs.extend(self.plot_input(b[5], |p, v| {
            p.options.as_mut().unwrap().trackprice = v.truthy()
        })?);
        options
            .inputs
            .extend(self.plot_input(b[6], |p, v| p.base = v.f())?);
        options
            .inputs
            .extend(self.plot_input(b[8], |p, v| p.options.as_mut().unwrap().join = v.truthy())?);
        options.inputs.extend(self.plot_input(b[15], |p, v| {
            p.options.as_mut().unwrap().linestyle = plot_linestyle(v.as_str())
        })?);
        self.plots.push(PlotDef {
            title: self.plot_title(title),
            style,
            palette,
            width,
            offset,
            visible: options.display.contains(Display::PANE),
            base,
            shape: None,
            options,
        });
        Ok(S::Plot {
            i: (self.plots.len() - 1) as u16,
            val,
            color,
            text_color: None,
        })
    }

    /// Whether `display =` keeps an output off the chart (it may still be
    /// for the data window or an alert).
    fn display_none(&mut self, args: &[Arg]) -> R<bool> {
        for a in args {
            if a.name.as_deref() == Some("display") {
                return Ok(!self.on_chart(&a.value)?);
            }
        }
        Ok(false)
    }

    /// Returns whether the `display` argument `e` includes the chart pane.
    fn on_chart(&mut self, e: &Expr) -> R<bool> {
        Ok(match &e.kind {
            // display.pane + display.data_window
            ExprKind::Binary("+", a, b) => self.on_chart(a)? || self.on_chart(b)?,
            // display.all - display.status_line
            ExprKind::Binary("-", a, b) => self.on_chart(a)? && !self.on_chart(b)?,
            ExprKind::Ternary(c, a, b) => {
                let c = self.expr(c)?;
                match self.eval_default(&c) {
                    Some(v) if !v.truthy() => self.on_chart(b)?,
                    _ => self.on_chart(a)?,
                }
            }
            _ => {
                let e = self.expr(e)?;
                match self.eval_default(&e) {
                    Some(V::Display(mask)) => mask.contains(Display::PANE),
                    Some(V::Str(s)) => matches!(s.as_ref(), "display.all" | "display.pane"),
                    _ => true,
                }
            }
        })
    }

    /// Returns the shape size, in pixels, that the constant `s` names.
    fn shape_size(s: Option<&str>) -> f32 {
        match s {
            Some("size.tiny") => 6.0,
            Some("size.small") => 9.0,
            Some("size.normal") => 13.0,
            Some("size.large") => 19.0,
            Some("size.huge") => 26.0,
            _ => 8.0,
        }
    }

    /// Compiles a `plotshape` or `plotchar` call (`callee`) with `args`.
    fn plotshape(&mut self, callee: &str, args: &[Arg]) -> R<S> {
        let shape = callee == "plotshape";
        let params: &[&str] = if shape {
            &[
                "series",
                "title",
                "style",
                "location",
                "color",
                "offset",
                "text",
                "textcolor",
                "editable",
                "size",
                "show_last",
                "display",
                "format",
                "precision",
                "force_overlay",
                "transp",
            ]
        } else {
            &[
                "series",
                "title",
                "char",
                "location",
                "color",
                "offset",
                "text",
                "textcolor",
                "editable",
                "size",
                "show_last",
                "display",
                "format",
                "precision",
                "force_overlay",
                "transp",
            ]
        };
        let b = bind(callee, params, args, self.line)?;
        let Some(series) = b[0] else {
            return Err(self.err(format!("{callee}() needs a series.")));
        };
        let val = self.expr(series)?;
        let title = self.const_str(b[1])?;
        let style = self.const_str(b[2])?;
        let (kind, ch) = if shape {
            (shape_kind(style.as_deref()), String::new())
        } else {
            (ShapeKind::Char, style.unwrap_or_else(|| "★".into()))
        };
        let location = shape_location(self.const_str(b[3])?.as_deref());
        let (mut color, mut palette) = self.color_arg(b[4], crate::color::DEFAULT_BLUE)?;
        if let Some(t) = b[15] {
            let t = self.expr(t)?;
            if let Some(tv) = self.const_or_default(&t) {
                palette = palette
                    .iter()
                    .map(|c| value::with_transp(*c, tv.f()))
                    .collect();
            }
            if let Some(c) = color.take() {
                let f = natives::lookup("color.new").expect("color.new");
                color = Some(self.nat(f, vec![c, t]));
            }
        }
        let (offset, offset_input) = self.plot_offset(b[5])?;
        let text = self.const_str(b[6])?.unwrap_or_default();
        let size = Self::shape_size(self.const_str(b[9])?.as_deref());
        let common = [b[8], b[10], b[11], b[12], b[13], b[14]];
        let mut options = self.plot_options(&common, 0, true)?;
        options.inputs.extend(offset_input);
        options.character = (!shape).then(|| Arc::from(ch));
        if shape {
            options.inputs.extend(self.plot_input(b[2], |p, v| {
                p.shape.as_mut().unwrap().kind = shape_kind(v.as_str());
            })?);
        } else {
            options.inputs.extend(self.plot_input(b[2], |p, v| {
                p.options.as_mut().unwrap().character = Some(Arc::from(v.as_str().unwrap_or("★")));
            })?);
        }
        options.inputs.extend(self.plot_input(b[3], |p, v| {
            p.shape.as_mut().unwrap().location = shape_location(v.as_str());
        })?);
        let text_color = self.auxiliary_color(b[7])?;
        options.auxiliary_colors = text_color.is_some();
        self.plots.push(PlotDef {
            title: self.plot_title(title),
            style: PlotStyle::Shape,
            palette,
            width: 1,
            offset,
            visible: options.display.contains(Display::PANE),
            base: 0.0,
            shape: Some((kind, location, text, size)),
            options,
        });
        Ok(S::Plot {
            i: (self.plots.len() - 1) as u16,
            val,
            color,
            text_color,
        })
    }

    /// Compiles a `plotarrow` call with `args`.
    fn plotarrow(&mut self, args: &[Arg]) -> R<S> {
        let b = bind(
            "plotarrow",
            &[
                "series",
                "title",
                "colorup",
                "colordown",
                "offset",
                "minheight",
                "maxheight",
                "editable",
                "show_last",
                "display",
                "format",
                "precision",
                "force_overlay",
            ],
            args,
            self.line,
        )?;
        let Some(series) = b[0] else {
            return Err(self.err("plotarrow() needs a series."));
        };
        let val = self.expr(series)?;
        let title = self.const_str(b[1])?;
        let title = self.plot_title(title);
        let (up_color, up) = self.color_arg(b[2], value::opaque(0x4CAF50))?;
        let (down_color, down) = self.color_arg(b[3], value::opaque(0xFF5252))?;
        let (offset, offset_input) = self.plot_offset(b[4])?;
        let mut options = self.plot_options(&b, 7, true)?;
        options.inputs.extend(offset_input);
        options.inputs.extend(self.plot_input(b[5], |p, v| {
            if let Some(arrow) = &mut p.options.as_mut().unwrap().arrow {
                arrow.min = v.f().max(0.0) as f32;
            }
        })?);
        options.inputs.extend(self.plot_input(b[6], |p, v| {
            if let Some(arrow) = &mut p.options.as_mut().unwrap().arrow {
                arrow.max = v.f().max(0.0) as f32;
            }
        })?);
        let min = self.const_num(b[5])?.unwrap_or(5.0).max(0.0) as f32;
        let max = self.const_num(b[6])?.unwrap_or(100.0).max(min as f64) as f32;
        for (suffix, kind, loc, pal) in [
            ("up", ShapeKind::ArrowUp, Location::BelowBar, up),
            ("down", ShapeKind::ArrowDown, Location::AboveBar, down),
        ] {
            let mut options = options.clone();
            options.arrow = Some(ArrowSize {
                min,
                max,
                up: kind == ShapeKind::ArrowUp,
            });
            self.plots.push(PlotDef {
                title: format!("{title} {suffix}"),
                style: PlotStyle::Shape,
                palette: pal,
                width: 1,
                offset: offset.clone(),
                visible: options.display.contains(Display::PANE),
                base: 0.0,
                shape: Some((kind, loc, String::new(), 13.0)),
                options,
            });
        }
        Ok(S::Arrow {
            i: (self.plots.len() - 2) as u16,
            val,
            up: up_color,
            down: down_color,
        })
    }

    /// `bgcolor` and `barcolor`, as TradingView keeps them: a plot of its
    /// own with a title, a colour in the Style tab, `editable`,
    /// `show_last`, `display`, `offset` and (for `bgcolor`) `force_overlay`.
    fn color_plot(&mut self, callee: &str, args: &[Arg]) -> R<S> {
        let b = bind(
            callee,
            &[
                "color",
                "offset",
                "editable",
                "show_last",
                "title",
                "display",
                "force_overlay",
                "transp",
            ],
            args,
            self.line,
        )?;
        if b[0].is_none() {
            return Err(self.err(format!("{callee}() needs a colour.")));
        }
        let (color, mut palette) = self.color_arg(b[0], 0)?;
        let mut color = color.unwrap_or_else(|| E::K(V::Color(palette[0])));
        if let Some(t) = b[7] {
            // v4's transp argument.
            let t = self.expr(t)?;
            if let Some(tv) = self.const_or_default(&t) {
                palette = palette
                    .iter()
                    .map(|c| value::with_transp(*c, tv.f()))
                    .collect();
            }
            let f = natives::lookup("color.new").expect("color.new");
            color = self.nat(f, vec![color, t]);
        }
        let background = callee == "bgcolor";
        let (offset, offset_input) = self.plot_offset(b[1])?;
        let common = [b[2], b[3], b[5], if background { b[6] } else { None }];
        let mut options = self.plot_options(&common, 0, false)?;
        options.inputs.extend(offset_input);
        let title = self.const_str(b[4])?.unwrap_or_else(|| {
            if background {
                "Background"
            } else {
                "Bar color"
            }
            .into()
        });
        self.plots.push(PlotDef {
            title,
            style: if background {
                PlotStyle::Background
            } else {
                PlotStyle::BarColor
            },
            palette,
            width: 1,
            offset,
            visible: options.display.contains(Display::PANE),
            base: 0.0,
            shape: None,
            options,
        });
        Ok(S::ColorPlot {
            i: (self.plots.len() - 1) as u16,
            color,
        })
    }

    /// Compiles a `plotcandle` or `plotbar` call (`callee`) with `args`.
    fn plotcandle(&mut self, callee: &str, args: &[Arg]) -> R<S> {
        let b = bind(
            callee,
            if callee == "plotbar" {
                &[
                    "open",
                    "high",
                    "low",
                    "close",
                    "title",
                    "color",
                    "editable",
                    "show_last",
                    "display",
                    "format",
                    "precision",
                    "force_overlay",
                ]
            } else {
                &[
                    "open",
                    "high",
                    "low",
                    "close",
                    "title",
                    "color",
                    "wickcolor",
                    "editable",
                    "show_last",
                    "bordercolor",
                    "display",
                    "format",
                    "precision",
                    "force_overlay",
                ]
            },
            args,
            self.line,
        )?;
        let get = |k: usize, cx: &mut Cx| -> R<E> {
            match b[k] {
                Some(e) => cx.expr(e),
                None => Err(cx.err(format!("{callee}() needs open, high, low and close."))),
            }
        };
        let o = get(0, self)?;
        let h = get(1, self)?;
        let l = get(2, self)?;
        let c = get(3, self)?;
        let title = self.const_str(b[4])?;
        let title = self.plot_title(title);
        let (color, palette) = self.color_arg(b[5], crate::color::DEFAULT_BLUE)?;
        let style = if callee == "plotcandle" {
            PlotStyle::Candle
        } else {
            PlotStyle::OhlcBar
        };
        let candle = callee == "plotcandle";
        let mut common = if candle {
            let common = [b[7], b[8], b[10], b[11], b[12], b[13]];
            self.plot_options(&common, 0, true)?
        } else {
            self.plot_options(&b, 6, true)?
        };
        let wick = if candle {
            self.auxiliary_color(b[6])?
        } else {
            None
        };
        let border = if candle {
            self.auxiliary_color(b[9])?
        } else {
            None
        };
        common.auxiliary_colors = wick.is_some() || border.is_some();
        for (k, part) in ["", " high", " low", " close"].iter().enumerate() {
            let mut options = common.clone();
            options.auxiliary_colors &= k == 0;
            self.plots.push(PlotDef {
                title: format!("{title}{part}"),
                style: if k == 0 { style } else { PlotStyle::Hidden },
                palette: if k == 0 { palette.clone() } else { vec![0] },
                width: 1,
                offset: Offset::Fixed(0),
                visible: options.display.contains(Display::PANE),
                base: 0.0,
                shape: None,
                options,
            });
        }
        Ok(S::Candle {
            i: (self.plots.len() - 4) as u16,
            o,
            h,
            l,
            c,
            color,
            wick,
            border,
        })
    }

    /// Declares the horizontal line that the `hline` call's `args` describe.
    fn hline(&mut self, args: &[Arg]) -> R<()> {
        let b = bind(
            "hline",
            &[
                "price",
                "title",
                "color",
                "linestyle",
                "linewidth",
                "editable",
                "display",
            ],
            args,
            self.line,
        )?;
        let price_e = match b[0] {
            Some(e) => {
                let e = self.expr(e)?;
                self.resolve(&e)
            }
            None => None,
        };
        let price = price_e
            .as_ref()
            .and_then(|e| self.eval_default(e))
            .map(|v| v.f())
            .filter(|f| !f.is_nan())
            .ok_or_else(|| self.err("hline() needs a constant price (or an input)."))?;
        let color_e = match b[2] {
            Some(e) => {
                let e = self.expr(e)?;
                self.resolve(&e)
            }
            None => None,
        };
        self.levels.push((price_e.unwrap_or(E::K(V::Na)), color_e));
        let title = self.const_str(b[1])?.unwrap_or_else(|| "Price Line".into());
        let color = match b[2] {
            Some(e) => {
                let e = self.expr(e)?;
                self.const_or_default(&e)
                    .and_then(|v| v.color())
                    .unwrap_or(value::opaque(0x787B86))
            }
            None => value::opaque(0x787B86),
        };
        let style = match self.const_str(b[3])?.as_deref() {
            Some("hline.style_solid") => LineStyle::Solid,
            Some("hline.style_dotted") => LineStyle::Dotted,
            _ => LineStyle::Dashed,
        };
        let width = self.const_num(b[4])?.unwrap_or(1.0).clamp(1.0, 10.0) as u8;
        let visible = !self.display_none(args)?;
        let editable = self.const_num(b[5])?.is_none_or(|v| v != 0.0);
        self.hlines.push(HLineSpec {
            title: owned(title),
            value: price,
            color,
            style,
            width,
            visible,
            editable,
        });
        Ok(())
    }

    /// Compiles a `fill` call with `args`, between two plots or hlines.
    fn fill(&mut self, args: &[Arg]) -> R<Option<S>> {
        // The gradient form: two values and two colours.
        let named = |n: &str| args.iter().any(|a| a.name.as_deref() == Some(n));
        let plain = |k: usize| args.get(k).filter(|a| a.name.is_none());
        let gradient = named("top_color")
            || named("top_value")
            || (plain(4).is_some() && plain(5).is_some() && {
                // fill(p1, p2, 100, 70, color.red, color.blue)
                !matches!(plain(5).map(|a| &a.value.kind), Some(ExprKind::Bool(_)))
                    && plain(2).is_some_and(|a| self.infer(&a.value).is_none_or(|t| t != "color"))
            });
        let params: &[&str] = if gradient {
            &[
                "plot1",
                "plot2",
                "top_value",
                "bottom_value",
                "top_color",
                "bottom_color",
                "title",
                "display",
                "fillgaps",
                "editable",
            ]
        } else {
            &[
                "plot1",
                "plot2",
                "color",
                "title",
                "editable",
                "show_last",
                "fillgaps",
                "display",
                "transp",
            ]
        };
        let args: Vec<Arg> = args
            .iter()
            .map(|a| Arg {
                name: a.name.as_deref().map(|n| match n {
                    "hline1" => "plot1".to_string(),
                    "hline2" => "plot2".to_string(),
                    n => n.to_string(),
                }),
                value: a.value.clone(),
            })
            .collect();
        let b = bind("fill", params, &args, self.line)?;
        let mut before = Vec::new();
        let mut handle = |cx: &mut Cx, e: Option<&Expr>| -> R<Bind> {
            match e.map(|e| &e.kind) {
                Some(ExprKind::Name(n)) => match cx.lookup(n) {
                    Some(b @ (Bind::Plot(_) | Bind::HLine(_))) => Ok(b),
                    _ => Err(cx.err(format!("fill() takes plots or hlines; \"{n}\" isn't one."))),
                },
                Some(ExprKind::Call { callee, args }) if callee == "plot" || callee == "hline" => {
                    before.extend(cx.output_call(callee, args)?.flatten());
                    Ok(if callee == "plot" {
                        Bind::Plot((cx.plots.len() - 1) as u16)
                    } else {
                        Bind::HLine((cx.hlines.len() - 1) as u16)
                    })
                }
                _ => Err(cx.err("fill() takes two plots or two hlines, by name (p1 = plot(…)).")),
            }
        };
        let a = handle(self, b[0])?;
        let c = handle(self, b[1])?;
        let between = match (a, c) {
            (Bind::Plot(x), Bind::Plot(y)) => FillBetween::Plots(x as usize, y as usize),
            (Bind::HLine(x), Bind::HLine(y)) => FillBetween::HLines(x as usize, y as usize),
            _ => return Err(self.err("fill() needs two plots or two hlines, not one of each.")),
        };
        let default = value::with_transp(value::opaque(0x2196F3), 90.0);
        // A gradient's top and bottom values go into hidden plots, their
        // colours each bar's top and bottom colours.
        let mut gradient_plots = None;
        if gradient {
            let mut ends = [0; 2];
            for (k, (value, color)) in [(b[2], b[4]), (b[3], b[5])].into_iter().enumerate() {
                let Some(value) = value else {
                    return Err(self.err("A gradient fill needs top_value and bottom_value."));
                };
                let val = self.expr(value)?;
                let (color, palette) = self.color_arg(color, default)?;
                let mut options = self.plot_options(&[None; 4], 0, false)?;
                options.display = Display::NONE;
                self.plots.push(PlotDef {
                    title: if k == 0 {
                        "Gradient top"
                    } else {
                        "Gradient bottom"
                    }
                    .into(),
                    style: PlotStyle::Hidden,
                    palette,
                    width: 1,
                    offset: Offset::Fixed(0),
                    visible: false,
                    base: 0.0,
                    shape: None,
                    options,
                });
                ends[k] = self.plots.len() - 1;
                before.push(S::Plot {
                    i: ends[k] as u16,
                    val,
                    color,
                    text_color: None,
                });
            }
            gradient_plots = Some(ends);
        }
        let colour_arg = if gradient { None } else { b[2] };
        let (mut color, mut palette) = self.color_arg(colour_arg, default)?;
        if gradient {
            palette.clear();
        }
        if !gradient && let Some(t) = b[8] {
            let t = self.expr(t)?;
            if let Some(tv) = self.const_or_default(&t) {
                palette = palette
                    .iter()
                    .map(|c| value::with_transp(*c, tv.f()))
                    .collect();
            }
            if let Some(c) = color.take() {
                let f = natives::lookup("color.new").expect("color.new");
                color = Some(self.nat(f, vec![c, t]));
            }
        }
        let title = self
            .const_str(if gradient { b[6] } else { b[3] })?
            .unwrap_or_else(|| "Background".into());
        let display = b[7].map(|expr| self.expr(expr)).transpose()?;
        let visible = match display.as_ref().and_then(|expr| self.eval_default(expr)) {
            Some(V::Display(mask)) => mask.contains(Display::PANE),
            Some(V::Str(name)) => matches!(name.as_ref(), "display.all" | "display.pane"),
            _ => true,
        };
        let visibility = display
            .as_ref()
            .and_then(|expr| self.input_expression(expr))
            .map(|evaluate| {
                FillVisibility::new(move |inputs| match evaluate(inputs) {
                    Some(V::Display(mask)) => mask.contains(Display::PANE),
                    _ => visible,
                })
            });
        let (editable, show_last, fill_gaps) = if gradient {
            (b[9], None, b[8])
        } else {
            (b[4], b[5], b[6])
        };
        let editable = self.const_num(editable)?.is_none_or(|v| v != 0.0);
        let show_last = self.const_num(show_last)?.map(|v| v.max(0.0) as usize);
        let fill_gaps = self.const_num(fill_gaps)?.is_some_and(|v| v != 0.0);
        self.fills.push(FillDef {
            title,
            between,
            palette,
            visible,
            visibility,
            gradient: gradient_plots,
            fill_gaps,
            show_last,
            editable,
        });
        let i = (self.fills.len() - 1) as u16;
        before.extend(color.map(|color| S::FillColor { i, color }));
        Ok(match before.len() {
            0 | 1 => before.pop(),
            _ => Some(S::Many(before)),
        })
    }
}

impl Conv {
    /// Returns the value of input `id` from `inputs`, or its `default`, converted for the
    /// script (timestamps in `env`'s timezone).
    pub(crate) fn read(self, id: &str, default: &Value, env: &Env, inputs: &Inputs) -> V {
        let text = || match inputs.values.get(id).unwrap_or(default) {
            Value::Text(t) => t.clone(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => value::fmt_num(*f),
            Value::Bool(b) => b.to_string(),
        };
        match self {
            Conv::Int => V::Int(match inputs.values.get(id) {
                Some(_) => inputs.int(id),
                None => match default {
                    Value::Int(i) => *i,
                    _ => 0,
                },
            }),
            Conv::Float => V::Float(match inputs.values.get(id) {
                Some(_) => inputs.float(id),
                None => match default {
                    Value::Float(f) => *f,
                    Value::Int(i) => *i as f64,
                    _ => 0.0,
                },
            }),
            Conv::Bool => V::Bool(match inputs.values.get(id) {
                Some(_) => inputs.bool(id),
                None => matches!(default, Value::Bool(true)),
            }),
            Conv::Str | Conv::Source => V::str(text()),
            Conv::Time => natives::date_of_input(env, &text())
                .or_else(|| match default {
                    Value::Text(t) => natives::date_of_input(env, t),
                    _ => None,
                })
                .map_or(V::Na, V::Int),
            Conv::Color => V::Color(crate::run::parse_hex(&text()).unwrap_or(0)),
            Conv::IntChoice => {
                let text = text();
                V::Int(
                    text.parse::<i64>()
                        .or_else(|_| text.parse::<f64>().map(|n| n as i64))
                        .unwrap_or(0),
                )
            }
            Conv::FloatChoice => V::Float(text().parse().unwrap_or(0.0)),
            Conv::Enum(e) => V::Enum(e, text().into()),
        }
    }
}

/// Tests the compiler's helpers.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that `slug` turns input titles into ids.
    #[test]
    fn slugs() {
        assert_eq!(slug("RSI Length"), "rsi_length");
        assert_eq!(slug("  %K smoothing "), "k_smoothing");
        assert_eq!(slug("…"), "input");
    }

    /// Checks that `constant` knows colour, style and weekday constants.
    #[test]
    fn constants() {
        assert!(matches!(constant("color.red"), Some(V::Color(0xFF5252FF))));
        assert!(matches!(constant("plot.style_line"), Some(V::Str(_))));
        assert!(matches!(constant("dayofweek.monday"), Some(V::Int(2))));
        assert!(constant("foo.bar").is_none());
    }

    /// Checks that currencies are their codes, unknown ones aren't
    /// constants, and the session, adjustment and calculation-mode
    /// constants equal what the matching variables return.
    #[test]
    fn wave2_constants() {
        assert!(matches!(constant("currency.EUR"), Some(V::Str(s)) if &*s == "EUR"));
        assert!(matches!(constant("currency.NONE"), Some(V::Str(s)) if &*s == "NONE"));
        assert!(constant("currency.XYZ").is_none());
        assert!(matches!(constant("session.extended"), Some(V::Str(s)) if &*s == "extended"));
        assert!(matches!(constant("adjustment.splits"), Some(V::Str(s)) if &*s == "splits"));
        assert!(matches!(
            constant("runtime.calculation.mode.alert"),
            Some(V::Str(s)) if &*s == "alert"
        ));
        assert!(matches!(
            constant("display.pine_screener"),
            Some(V::Display(d)) if d == Display::PINE_SCREENER
        ));
    }
}
