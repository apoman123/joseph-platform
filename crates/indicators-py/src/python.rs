// SPDX-License-Identifier: AGPL-3.0-only
//! PyO3 glue of the `joseph_indicators` extension module.
//!
//! Bars arrive as a sequence of mappings or `(time_ms, open, high, low,
//! close[, volume])` tuples, or as a mapping of equal-length columns. Prices
//! accept anything `float()` accepts plus decimal strings; a missing volume
//! is `NaN`. Batch series keep `NaN` for missing values so they match
//! [`joseph_indicators::run_batch`] bit for bit; specs, steps and drawings
//! are plain dicts from [`crate::describe`].

use crate::convert::{self, Arg, BindingError};
use crate::describe;
use joseph_indicators::{Bar, Builtin, Context, IndicatorError as RustIndicatorError, Step, Study};
use pyo3::create_exception;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString};
use serde_json::Value as Json;
use std::sync::{Mutex, MutexGuard};

create_exception!(
    joseph_indicators,
    IndicatorError,
    PyValueError,
    "A request the Rust built-in indicators cannot accept."
);
create_exception!(
    joseph_indicators,
    UnknownIndicatorError,
    IndicatorError,
    "No built-in is registered under the ID."
);
create_exception!(
    joseph_indicators,
    UnknownInputError,
    IndicatorError,
    "The built-in declares no input with the ID."
);
create_exception!(
    joseph_indicators,
    InvalidInputError,
    IndicatorError,
    "An input value has the wrong type or is out of range."
);
create_exception!(
    joseph_indicators,
    InvalidBarError,
    IndicatorError,
    "An input bar is malformed."
);
create_exception!(
    joseph_indicators,
    InvalidTimeZoneError,
    IndicatorError,
    "The time zone does not parse."
);

/// Returns the Python exception matching `error`.
fn to_py_err(error: BindingError) -> PyErr {
    let message = error.to_string();
    match error {
        BindingError::Indicator(RustIndicatorError::UnknownIndicator(_)) => {
            UnknownIndicatorError::new_err(message)
        }
        BindingError::Indicator(RustIndicatorError::UnknownInput(_)) => {
            UnknownInputError::new_err(message)
        }
        BindingError::Indicator(RustIndicatorError::InvalidInput { .. }) => {
            InvalidInputError::new_err(message)
        }
        BindingError::Bar { .. } => InvalidBarError::new_err(message),
        BindingError::TimeZone { .. } => InvalidTimeZoneError::new_err(message),
    }
}

/// Returns the Python exception matching the indicator `error`.
fn indicator_err(error: RustIndicatorError) -> PyErr {
    to_py_err(BindingError::Indicator(error))
}

/// Returns `value` as Python objects: dicts, lists, strings and numbers.
fn to_py<'py>(py: Python<'py>, value: &Json) -> PyResult<Bound<'py, PyAny>> {
    Ok(match value {
        Json::Null => py.None().into_bound(py),
        Json::Bool(flag) => PyBool::new(py, *flag).to_owned().into_any(),
        Json::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(integer), _) => integer.into_pyobject(py)?.into_any(),
            (None, Some(float)) => float.into_pyobject(py)?.into_any(),
            (None, None) => py.None().into_bound(py),
        },
        Json::String(text) => PyString::new(py, text).into_any(),
        Json::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(to_py(py, item)?)?;
            }
            list.into_any()
        }
        Json::Object(entries) => {
            let dict = PyDict::new(py);
            for (key, item) in entries {
                dict.set_item(key, to_py(py, item)?)?;
            }
            dict.into_any()
        }
    })
}

/// Returns the Python `value` of input `id` as an untyped [`Arg`].
fn to_arg(id: &str, value: &Bound<'_, PyAny>) -> PyResult<Arg> {
    if value.is_instance_of::<PyBool>() {
        return Ok(Arg::Bool(value.extract()?));
    }
    if value.is_instance_of::<PyInt>() {
        return value.extract().map(Arg::Int).map_err(|_| {
            InvalidInputError::new_err(format!("input `{id}`: integer is out of range"))
        });
    }
    if value.is_instance_of::<PyFloat>() {
        return Ok(Arg::Float(value.extract()?));
    }
    if let Ok(text) = value.cast::<PyString>() {
        return Ok(Arg::Text(text.to_str()?.to_owned()));
    }
    if let Ok(integer) = value.extract::<i64>() {
        return Ok(Arg::Int(integer));
    }
    if let Ok(float) = value.extract::<f64>() {
        return Ok(Arg::Float(float));
    }
    Err(InvalidInputError::new_err(format!(
        "input `{id}`: expected a number, boolean or string, got {}",
        value.get_type().name()?
    )))
}

