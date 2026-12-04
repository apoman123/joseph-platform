// SPDX-License-Identifier: AGPL-3.0-only
//! Exports candle history from the same versioned API as Joseph Terminal.

use clap::{Parser, ValueEnum};
use joseph_candles_client::{CandleRequest, CandlesClient};
use std::{env, error::Error, io, num::NonZeroUsize, process::ExitCode, time::Duration};

/// Displays validated Market candlesticks as JSON or CSV.
#[derive(Parser)]
#[command(version, about)]
struct Options {
    /// Canonical instrument and timeframe separated by `@`. Repeat for a batch.
    #[arg(required = true, value_name = "VENUE:TYPE:SYMBOL@TIMEFRAME")]
    series: Vec<String>,
    /// HTTP(S) origin of the Market server.
    #[arg(long, default_value = "http://127.0.0.1:8000")]
    origin: String,
    /// Maximum number of bars per series.
    #[arg(long, default_value = "500")]
    count: NonZeroUsize,
    /// Exclusive opening-time bound, in UTC epoch milliseconds.
    #[arg(long)]
    to_ms: Option<u64>,
    /// Include the newest provisional bar.
    #[arg(long)]
    include_open: bool,
    /// Data format written to stdout. JSON includes batch provenance and gaps.
    #[arg(long, value_enum, default_value = "json")]
    format: Format,
}

/// Supported output encodings.
#[derive(Clone, ValueEnum)]
enum Format {
    /// JSON array of v1 history batches in the requested series order.
    Json,
    /// CSV of exact decimal observations, including each candle's provenance.
    Csv,
}

/// Exports a batch and exits nonzero with a diagnostic when it cannot finish.
#[tokio::main]
async fn main() -> ExitCode {
    match run(Options::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

/// Reads each series in `options` with the optional `JOSEPH_MARKET_TOKEN`
/// and writes the selected format to stdout. Returns configuration, API and
/// output I/O errors to the CLI entry point.
async fn run(options: Options) -> Result<(), Box<dyn Error>> {
    let token = env::var("JOSEPH_MARKET_TOKEN").ok();
    let client = CandlesClient::new(&options.origin, token.as_deref(), Duration::from_secs(30))?;
    let mut requests = Vec::new();
    for series in options.series {
        let (instrument_id, timeframe) = series
            .split_once('@')
            .filter(|(id, tf)| !id.is_empty() && !tf.is_empty())
            .ok_or("expected VENUE:TYPE:SYMBOL@TIMEFRAME")?;
        requests.push(CandleRequest {
            instrument_id: instrument_id.to_owned(),
            timeframe: timeframe.to_owned(),
            count: options.count.get(),
            to_ms: options.to_ms,
            include_open: options.include_open,
        });
    }
    let batches = client
        .batch(&requests)
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let output = io::stdout().lock();
    match options.format {
        Format::Json => serde_json::to_writer_pretty(output, &batches)?,
        Format::Csv => {
            let mut csv = csv::Writer::from_writer(output);
            for candle in batches.into_iter().flat_map(|batch| batch.candles) {
                csv.serialize(candle)?;
            }
            csv.flush()?;
        }
    }
    Ok(())
}
