// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The table of built-ins this module defines itself — `na`, `nz`, `math.*`, `str.*`,
//! `color.*`, the time, session, symbol, logging and alert built-ins — built once on
//! first use and looked up by name. Split from `natives/mod.rs` unchanged.

use super::*;

/// Returns the definitions of the built-ins this module defines itself (`na`, `math.*`, `str.*`,
/// `color.*`, time and session functions, `log.*`, …).
pub(crate) fn core_defs() -> Vec<NatDef> {
    vec![
        // Not pure: the value depends on the current bar, and constant
        // folding would freeze it to the host-less scratch environment.
        d(
            "request.financial",
            &[
                "symbol",
                "financial_id",
                "period",
                "gaps",
                "ignore_invalid_symbol",
                "currency",
            ],
            financial,
        ),
        d("na", &["x"], |_, a, _| Ok(V::Bool(arg(a, 0).is_na()))).pure(),
        d("nz", &["source", "replacement"], |_, a, _| {
            let x = arg(a, 0);
            Ok(if x.is_na() {
                match arg(a, 1) {
                    V::Na => match x {
                        V::Float(_) => V::Float(0.0),
                        _ => V::Int(0),
                    },
                    r => r.clone(),
                }
            } else {
                x.clone()
            })
        })
        .pure(),
        d("fixnan", &["source"], |_, a, st| {
            let x = arg(a, 0);
            let last = match st {
                Some(Ta::Last(v)) => v,
                _ => {
                    *st = Some(Ta::Last(V::Na));
                    match st {
                        Some(Ta::Last(v)) => v,
                        _ => unreachable!(),
                    }
                }
            };
            if !x.is_na() {
                *last = x.clone();
            }
            Ok(last.clone())
        })
        .state(),
        d("int", &["x"], |_, a, _| {
            Ok(match arg(a, 0) {
                V::Int(i) => V::Int(*i),
                v => v.i().map(V::Int).unwrap_or(V::Na),
            })
        })
        .pure(),
        d("float", &["x"], |_, a, _| {
            Ok(match arg(a, 0) {
                V::Na => V::Na,
                v => V::Float(v.f()),
            })
        })
        .pure(),
        d("bool", &["x"], |_, a, _| Ok(V::Bool(arg(a, 0).truthy()))).pure(),
        d("string", &["x"], |_, a, _| {
            Ok(V::str(tostring(arg(a, 0), None, 0.01)))
        })
        .pure(),
        d("color", &["x"], |_, a, _| Ok(arg(a, 0).clone())).pure(),
        d("runtime.error", &["message"], |_, a, _| {
            Err(str_or(a, 0, "Error.").to_string())
        }),
        d("log.info", &["*"], |g, a, _| {
            log(g, crate::run::LogLevel::Info, a)
        }),
        d("log.warning", &["*"], |g, a, _| {
            log(g, crate::run::LogLevel::Warning, a)
        }),
        d("log.error", &["*"], |g, a, _| {
            log(g, crate::run::LogLevel::Error, a)
        }),
        d("alert", &["message", "freq"], |g, a, _| {
            let message = str_or(a, 0, "").to_string();
            let freq = str_or(a, 1, "alert.freq_once_per_bar")
                .trim_start_matches("alert.freq_")
                .to_string();
            if realtime(g) && !alert_fires(g, &freq) {
                return Ok(V::Na);
            }
            let time = g.bar().time;
            let forming = g.forming;
            g.push_alert(crate::run::Alert {
                bar: g.index,
                time,
                message,
                title: String::new(),
                freq,
                forming,
                kind: crate::run::AlertKind::Alert,
            });
            Ok(V::Na)
        }),
        d("max_bars_back", &["var", "num"], |_, _, _| Ok(V::Na)),
        d("timestamp", &["*"], timestamp).pure(),
        // ---------------------------------------------------------------- math
        d("math.abs", &["number"], |_, a, _| {
            Ok(match arg(a, 0) {
                V::Int(i) => V::Int(i.wrapping_abs()),
                _ => f1(a, f64::abs),
            })
        })
        .pure(),
        d("math.acos", &["angle"], |_, a, _| Ok(f1(a, f64::acos))).pure(),
        d("math.asin", &["angle"], |_, a, _| Ok(f1(a, f64::asin))).pure(),
        d("math.atan", &["angle"], |_, a, _| Ok(f1(a, f64::atan))).pure(),
        d("math.cos", &["angle"], |_, a, _| Ok(f1(a, f64::cos))).pure(),
        d("math.sin", &["angle"], |_, a, _| Ok(f1(a, f64::sin))).pure(),
        d("math.tan", &["angle"], |_, a, _| Ok(f1(a, f64::tan))).pure(),
        d("math.exp", &["number"], |_, a, _| Ok(f1(a, f64::exp))).pure(),
        d("math.log", &["number"], |_, a, _| Ok(f1(a, f64::ln))).pure(),
        d("math.log10", &["number"], |_, a, _| Ok(f1(a, f64::log10))).pure(),
        d("math.sqrt", &["number"], |_, a, _| Ok(f1(a, f64::sqrt))).pure(),
        d("math.todegrees", &["radians"], |_, a, _| {
            Ok(f1(a, f64::to_degrees))
        })
        .pure(),
        d("math.toradians", &["degrees"], |_, a, _| {
            Ok(f1(a, f64::to_radians))
        })
        .pure(),
        d("math.sign", &["number"], |_, a, _| {
            Ok(f1(a, |x| {
                if x > 0.0 {
                    1.0
                } else if x < 0.0 {
                    -1.0
                } else {
                    0.0
                }
            }))
        })
        .pure(),
        d("math.ceil", &["number"], |_, a, _| {
            Ok(to_int(f1(a, f64::ceil)))
        })
        .pure(),
        d("math.floor", &["number"], |_, a, _| {
            Ok(to_int(f1(a, f64::floor)))
        })
        .pure(),
        d("math.round", &["number", "precision"], |_, a, _| {
            let x = num(a, 0);
            if x.is_nan() {
                return Ok(V::Na);
            }
            Ok(match arg(a, 1).i() {
                Some(p) => {
                    let m = 10f64.powi(p as i32);
                    V::Float(round_half_up(x * m) / m)
                }
                None => V::Int(round_half_up(x) as i64),
            })
        })
        .pure(),
        d("math.round_to_mintick", &["number"], |g, a, _| {
            let x = num(a, 0);
            let t = g.env.mintick;
            Ok(if x.is_nan() {
                V::Na
            } else {
                V::Float(round_half_up(x / t) * t)
            })
        }),
        d("math.pow", &["base", "exponent"], |_, a, _| {
            let (b, e) = (num(a, 0), num(a, 1));
            Ok(if b.is_nan() || e.is_nan() {
                V::Na
            } else {
                V::Float(b.powf(e))
            })
        })
        .pure(),
        d("math.max", &["*"], |_, a, _| {
            Ok(fold(a, |x, y| if y > x { y } else { x }))
        })
        .pure(),
        d("math.min", &["*"], |_, a, _| {
            Ok(fold(a, |x, y| if y < x { y } else { x }))
        })
        .pure(),
        d("math.avg", &["*"], |_, a, _| {
            if a.iter().any(|v| v.is_na()) || a.is_empty() {
                return Ok(V::Na);
            }
            Ok(V::Float(
                a.iter().map(|v| v.f()).sum::<f64>() / a.len() as f64,
            ))
        })
        .pure(),
        d("math.sum", &["source", "length"], |_, a, st| ta::sum(a, st)).window(),
        d("math.random", &["min", "max", "seed"], |g, a, st| {
            let seed = arg(a, 2).i();
            let s = match st {
                Some(Ta::Rng(s)) => s,
                _ => {
                    let init = seed
                        .map(|s| s as u64)
                        .unwrap_or(0x9E37_79B9_7F4A_7C15 ^ g.bar_no as u64);
                    *st = Some(Ta::Rng(init | 1));
                    match st {
                        Some(Ta::Rng(s)) => s,
                        _ => unreachable!(),
                    }
                }
            };
            // xorshift64*
            *s ^= *s >> 12;
            *s ^= *s << 25;
            *s ^= *s >> 27;
            let r = (s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64;
            let lo = arg(a, 0).f_or(0.0);
            let hi = arg(a, 1).f_or(1.0);
            Ok(V::Float(lo + r * (hi - lo)))
        })
        .state(),
        // ---------------------------------------------------------------- str
        d("str.tostring", &["value", "format"], |g, a, _| {
            Ok(V::str(text_of(g, arg(a, 0), arg(a, 1).as_str())))
        }),
        d("str.tonumber", &["string"], |_, a, _| {
            Ok(match arg(a, 0).as_str().map(|s| s.trim().parse::<f64>()) {
                Some(Ok(f)) => V::Float(f),
                _ => V::Na,
            })
        })
        .pure(),
        d("str.split", &["string", "separator"], |g, a, _| {
            let (s, sep) = (str_or(a, 0, ""), str_or(a, 1, ""));
            let parts: Vec<V> = if sep.is_empty() {
                s.chars().map(|c| V::str(c.to_string())).collect()
            } else {
                s.split(sep).map(V::str).collect()
            };
            Ok(V::Ref(g.heap.alloc(crate::heap::Obj::Array(parts))))
        }),
        d("str.match", &["source", "regex"], |_, a, _| {
            first_match(str_or(a, 0, ""), str_or(a, 1, ""))
        }),
        d("str.format", &["*"], |g, a, _| {
            let fmt = str_or(a, 0, "");
            Ok(V::str(format_msg(g, fmt, &a[1.min(a.len())..])))
        }),
        d("str.length", &["string"], |_, a, _| {
            Ok(arg(a, 0)
                .as_str()
                .map(|s| V::Int(s.chars().count() as i64))
                .unwrap_or(V::Na))
        })
        .pure(),
        d("str.contains", &["source", "str"], |_, a, _| {
            Ok(V::Bool(str_or(a, 0, "").contains(str_or(a, 1, "\u{0}"))))
        })
        .pure(),
        d("str.startswith", &["source", "str"], |_, a, _| {
            Ok(V::Bool(str_or(a, 0, "").starts_with(str_or(a, 1, "\u{0}"))))
        })
        .pure(),
        d("str.endswith", &["source", "str"], |_, a, _| {
            Ok(V::Bool(str_or(a, 0, "").ends_with(str_or(a, 1, "\u{0}"))))
        })
        .pure(),
        d("str.pos", &["source", "str"], |_, a, _| {
            let s = str_or(a, 0, "");
            Ok(match s.find(str_or(a, 1, "\u{0}")) {
                Some(b) => V::Int(s[..b].chars().count() as i64),
                None => V::Na,
            })
        })
        .pure(),
        d(
            "str.replace",
            &["source", "target", "replacement", "occurrence"],
            |_, a, _| {
                let (s, t, r) = (str_or(a, 0, ""), str_or(a, 1, ""), str_or(a, 2, ""));
                let occ = int_or(a, 3, 0).max(0) as usize;
                if t.is_empty() {
                    return Ok(V::str(s));
                }
                Ok(V::str(match s.match_indices(t).nth(occ) {
                    Some((k, _)) => format!("{}{r}{}", &s[..k], &s[k + t.len()..]),
                    None => s.to_string(),
                }))
            },
        )
        .pure(),
        d(
            "str.replace_all",
            &["source", "target", "replacement"],
            |_, a, _| {
                let t = str_or(a, 1, "");
                let s = str_or(a, 0, "");
                Ok(V::str(if t.is_empty() {
                    s.to_string()
                } else {
                    s.replace(t, str_or(a, 2, ""))
                }))
            },
        )
        .pure(),
        d("str.lower", &["source"], |_, a, _| {
            Ok(V::str(str_or(a, 0, "").to_lowercase()))
        })
        .pure(),
        d("str.upper", &["source"], |_, a, _| {
            Ok(V::str(str_or(a, 0, "").to_uppercase()))
        })
        .pure(),
        d("str.trim", &["source"], |_, a, _| {
            Ok(V::str(str_or(a, 0, "").trim()))
        })
        .pure(),
        d(
            "str.substring",
            &["source", "begin_pos", "end_pos"],
            |_, a, _| {
                let chars: Vec<char> = str_or(a, 0, "").chars().collect();
                let b = int_or(a, 1, 0).clamp(0, chars.len() as i64) as usize;
                let e =
                    int_or(a, 2, chars.len() as i64).clamp(b as i64, chars.len() as i64) as usize;
                Ok(V::str(chars[b..e].iter().collect::<String>()))
            },
        )
        .pure(),
        d(
            "str.repeat",
            &["source", "repeat", "separator"],
            |_, a, _| {
                let n = int_or(a, 1, 0).clamp(0, 100_000) as usize;
                let (s, sep) = (str_or(a, 0, ""), str_or(a, 2, ""));
                // Repeats of repeats would outgrow memory.
                if n.saturating_mul(s.len() + sep.len()) > 1_000_000 {
                    return Err("str.repeat would make a string over a million characters.".into());
                }
                Ok(V::str(vec![s; n].join(sep)))
            },
        )
        .pure(),
        d(
            "str.format_time",
            &["time", "format", "timezone"],
            |g, a, _| {
                let t = arg(a, 0).i();
                let Some(t) = t else { return Ok(V::Na) };
                let tz = tz_arg(g, arg(a, 2));
                Ok(V::str(format_time(
                    t,
                    str_or(a, 1, "yyyy-MM-dd'T'HH:mm:ssZ"),
                    &tz,
                )))
            },
        ),
        // ---------------------------------------------------------------- color
        d("color.new", &["color", "transp"], |_, a, _| {
            let Some(c) = arg(a, 0).color() else {
                return Ok(V::Na);
            };
            let t = num(a, 1);
            Ok(V::Color(if t.is_nan() {
                c
            } else {
                value::with_transp(c, t)
            }))
        })
        .pure(),
        d(
            "color.rgb",
            &["red", "green", "blue", "transp"],
            |_, a, _| {
                let c = |k: usize| num(a, k).clamp(0.0, 255.0).round() as u32;
                if (0..3).any(|k| num(a, k).is_nan()) {
                    return Ok(V::Na);
                }
                let rgb = (c(0) << 16) | (c(1) << 8) | c(2);
                Ok(V::Color(value::with_transp(
                    value::opaque(rgb),
                    arg(a, 3).f_or(0.0),
                )))
            },
        )
        .pure(),
        d("color.r", &["color"], |_, a, _| Ok(chan(a, 24))).pure(),
        d("color.g", &["color"], |_, a, _| Ok(chan(a, 16))).pure(),
        d("color.b", &["color"], |_, a, _| Ok(chan(a, 8))).pure(),
        d("color.t", &["color"], |_, a, _| {
            Ok(arg(a, 0)
                .color()
                .map(|c| V::Float(value::transp_of(c)))
                .unwrap_or(V::Na))
        })
        .pure(),
        d(
            "color.from_gradient",
            &[
                "value",
                "bottom_value",
                "top_value",
                "bottom_color",
                "top_color",
            ],
            |_, a, _| {
                let (v, lo, hi) = (num(a, 0), num(a, 1), num(a, 2));
                let (Some(c0), Some(c1)) = (arg(a, 3).color(), arg(a, 4).color()) else {
                    return Ok(V::Na);
                };
                if v.is_nan() || lo.is_nan() || hi.is_nan() {
                    return Ok(V::Na);
                }
                let t = if hi == lo {
                    0.0
                } else {
                    ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
                };
                let mix = |s: u32| {
                    let a = ((c0 >> s) & 0xFF) as f64;
                    let b = ((c1 >> s) & 0xFF) as f64;
                    ((a + (b - a) * t).round() as u32) << s
                };
                Ok(V::Color(mix(24) | mix(16) | mix(8) | mix(0)))
            },
        )
        .pure(),
        // ---------------------------------------------------------------- time
        d("year", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.year() as i64))
        })
        .var(),
        d("month", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.month() as i64))
        })
        .var(),
        d("dayofmonth", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.day() as i64))
        })
        .var(),
        d("dayofweek", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| {
                z.weekday().to_sunday_one_offset() as i64
            }))
        })
        .var(),
        d("weekofyear", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.date().iso_week_date().week() as i64))
        })
        .var(),
        d("hour", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.hour() as i64))
        })
        .var(),
        d("minute", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.minute() as i64))
        })
        .var(),
        d("second", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.second() as i64))
        })
        .var(),
        d(
            "time",
            &[
                "timeframe",
                "session",
                "timezone",
                "bars_back",
                "timeframe_bars_back",
            ],
            |g, a, _| bar_time(g, a, false),
        ),
        d(
            "time_close",
            &[
                "timeframe",
                "session",
                "timezone",
                "bars_back",
                "timeframe_bars_back",
            ],
            |g, a, _| bar_time(g, a, true),
        ),
        d("timenow", &[], |_, _, _| {
            Ok(V::Int(Timestamp::now().as_millisecond()))
        })
        .var(),
        d("time_tradingday", &[], |g, _, _| {
            // 00:00 UTC of the trading day.
            let day = crate::run::day_of(g.tf, g.bar().time, &g.tz);
            Ok(V::Int(day * 86_400_000))
        })
        .var(),
        d("last_bar_index", &[], |g, _, _| {
            Ok(V::Int(g.count as i64 - 1))
        })
        .var(),
        d("last_bar_time", &[], |g, _, _| {
            Ok(V::Int(crate::run::open_in(
                g.main_tf,
                g.last_time,
                &g.tz,
                g.cal(),
            )))
        })
        .var(),
        d("bid", &[], |_, _, _| Ok(V::Na)).var(),
        d("ask", &[], |_, _, _| Ok(V::Na)).var(),
        // ---------------------------------------------------------------- chart
        // The host's chart (`Env::chart`); by default a dark standard chart
        // with every bar in view.
        d("chart.bg_color", &[], |g, _, _| {
            Ok(V::Color(g.env.chart.bg_color))
        })
        .var(),
        d("chart.fg_color", &[], |g, _, _| {
            Ok(V::Color(g.env.chart.fg_color))
        })
        .var(),
        d("chart.is_standard", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Standard))
        })
        .var(),
        d("chart.is_heikinashi", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Heikinashi))
        })
        .var(),
        d("chart.is_kagi", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Kagi))
        })
        .var(),
        d("chart.is_linebreak", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Linebreak))
        })
        .var(),
        d("chart.is_pnf", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Pnf))
        })
        .var(),
        d("chart.is_range", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Range))
        })
        .var(),
        d("chart.is_renko", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Renko))
        })
        .var(),
        d("chart.left_visible_bar_time", &[], |g, _, _| {
            Ok(V::Int(g.env.chart.left_visible_bar_time.unwrap_or_else(
                || crate::run::open_in(g.main_tf, g.first_time, &g.tz, g.cal()),
            )))
        })
        .var(),
        d("chart.right_visible_bar_time", &[], |g, _, _| {
            Ok(V::Int(g.env.chart.right_visible_bar_time.unwrap_or_else(
                || crate::run::open_in(g.main_tf, g.last_time, &g.tz, g.cal()),
            )))
        })
        .var(),
        d("runtime.calculation.mode", &[], |g, _, _| {
            Ok(V::str(g.env.calculation_mode.as_str()))
        })
        .var(),
        // ---------------------------------------------------------------- barstate
        d("barstate.isfirst", &[], |g, _, _| Ok(V::Bool(g.index == 0))).var(),
        d("barstate.islast", &[], |g, _, _| {
            Ok(V::Bool(g.forming || g.index + 1 == g.count))
        })
        .var(),
        d("barstate.ishistory", &[], |g, _, _| {
            Ok(V::Bool(!realtime(g)))
        })
        .var(),
        d("barstate.isrealtime", &[], |g, _, _| {
            Ok(V::Bool(realtime(g)))
        })
        .var(),
        d("barstate.isnew", &[], |g, _, _| Ok(V::Bool(g.first_tick))).var(),
        d("barstate.isconfirmed", &[], |g, _, _| {
            // A historical bar run tick by tick is confirmed at its close.
            let tick = g.strategy.as_deref().is_some_and(|s| s.history_tick);
            Ok(V::Bool(!g.forming && !tick))
        })
        .var(),
        d("barstate.islastconfirmedhistory", &[], |g, _, _| {
            Ok(V::Bool(!realtime(g) && g.index + 2 == g.loaded))
        })
        .var(),
        d("session.isfirstbar", &[], |g, _, _| {
            Ok(V::Bool(g.new_session))
        })
        .var(),
        d("session.isfirstbar_regular", &[], |g, _, _| {
            Ok(V::Bool(first_regular(g)))
        })
        .var(),
        d("session.islastbar", &[], |g, _, _| {
            Ok(V::Bool(last_of_session(g)))
        })
        .var(),
        d("session.islastbar_regular", &[], |g, _, _| {
            Ok(V::Bool(last_regular(g)))
        })
        .var(),
        d("session.ismarket", &[], |g, _, _| {
            Ok(V::Bool(extended(g).is_none()))
        })
        .var(),
        d("session.ispremarket", &[], |g, _, _| {
            Ok(V::Bool(
                extended(g) == Some(crate::calendar::ExtendedPhase::Pre),
            ))
        })
        .var(),
        d("session.ispostmarket", &[], |g, _, _| {
            Ok(V::Bool(
                extended(g) == Some(crate::calendar::ExtendedPhase::Post),
            ))
        })
        .var(),
        // ---------------------------------------------------------------- syminfo
        d("syminfo.ticker", &["symbol"], |g, a, _| {
            Ok(match arg(a, 0).as_str() {
                Some(s) => V::str(s.rsplit(':').next().unwrap_or(s)),
                None => V::str(g.env.ticker()),
            })
        })
        .var(),
        d("syminfo.root", &[], |g, _, _| {
            Ok(V::str(match g.env.details.root.as_str() {
                "" => futures_root(g.env.ticker(), &g.env.kind),
                root => root,
            }))
        })
        .var(),
        d("syminfo.tickerid", &[], |g, _, _| {
            Ok(V::str(g.env.tickerid.as_str()))
        })
        .var(),
        d("syminfo.main_tickerid", &[], |g, _, _| {
            Ok(V::str(g.env.tickerid.as_str()))
        })
        .var(),
        d("syminfo.prefix", &["symbol"], |g, a, _| {
            Ok(match arg(a, 0).as_str() {
                Some(s) => V::str(s.split_once(':').map_or("", |(p, _)| p)),
                None => V::str(g.env.prefix()),
            })
        })
        .var(),
        d("syminfo.description", &[], |g, _, _| {
            Ok(V::str(g.env.description.as_str()))
        })
        .var(),
        d("syminfo.currency", &[], |g, _, _| {
            Ok(V::str(g.env.currency.as_str()))
        })
        .var(),
        d("syminfo.basecurrency", &[], |g, _, _| {
            // The host's base currency, else the ticker less its quote currency.
            if !g.env.basecurrency.is_empty() {
                return Ok(V::str(g.env.basecurrency.as_str()));
            }
            let t = g.env.ticker();
            let base = t.strip_suffix(g.env.currency.as_str()).unwrap_or("");
            Ok(V::str(base))
        })
        .var(),
        d("syminfo.mintick", &[], |g, _, _| {
            Ok(V::Float(g.env.mintick))
        })
        .var(),
        d("syminfo.mincontract", &[], |g, _, _| {
            let m = g.env.mincontract();
            // Fractional when unknown, as a tiny step.
            Ok(V::Float(if m > 0.0 { m } else { 1e-8 }))
        })
        .var(),
        d("syminfo.pointvalue", &[], |g, _, _| {
            Ok(V::Float(g.env.pointvalue))
        })
        .var(),
        d("syminfo.timezone", &[], |g, _, _| {
            Ok(V::str(g.env.timezone.as_str()))
        })
        .var(),
        d("syminfo.type", &[], |g, _, _| {
            Ok(V::str(g.env.kind.as_str()))
        })
        .var(),
        d("syminfo.session", &[], |g, _, _| {
            Ok(V::str(g.env.details.session.as_str()))
        })
        .var(),
        d("syminfo.volumetype", &[], |g, _, _| {
            Ok(V::str(match g.env.details.volumetype.as_str() {
                "" if matches!(g.env.kind.as_str(), "crypto" | "forex") => "base",
                "" => "n/a",
                v => v,
            }))
        })
        .var(),
        d("syminfo.isin", &[], |g, _, _| {
            Ok(V::str(g.env.details.isin.as_str()))
        })
        .var(),
        d("syminfo.current_contract", &[], |g, _, _| {
            Ok(match g.env.details.current_contract.as_str() {
                "" => V::Na,
                c => V::str(c),
            })
        })
        .var(),
        d("syminfo.expiration_date", &[], |g, _, _| {
            Ok(opt_int(g.env.details.expiration_date))
        })
        .var(),
        d("syminfo.employees", &[], |g, _, _| {
            Ok(opt_int(g.env.details.employees))
        })
        .var(),
        d("syminfo.shareholders", &[], |g, _, _| {
            Ok(opt_int(g.env.details.shareholders))
        })
        .var(),
        d("syminfo.shares_outstanding_float", &[], |g, _, _| {
            Ok(opt_float(g.env.details.shares_outstanding_float))
        })
        .var(),
        d("syminfo.shares_outstanding_total", &[], |g, _, _| {
            Ok(opt_int(g.env.details.shares_outstanding_total))
        })
        .var(),
        d("syminfo.recommendations_buy", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_buy))
        })
        .var(),
        d("syminfo.recommendations_buy_strong", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_buy_strong))
        })
        .var(),
        d("syminfo.recommendations_hold", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_hold))
        })
        .var(),
        d("syminfo.recommendations_sell", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_sell))
        })
        .var(),
        d("syminfo.recommendations_sell_strong", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_sell_strong))
        })
        .var(),
        d("syminfo.recommendations_total", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_total))
        })
        .var(),
        d("syminfo.recommendations_date", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_date))
        })
        .var(),
        d("syminfo.target_price_average", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_average))
        })
        .var(),
        d("syminfo.target_price_high", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_high))
        })
        .var(),
        d("syminfo.target_price_low", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_low))
        })
        .var(),
        d("syminfo.target_price_median", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_median))
        })
        .var(),
        d("syminfo.target_price_estimates", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_estimates))
        })
        .var(),
        d("syminfo.target_price_date", &[], |g, _, _| {
            Ok(opt_int(g.env.details.target_price_date))
        })
        .var(),
        d("syminfo.country", &[], |g, _, _| {
            Ok(V::str(g.env.country.as_str()))
        })
        .var(),
        d("syminfo.sector", &[], |g, _, _| {
            Ok(V::str(g.env.sector.as_str()))
        })
        .var(),
        d("syminfo.industry", &[], |g, _, _| {
            Ok(V::str(g.env.industry.as_str()))
        })
        .var(),
        d("syminfo.minmove", &[], |g, _, _| {
            Ok(V::Int(price_steps(g.env.mintick).0))
        })
        .var(),
        d("syminfo.pricescale", &[], |g, _, _| {
            Ok(V::Int(price_steps(g.env.mintick).1))
        })
        .var(),
        d(
            "ticker.new",
            &[
                "prefix",
                "ticker",
                "session",
                "adjustment",
                "backadjustment",
                "settlement_as_close",
            ],
            |_, a, _| {
                let (prefix, ticker) = (str_or(a, 0, ""), str_or(a, 1, ""));
                let symbol = if prefix.is_empty() {
                    ticker.to_string()
                } else {
                    format!("{prefix}:{ticker}")
                };
                Ok(modify(TickerId::plain(&symbol), &a[2.min(a.len())..]))
            },
        )
        .pure(),
        d("ticker.standard", &["symbol"], |g, a, _| {
            let sym = str_or(a, 0, g.env.tickerid.as_str());
            Ok(V::str(TickerId::parse(sym).symbol))
        }),
        d(
            "ticker.modify",
            &[
                "tickerid",
                "session",
                "adjustment",
                "backadjustment",
                "settlement_as_close",
            ],
            |_, a, _| {
                let id = TickerId::parse(str_or(a, 0, ""));
                Ok(modify(id, &a[1.min(a.len())..]))
            },
        )
        .pure(),
        d("ticker.inherit", &["from_tickerid", "symbol"], |_, a, _| {
            let from = TickerId::parse(str_or(a, 0, ""));
            let id = TickerId::parse(str_or(a, 1, "")).inherit(&from);
            Ok(V::str(id.to_string()))
        })
        .pure(),
        d(
            "request.currency_rate",
            &["from", "to", "ignore_invalid_currency"],
            |g, a, _| {
                let (from, to) = (currency_code(arg(a, 0)), currency_code(arg(a, 1)));
                let rate = match (&from, &to) {
                    _ if from == to => Some(1.0),
                    (Some(from), Some(to)) => {
                        crate::host::rate_between(&*g.env.host, from, to, g.bar().time)
                    }
                    _ => None,
                };
                match rate {
                    Some(r) => Ok(V::Float(r)),
                    None if bool_or(a, 2, false) => Ok(V::Na),
                    None => Err(format!(
                        "The host has no {} to {} rate for request.currency_rate().",
                        str_or(a, 0, ""),
                        str_or(a, 1, "")
                    )),
                }
            },
        ),
        d("ticker.heikinashi", &["symbol"], |g, a, _| {
            Ok(chart_ticker(g, a, ChartBars::Heikinashi))
        }),
        d(
            "ticker.renko",
            &["symbol", "style", "param", "request_wicks", "source"],
            |g, a, _| {
                let style = box_style(a, 1, "ticker.renko")?;
                let param = positive(a, 2, "ticker.renko", "param")?;
                let source = match str_or(a, 4, "Close").to_ascii_lowercase().as_str() {
                    "close" => "Close",
                    "ohlc" => "OHLC",
                    s => return Err(format!("ticker.renko()'s source can't be \"{s}\".")),
                };
                Ok(chart_ticker(
                    g,
                    a,
                    ChartBars::Renko {
                        style,
                        param,
                        wicks: bool_or(a, 3, false),
                        source: source.into(),
                    },
                ))
            },
        ),
        d(
            "ticker.linebreak",
            &["symbol", "number_of_lines"],
            |g, a, _| {
                let lines = positive(a, 1, "ticker.linebreak", "number_of_lines")?;
                Ok(chart_ticker(
                    g,
                    a,
                    ChartBars::Linebreak {
                        lines: lines.min(100.0) as u32,
                    },
                ))
            },
        ),
        // Two forms: (symbol, reversal) and (symbol, param, style).
        d(
            "ticker.kagi",
            &["symbol", "param", "style", "reversal"],
            |g, a, _| {
                let (param, style) = if arg(a, 3).is_na() {
                    (
                        positive(a, 1, "ticker.kagi", "param")?,
                        box_style(a, 2, "ticker.kagi")?,
                    )
                } else {
                    (
                        positive(a, 3, "ticker.kagi", "reversal")?,
                        BoxStyle::Traditional,
                    )
                };
                Ok(chart_ticker(g, a, ChartBars::Kagi { style, param }))
            },
        ),
        d(
            "ticker.pointfigure",
            &["symbol", "source", "style", "param", "reversal"],
            |g, a, _| {
                let source = match str_or(a, 1, "hl").to_ascii_lowercase().as_str() {
                    "hl" => "hl",
                    "close" => "close",
                    s => return Err(format!("ticker.pointfigure()'s source can't be \"{s}\".")),
                };
                let style = box_style(a, 2, "ticker.pointfigure")?;
                let param = positive(a, 3, "ticker.pointfigure", "param")?;
                let reversal = positive(a, 4, "ticker.pointfigure", "reversal")?;
                Ok(chart_ticker(
                    g,
                    a,
                    ChartBars::Pointfigure {
                        source: source.into(),
                        style,
                        param,
                        reversal: reversal.min(100.0) as u32,
                    },
                ))
            },
        ),
        // ---------------------------------------------------------------- timeframe
        d("timeframe.period", &[], |g, _, _| {
            Ok(V::str(tf_string(g.tf, g.version)))
        })
        .var(),
        d("timeframe.main_period", &[], |g, _, _| {
            Ok(V::str(tf_string(g.main_tf, g.version)))
        })
        .var(),
        d("timeframe.multiplier", &[], |g, _, _| {
            Ok(V::Int(match g.tf.unit {
                Unit::Hour => g.tf.count as i64 * 60,
                _ => g.tf.count as i64,
            }))
        })
        .var(),
        d("timeframe.isintraday", &[], |g, _, _| {
            Ok(V::Bool(g.tf.is_intraday()))
        })
        .var(),
        d("timeframe.isdaily", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Day))
        })
        .var(),
        d("timeframe.isweekly", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Week))
        })
        .var(),
        d("timeframe.ismonthly", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Month))
        })
        .var(),
        d("timeframe.isdwm", &[], |g, _, _| {
            Ok(V::Bool(!g.tf.is_intraday()))
        })
        .var(),
        d("timeframe.isseconds", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Second))
        })
        .var(),
        d("timeframe.isminutes", &[], |g, _, _| {
            Ok(V::Bool(matches!(g.tf.unit, Unit::Minute | Unit::Hour)))
        })
        .var(),
        d("timeframe.isticks", &[], |_, _, _| Ok(V::Bool(false))).var(),
        d("timeframe.in_seconds", &["timeframe"], |g, a, _| {
            let tf = match arg(a, 0) {
                V::Str(s) if !s.is_empty() => {
                    parse_tf(s).ok_or_else(|| format!("\"{s}\" isn't a timeframe."))?
                }
                _ => g.tf,
            };
            Ok(V::Int(tf_seconds(tf) as i64))
        }),
        d("timeframe.from_seconds", &["seconds"], |g, a, _| {
            let s = num(a, 0);
            if s.is_nan() {
                return Ok(V::Na);
            }
            let s = s.max(1.0) as u32;
            let tf = if s < 60 {
                Timeframe::new(s, Unit::Second)
            } else if s < 86_400 {
                Timeframe::new(s / 60, Unit::Minute)
            } else if s < 7 * 86_400 {
                Timeframe::new(s / 86_400, Unit::Day)
            } else if s < 30 * 86_400 {
                Timeframe::new(s / (7 * 86_400), Unit::Week)
            } else {
                Timeframe::new((s / (30 * 86_400)).max(1), Unit::Month)
            };
            Ok(V::str(tf_string(tf, g.version)))
        }),
        d("timeframe.change", &["timeframe"], |g, a, st| {
            let tf = match arg(a, 0) {
                V::Str(s) if !s.is_empty() => {
                    parse_tf(s).ok_or_else(|| format!("\"{s}\" isn't a timeframe."))?
                }
                _ => g.tf,
            };
            let t = g.bar().time;
            let b = if tf == g.tf { t } else { g.bucket(tf, t) };
            let prev = match st {
                Some(Ta::Int(p)) => *p,
                _ => i64::MIN,
            };
            *st = Some(Ta::Int(b));
            // False on the first bar, as `ta.change(time(tf)) != 0` is
            // (TradingView's RelativeValue library relies on it).
            Ok(V::Bool(prev != i64::MIN && prev != b))
        })
        .state(),
    ]
    .into_iter()
    .chain(UNKNOWN.iter().map(|n| d(n, &[], |_, _, _| Ok(V::Na)).var()))
    .chain(
        ["box", "label", "line", "linefill", "table"]
            .map(|n| d(n, &["x"], |_, a, _| Ok(arg(a, 0).clone()))),
    )
    .collect()
}