/// Returns the `(id, value)` pairs of the optional `params` mapping.
fn to_args(params: Option<&Bound<'_, PyAny>>) -> PyResult<Vec<(String, Arg)>> {
    let Some(params) = params else {
        return Ok(Vec::new());
    };
    if params.is_none() {
        return Ok(Vec::new());
    }
    let items = params.call_method0("items").map_err(|_| {
        InvalidInputError::new_err("params must be a mapping of input IDs to values")
    })?;
    let mut args = Vec::new();
    for item in items.try_iter()? {
        let (key, value): (Bound<'_, PyAny>, Bound<'_, PyAny>) = item?.extract()?;
        let id: String = key
            .extract()
            .map_err(|_| InvalidInputError::new_err("input IDs must be strings"))?;
        let arg = to_arg(&id, &value)?;
        args.push((id, arg));
    }
    Ok(args)
}

/// Returns `value` as a float, accepting decimal strings and `None` as `NaN`
/// when `optional`; `Err` holds the reason.
fn to_float(value: &Bound<'_, PyAny>, optional: bool) -> Result<f64, String> {
    if value.is_none() {
        return if optional {
            Ok(f64::NAN)
        } else {
            Err("is missing".into())
        };
    }
    if let Ok(text) = value.cast::<PyString>() {
        return text
            .to_str()
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .ok_or_else(|| "is not a number".into());
    }
    value.extract::<f64>().map_err(|_| "is not a number".into())
}

/// Returns `value` as epoch milliseconds, accepting integral floats.
fn to_time_ms(value: &Bound<'_, PyAny>) -> Result<i64, String> {
    if let Ok(integer) = value.extract::<i64>() {
        return Ok(integer);
    }
    match value.extract::<f64>() {
        // The guard keeps the float integral and inside the exactly
        // representable integer range, so the cast is lossless.
        Ok(float) if float.fract() == 0.0 && float.abs() < 9.0e15 => Ok(float as i64),
        _ => Err("`time_ms` must be integer epoch milliseconds".into()),
    }
}

/// Names of the bar fields in tuple order.
const FIELDS: [&str; 6] = ["time_ms", "open", "high", "low", "close", "volume"];

/// Returns the bar at position `index` read from the Python `item`.
fn to_bar(index: usize, item: &Bound<'_, PyAny>) -> Result<Bar, BindingError> {
    let fail = |reason: String| BindingError::Bar { index, reason };
    let fields: Vec<Option<Bound<'_, PyAny>>> =
        if item.is_instance_of::<PyDict>() || item.hasattr("keys").unwrap_or(false) {
            FIELDS
                .iter()
                .map(|field| item.get_item(*field).ok())
                .collect()
        } else if !item.is_instance_of::<PyString>()
            && let Ok(length) = item.len()
        {
            if !(5..=6).contains(&length) {
                return Err(fail(format!(
                    "a tuple bar needs 5 or 6 fields (time_ms, open, high, low, close[, volume]), \
                 got {length}"
                )));
            }
            (0..6)
                .map(|position| item.get_item(position).ok())
                .collect()
        } else {
            return Err(fail(
                "expected a mapping or a (time_ms, open, high, low, close[, volume]) tuple".into(),
            ));
        };
    let time_ms = match &fields[0] {
        Some(value) => to_time_ms(value).map_err(fail)?,
        None => return Err(fail("`time_ms` is missing".into())),
    };
    let mut prices = [0.0; 5];
    for (slot, position) in prices.iter_mut().zip(1..6) {
        let optional = position == 5;
        *slot = match &fields[position] {
            Some(value) => to_float(value, optional),
            None if optional => Ok(f64::NAN),
            None => Err("is missing".into()),
        }
        .map_err(|reason| fail(format!("`{}` {reason}", FIELDS[position])))?;
    }
    let [open, high, low, close, volume] = prices;
    Ok(Bar::new(time_ms, open, high, low, close, volume))
}

