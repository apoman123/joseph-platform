// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Matching a call's arguments to its parameters. One set of rules for every
//! call: the compiler's (functions, built-ins, constructors) and a method's,
//! whose parameters are only known once the receiver picks it at run time.
//!
//! Ported from OpenTern `crates/pine/src/args.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: Unchanged apart from
//! documentation.

/// Positional arguments fill the parameters in order, named ones go to their
/// own. Too many arguments, a name there's no parameter for, or a parameter
/// given twice is an error, as on TradingView. Arguments that only matter on
/// TradingView's servers (`IGNORED_ARGS`) are dropped.
pub(crate) fn bind<'n, T>(
    fname: &str,
    params: &[&str],
    args: impl IntoIterator<Item = (Option<&'n str>, T)>,
) -> Result<Vec<Option<T>>, String> {
    let mut out: Vec<Option<T>> = (0..params.len()).map(|_| None).collect();
    let mut pos = 0;
    for (name, v) in args {
        let k = match name {
            None => {
                pos += 1;
                if pos > params.len() {
                    return Err(format!("Too many arguments for {fname}()."));
                }
                pos - 1
            }
            Some(n) => match params.iter().position(|p| *p == n) {
                Some(k) => k,
                None if crate::compile::IGNORED_ARGS.contains(&n) => continue,
                None => return Err(format!("{fname}() has no argument called \"{n}\".")),
            },
        };
        if out[k].is_some() {
            return Err(format!("{fname}() has \"{}\" twice.", params[k]));
        }
        out[k] = Some(v);
    }
    Ok(out)
}

/// Tests argument binding.
#[cfg(test)]
mod tests {
    use super::bind;

    /// The parameter names the tests bind against.
    const P: &[&str] = &["a", "b", "c"];

    /// Returns the binding of `args` to the parameters `P` of a function `f`.
    fn run(args: &[(Option<&'static str>, i32)]) -> Result<Vec<Option<i32>>, String> {
        bind("f", P, args.iter().copied())
    }

    /// Checks that positional and named arguments fill their parameters and ignored ones drop.
    #[test]
    fn positional_then_named() {
        assert_eq!(
            run(&[(None, 1), (Some("c"), 3)]),
            Ok(vec![Some(1), None, Some(3)])
        );
        // A positional one after a named one takes the next free position.
        assert_eq!(
            run(&[(Some("c"), 3), (None, 1)]),
            Ok(vec![Some(1), None, Some(3)])
        );
        assert_eq!(
            run(&[(None, 1), (Some("editable"), 9)]),
            Ok(vec![Some(1), None, None])
        );
    }

    /// Checks that a repeated, unknown or extra argument is an error with its message.
    #[test]
    fn mistakes_are_errors() {
        let e = |a: &[(Option<&'static str>, i32)]| run(a).unwrap_err();
        assert_eq!(e(&[(None, 1), (Some("a"), 2)]), "f() has \"a\" twice.");
        assert_eq!(e(&[(Some("b"), 1), (Some("b"), 2)]), "f() has \"b\" twice.");
        assert_eq!(e(&[(Some("z"), 1)]), "f() has no argument called \"z\".");
        assert_eq!(
            e(&[(None, 1), (None, 2), (None, 3), (None, 4)]),
            "Too many arguments for f()."
        );
    }
}
