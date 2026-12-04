// SPDX-License-Identifier: AGPL-3.0-only
//! Test guest that misbehaves on request, to exercise the runner's limits.
//!
//! The `mode` input selects the behavior: `spin` loops forever, `hog`
//! allocates until memory runs out, `flood` plots the maximum number of
//! series with long names, `panic` panics, and `ok` plots the close.

use joseph_script_sdk::{
    Context, Declaration, Indicator, Input, MAX_PLOTS, Script, ScriptError, export_script,
};
use std::hint::black_box;

/// An indicator whose `mode` input picks a resource abuse.
#[derive(Default)]
pub struct Probe {
    /// Memory kept alive by the `hog` mode.
    hoard: Vec<Vec<u8>>,
}

impl Script for Probe {
    /// Declares the mode input.
    fn declaration() -> Declaration {
        Declaration::new("limits_probe")
            .title("Limits probe")
            .input(
                "mode",
                Input::new("ok").options(["ok", "spin", "hog", "flood", "panic"]),
            )
    }
}

impl Indicator for Probe {
    /// Misbehaves as the `mode` input of `ctx` asks.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        match ctx.inputs().text("mode")? {
            "spin" => {
                let mut counter = 0_u64;
                loop {
                    counter = black_box(counter.wrapping_add(1));
                }
            }
            "hog" => loop {
                self.hoard.push(black_box(vec![1_u8; 1 << 20]));
            },
            "flood" => {
                let close = ctx.bar().close;
                for index in 0..MAX_PLOTS {
                    ctx.plot(
                        &format!("flood series number {index:02} with a long name"),
                        close,
                    )?;
                }
                Ok(())
            }
            "panic" => panic!("probe panic requested on bar {}", ctx.bar().time_ms),
            _ => {
                let close = ctx.bar().close;
                ctx.plot("Close", close)
            }
        }
    }
}

export_script!(indicator: Probe);