/// Returns the bars of a column mapping such as `{"time_ms": [...], ...}`.
fn to_bars_from_columns(columns: &Bound<'_, PyAny>) -> PyResult<Vec<Bar>> {
    let mut series: Vec<Option<Vec<Bound<'_, PyAny>>>> = Vec::with_capacity(FIELDS.len());
    for field in FIELDS {
        let column = match columns.get_item(field) {
            Ok(column) => Some(column.try_iter()?.collect::<PyResult<Vec<_>>>()?),
            Err(_) if field == "volume" => None,
            Err(_) => {
                return Err(InvalidBarError::new_err(format!(
                    "bar columns: `{field}` is missing"
                )));
            }
        };
        series.push(column);
    }
    let length = series[0].as_ref().map_or(0, Vec::len);
    if series.iter().flatten().any(|column| column.len() != length) {
        return Err(InvalidBarError::new_err(
            "bar columns: every column must have the same length",
        ));
    }
    (0..length)
        .map(|index| {
            let fail = |reason: String| to_py_err(BindingError::Bar { index, reason });
            let value = |position: usize| series[position].as_ref().map(|column| &column[index]);
            let time_ms = to_time_ms(value(0).expect("time_ms is required above")).map_err(fail)?;
            let mut prices = [f64::NAN; 5];
            for (slot, position) in prices.iter_mut().zip(1..6) {
                if let Some(cell) = value(position) {
                    *slot = to_float(cell, position == 5)
                        .map_err(|reason| fail(format!("`{}` {reason}", FIELDS[position])))?;
                }
            }
            let [open, high, low, close, volume] = prices;
            Ok(Bar::new(time_ms, open, high, low, close, volume))
        })
        .collect()
}

/// Returns the bars of the Python `bars`: rows or a column mapping.
fn to_bars(bars: &Bound<'_, PyAny>) -> PyResult<Vec<Bar>> {
    if bars.is_instance_of::<PyDict>() {
        return to_bars_from_columns(bars);
    }
    let mut converted = Vec::new();
    for (index, item) in bars.try_iter()?.enumerate() {
        converted.push(to_bar(index, &item?).map_err(to_py_err)?);
    }
    Ok(converted)
}

/// Returns the chart context of `interval_ms` and the named time zone.
fn to_context(interval_ms: i64, time_zone: &str, tzif: Option<&[u8]>) -> PyResult<Context> {
    Ok(Context {
        interval_ms,
        time_zone: convert::time_zone(time_zone, tzif).map_err(to_py_err)?,
    })
}

/// Returns the built-in `indicator_id` or raises `UnknownIndicatorError`.
fn builtin(indicator_id: &str) -> PyResult<&'static Builtin> {
    convert::builtin(indicator_id).map_err(indicator_err)
}

/// Returns a fresh study of `builtin` with `params` in `context`.
fn instantiate(
    builtin: &Builtin,
    params: Option<&Bound<'_, PyAny>>,
    context: &Context,
) -> PyResult<Box<dyn Study>> {
    let typed = convert::overrides(&builtin.spec, &to_args(params)?).map_err(indicator_err)?;
    builtin
        .instantiate(&convert::borrowed(&typed), context)
        .map_err(indicator_err)
}

/// Returns the IDs of every built-in, sorted by display name.
#[pyfunction]
fn ids() -> Vec<&'static str> {
    joseph_indicators::registry()
        .iter()
        .map(|builtin| builtin.spec.id)
        .collect()
}

/// Returns the spec of the built-in `indicator_id` as a dict.
#[pyfunction]
fn spec<'py>(py: Python<'py>, indicator_id: &str) -> PyResult<Bound<'py, PyAny>> {
    to_py(py, &describe::spec(&builtin(indicator_id)?.spec))
}

/// Returns the specs of every built-in, sorted by display name.
#[pyfunction]
fn specs<'py>(py: Python<'py>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    joseph_indicators::registry()
        .iter()
        .map(|builtin| to_py(py, &describe::spec(&builtin.spec)))
        .collect()
}

/// Returns every resolved input value and plot offset of `indicator_id`
/// with `params` applied, or raises the matching `IndicatorError`.
#[pyfunction]
#[pyo3(signature = (indicator_id, params = None))]
fn validate<'py>(
    py: Python<'py>,
    indicator_id: &str,
    params: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyAny>> {
    let builtin = builtin(indicator_id)?;
    let resolved = convert::validate(&builtin.spec, &to_args(params)?).map_err(indicator_err)?;
    to_py(py, &resolved)
}

