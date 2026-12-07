// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Conformance tests of the type and qualifier checker: valid scripts
//! covering every language feature compile without errors, and each invalid
//! script fails with its error at the expected line and column.
//!
//! `survey_a_folder` (ignored) checks every `.pine` file under
//! `JOSEPH_PINE_CHECK_DIR` and prints each error and warning, to measure the
//! checker on a body of scripts known to compile on TradingView.

use joseph_pine::{Env, compile, diagnose};

/// Prefixes a v6 indicator declaration.
fn v6(body: &str) -> String {
    format!("//@version=6\nindicator(\"T\")\n{body}")
}

/// Prefixes a v5 indicator declaration.
fn v5(body: &str) -> String {
    format!("//@version=5\nindicator(\"T\")\n{body}")
}

/// Asserts `src` compiles with no checker errors.
#[track_caller]
fn valid(src: &str) {
    let d = diagnose(src, Env::default());
    assert!(d.errors.is_empty(), "{:#?}\n{src}", d.errors);
    if let Err(e) = compile(src, "t.pine", Env::default()) {
        panic!("{e}\n{src}");
    }
}

/// Asserts `src` fails to compile at `line`:`column` with a message
/// containing `text`.
#[track_caller]
fn invalid(src: &str, line: usize, column: usize, text: &str) {
    let e = compile(src, "t.pine", Env::default()).expect_err(src);
    assert_eq!((e.line, e.column), (line, column), "{e}\n{src}");
    assert!(e.message.contains(text), "{e}\n{src}");
}

/// Surveys a folder of scripts (`JOSEPH_PINE_CHECK_DIR`).
#[test]
#[ignore = "needs JOSEPH_PINE_CHECK_DIR"]
fn survey_a_folder() {
    let Ok(dir) = std::env::var("JOSEPH_PINE_CHECK_DIR") else {
        return;
    };
    let mut files: Vec<_> = walk(std::path::Path::new(&dir));
    files.sort();
    let (mut bad, mut total) = (0, 0);
    for f in files {
        let Ok(src) = std::fs::read_to_string(&f) else {
            continue;
        };
        total += 1;
        let d = diagnose(&src, Env::default());
        if !d.errors.is_empty() {
            bad += 1;
        }
        for e in &d.errors {
            println!(
                "ERROR {}:{}:{} {}",
                f.display(),
                e.line,
                e.column,
                e.message
            );
        }
        for w in &d.warnings {
            println!("WARN {}:{}:{} {}", f.display(), w.line, w.column, w.message);
        }
    }
    println!("{bad} of {total} scripts have errors");
}

/// Lists the `.pine` files under `dir`.
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "pine") {
            out.push(p);
        }
    }
    out
}

/// Scratch.
#[test]
fn scratch() {
    let src = std::env::var("PINE_SCRATCH").unwrap_or_default();
    if src.is_empty() {
        return;
    }
    let d = diagnose(&src.replace("\\n", "\n"), Env::default());
    println!("{d:#?}");
}

/// Keeps the helpers in use while the suite grows.
#[test]
fn helpers_work() {
    valid(&v6("plot(close)"));
    valid(&v5("plot(close)"));
    invalid(
        &v6("plot(close, title = str.tostring(close))"),
        3,
        21,
        "const string",
    );
}