/// Returns the color overrides in `colors` keyed by `key(index)`, leaving
/// out series without any override.
fn color_series<'py, K: IntoPyObject<'py>>(
    py: Python<'py>,
    colors: &[Vec<Option<joseph_indicators::Rgba>>],
    key: impl Fn(usize) -> K,
) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (index, series) in colors.iter().enumerate() {
        if series.iter().any(Option::is_some) {
            dict.set_item(key(index), to_py(py, &describe::colors(series))?)?;
        }
    }
    Ok(dict)
}

/// Evaluates `indicator_id` over `bars` and returns every plot's series.
///
/// The result is `{"plots": {plot_id: [float, ...]}, "colors": {plot_id:
/// [str | None, ...]}, "fill_colors": {fill_index: [...]}, "drawings":
/// [dict, ...]}`; missing values are `NaN` and only series with a color
/// override appear under `colors` and `fill_colors`.
#[pyfunction]
#[pyo3(signature = (indicator_id, bars, params = None, *, interval_ms = 0, time_zone = "UTC", tzif = None))]
fn run_batch<'py>(
    py: Python<'py>,
    indicator_id: &str,
    bars: &Bound<'py, PyAny>,
    params: Option<&Bound<'py, PyAny>>,
    interval_ms: i64,
    time_zone: &str,
    tzif: Option<Vec<u8>>,
) -> PyResult<Bound<'py, PyDict>> {
    let builtin = builtin(indicator_id)?;
    let typed = convert::overrides(&builtin.spec, &to_args(params)?).map_err(indicator_err)?;
    let context = to_context(interval_ms, time_zone, tzif.as_deref())?;
    let bars = to_bars(bars)?;
    let output = py
        .detach(|| {
            joseph_indicators::run_batch(builtin, &convert::borrowed(&typed), &context, &bars)
        })
        .map_err(indicator_err)?;
    let plot_ids: Vec<&str> = builtin.spec.plots.iter().map(|plot| plot.id).collect();
    let plots = PyDict::new(py);
    for (id, series) in plot_ids.iter().zip(&output.plots) {
        plots.set_item(id, PyList::new(py, series)?)?;
    }
    let result = PyDict::new(py);
    result.set_item("plots", plots)?;
    result.set_item(
        "colors",
        color_series(py, &output.colors, |index| plot_ids[index])?,
    )?;
    result.set_item(
        "fill_colors",
        color_series(py, &output.fill_colors, |index| index)?,
    )?;
    let drawings: Vec<Json> = output.drawings.iter().map(describe::drawing).collect();
    result.set_item("drawings", to_py(py, &Json::Array(drawings))?)?;
    Ok(result)
}

/// Locks `study`, turning a poisoned lock into a Python `RuntimeError`.
fn lock(study: &Mutex<Box<dyn Study>>) -> PyResult<MutexGuard<'_, Box<dyn Study>>> {
    study
        .lock()
        .map_err(|_| PyRuntimeError::new_err("indicator state was poisoned by a panic"))
}

/// Returns `step` of `builtin` as `{"values": {...}, "colors": {...},
/// "fill_colors": {...}}`, keeping `NaN` for missing values.
fn step_dict<'py>(py: Python<'py>, builtin: &Builtin, step: &Step) -> PyResult<Bound<'py, PyDict>> {
    let values = PyDict::new(py);
    let colors = PyDict::new(py);
    for (index, plot) in builtin.spec.plots.iter().enumerate() {
        values.set_item(plot.id, step.values.get(index).copied().unwrap_or(f64::NAN))?;
        if let Some(Some(color)) = step.colors.get(index) {
            colors.set_item(plot.id, describe::hex(*color))?;
        }
    }
    let fill_colors = PyDict::new(py);
    for (index, color) in step.fill_colors.iter().enumerate() {
        if let Some(color) = color {
            fill_colors.set_item(index, describe::hex(*color))?;
        }
    }
    let result = PyDict::new(py);
    result.set_item("values", values)?;
    result.set_item("colors", colors)?;
    result.set_item("fill_colors", fill_colors)?;
    Ok(result)
}

/// Bar-by-bar state of one built-in, fed closed bars in time order.
///
/// To evaluate a still-forming bar, take a `checkpoint()` after the last
/// closed bar, then `restore()` it before each update of the forming bar, so
/// provisional values never leak into closed state.
#[pyclass(module = "joseph_indicators", name = "Stream", frozen)]
struct Stream {
    /// The built-in this stream evaluates.
    builtin: &'static Builtin,
    /// Current study state.
    study: Mutex<Box<dyn Study>>,
}

/// A frozen copy of a stream's state, restorable any number of times.
#[pyclass(module = "joseph_indicators", name = "Checkpoint", frozen)]
struct Checkpoint {
    /// ID of the built-in whose state this is.
    indicator_id: &'static str,
    /// The saved state.
    study: Mutex<Box<dyn Study>>,
}

#[pymethods]
impl Stream {
    /// Returns a fresh stream of `indicator_id` with `params` applied.
    #[new]
    #[pyo3(signature = (indicator_id, params = None, *, interval_ms = 0, time_zone = "UTC", tzif = None))]
    fn new(
        indicator_id: &str,
        params: Option<&Bound<'_, PyAny>>,
        interval_ms: i64,
        time_zone: &str,
        tzif: Option<Vec<u8>>,
    ) -> PyResult<Self> {
        let builtin = builtin(indicator_id)?;
        let context = to_context(interval_ms, time_zone, tzif.as_deref())?;
        Ok(Self {
            builtin,
            study: Mutex::new(instantiate(builtin, params, &context)?),
        })
    }

    /// Returns the ID of the built-in this stream evaluates.
    #[getter]
    fn id(&self) -> &'static str {
        self.builtin.spec.id
    }

    /// Returns the plot IDs in output order.
    #[getter]
    fn plot_ids(&self) -> Vec<&'static str> {
        self.builtin.spec.plots.iter().map(|plot| plot.id).collect()
    }

    /// Consumes the next `bar` and returns its step dict.
    fn update<'py>(
        &self,
        py: Python<'py>,
        bar: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let bar = to_bar(0, bar).map_err(to_py_err)?;
        let step = lock(&self.study)?.update(&bar);
        step_dict(py, self.builtin, &step)
    }

    /// Returns an independent copy of the current state.
    fn checkpoint(&self) -> PyResult<Checkpoint> {
        Ok(Checkpoint {
            indicator_id: self.builtin.spec.id,
            study: Mutex::new(lock(&self.study)?.checkpoint()),
        })
    }

    /// Replaces the current state with a copy of `checkpoint`.
    fn restore(&self, checkpoint: &Checkpoint) -> PyResult<()> {
        if checkpoint.indicator_id != self.builtin.spec.id {
            return Err(PyValueError::new_err(format!(
                "checkpoint of `{}` cannot restore a `{}` stream",
                checkpoint.indicator_id, self.builtin.spec.id
            )));
        }
        let saved = lock(&checkpoint.study)?.checkpoint();
        *lock(&self.study)? = saved;
        Ok(())
    }

    /// Returns the objects to draw after the latest update.
    fn drawings<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let drawings: Vec<Json> = lock(&self.study)?
            .drawings()
            .iter()
            .map(describe::drawing)
            .collect();
        to_py(py, &Json::Array(drawings))
    }

    /// Returns a short description naming the built-in.
    fn __repr__(&self) -> String {
        format!("Stream({:?})", self.builtin.spec.id)
    }
}

#[pymethods]
impl Checkpoint {
    /// Returns the ID of the built-in whose state this is.
    #[getter]
    fn id(&self) -> &'static str {
        self.indicator_id
    }

    /// Returns a short description naming the built-in.
    fn __repr__(&self) -> String {
        format!("Checkpoint({:?})", self.indicator_id)
    }
}

/// Registers the functions, classes and exceptions of `joseph_indicators`.
#[pymodule]
#[pyo3(name = "joseph_indicators")]
fn joseph_indicators_module(module: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = module.py();
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add_function(wrap_pyfunction!(ids, module)?)?;
    module.add_function(wrap_pyfunction!(spec, module)?)?;
    module.add_function(wrap_pyfunction!(specs, module)?)?;
    module.add_function(wrap_pyfunction!(validate, module)?)?;
    module.add_function(wrap_pyfunction!(run_batch, module)?)?;
    module.add_class::<Stream>()?;
    module.add_class::<Checkpoint>()?;
    module.add("IndicatorError", py.get_type::<IndicatorError>())?;
    module.add(
        "UnknownIndicatorError",
        py.get_type::<UnknownIndicatorError>(),
    )?;
    module.add("UnknownInputError", py.get_type::<UnknownInputError>())?;
    module.add("InvalidInputError", py.get_type::<InvalidInputError>())?;
    module.add("InvalidBarError", py.get_type::<InvalidBarError>())?;
    module.add(
        "InvalidTimeZoneError",
        py.get_type::<InvalidTimeZoneError>(),
    )?;
    Ok(())
}
