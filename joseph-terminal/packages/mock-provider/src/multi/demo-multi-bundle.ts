/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Synthetic DEMO aggregate bundle builder: deterministic,
 * schema-valid `MultiBundle` values for DEMO multi-runs. The numbers are
 * DEMO theatre — they do not reconcile like the real Rust output does —
 * but every section, field name and null convention matches the frozen
 * `backtest-multi` contract.
 */

import {type MultiBundle} from '@joseph/contracts';

/** One day in milliseconds. */
const DAY_MS = 86_400_000;

/** One hour in milliseconds. */
const HOUR_MS = 3_600_000;

/** Input of `buildDemoMultiBundle`. */
export interface DemoBundleInput {
  /** Instruments the run selected, in run order. */
  instrumentIds: readonly string[];
  /** The script every instrument ran. */
  scriptId: string;
  /** Chart timeframe of the runs. */
  tf: string;
  /** Aggregate window start, epoch milliseconds. */
  fromMs: number;
  /** Aggregate window end, epoch milliseconds. */
  toMs: number;
  /** Currency the equity was pooled in. */
  accountCurrency: string;
}

/** One instrument's derived DEMO row values. */
interface DemoRow {
  instrumentId: string;
  venue: string;
  assetClass: string;
  marketType: string;
  netPnl: number;
  maxDrawdown: number;
  sharpe: number;
  sortino: number;
  volatility: number;
  cagr: number;
}

/**
 * Derives the venue, asset class and market type from an instrument id.
 * @param instrumentId Canonical `venue:market_type:symbol` id.
 * @return The three classification strings.
 */
function classification(instrumentId: string): {
  venue: string;
  assetClass: string;
  marketType: string;
} {
  const [venue = 'mock', marketType = 'perp'] = instrumentId.split(':');
  const assetClass =
    marketType === 'stock' || marketType === 'etf'
      ? 'EQUITY'
      : marketType === 'rate'
        ? 'RATES'
        : 'CRYPTO';
  return {venue, assetClass, marketType};
}

/**
 * Builds one deterministic DEMO row's numbers from its index.
 * @param instrumentId Canonical instrument id.
 * @param index Zero-based instrument index.
 * @return The row values.
 */
function demoRow(instrumentId: string, index: number): DemoRow {
  const {venue, assetClass, marketType} = classification(instrumentId);
  return {
    instrumentId,
    venue,
    assetClass,
    marketType,
    netPnl: 120 - 30 * index,
    maxDrawdown: -(0.01 + 0.005 * index),
    sharpe: 1.5 + 0.25 * index,
    sortino: 2 + 0.25 * index,
    volatility: 0.2 + 0.01 * index,
    cagr: 0.4 + 0.05 * index,
  };
}

/**
 * Sums a number over rows.
 * @param rows Rows.
 * @param pick Value selector.
 * @return The sum.
 */
function sum(rows: readonly DemoRow[], pick: (row: DemoRow) => number): number {
  return rows.reduce((total, row) => total + pick(row), 0);
}

/**
 * Formats an epoch-millisecond timestamp as a UTC `YYYY-MM-DD` key.
 * @param ms Epoch milliseconds.
 * @return The day key.
 */
function dayKey(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

/**
 * Formats an epoch-millisecond timestamp as its ISO-week Monday key.
 * @param ms Epoch milliseconds.
 * @return The Monday `YYYY-MM-DD` key of the UTC week.
 */
function mondayKey(ms: number): string {
  const day = new Date(ms).getUTCDay();
  const shift = day === 0 ? -6 : 1 - day;
  return dayKey(ms + shift * DAY_MS);
}

/**
 * Builds the synthetic DEMO aggregate bundle of one completed multi-run.
 * @param input Selected instruments, script, window and currency.
 * @return A contract-valid `MultiBundle` with DEMO-labelled numbers.
 */
export function buildDemoMultiBundle(input: DemoBundleInput): MultiBundle {
  const rows = input.instrumentIds.map(demoRow);
  const count = rows.length;
  const initialEquity = 10_000 * count;
  const base = input.fromMs;
  const netPnl = sum(rows, row => row.netPnl);
  const maxDrawdown = Math.min(...rows.map(row => row.maxDrawdown), 0);
  const mean = (pick: (row: DemoRow) => number): number =>
    count === 0 ? 0 : sum(rows, pick) / count;

  const sectors = new Map<string, DemoRow[]>();
  const venues = new Map<string, DemoRow[]>();
  const marketTypes = new Map<string, DemoRow[]>();
  for (const row of rows) {
    for (const [map, key] of [
      [sectors, row.assetClass],
      [venues, row.venue],
      [marketTypes, row.marketType],
    ] as Array<[Map<string, DemoRow[]>, string]>) {
      const bucket = map.get(key) ?? [];
      bucket.push(row);
      map.set(key, bucket);
    }
  }
  const groupRows = (map: Map<string, DemoRow[]>) =>
    [...map.entries()].map(([key, bucket]) => ({
      key,
      instruments: bucket.length,
      net_pnl: sum(bucket, row => row.netPnl),
      trades: 4 * bucket.length,
      wins: 3 * bucket.length,
      losses: bucket.length,
    }));

  const ranked = (pick: (row: DemoRow) => number) =>
    [...rows].sort((a, b) => pick(b) - pick(a));
  const rankOf = (pick: (row: DemoRow) => number) => {
    const sorted = ranked(pick);
    const best = sorted[0];
    const worst = sorted[sorted.length - 1];
    if (!best || !worst) return {best: null, worst: null};
    return {
      best: {instrument_id: best.instrumentId, value: pick(best)},
      worst: {instrument_id: worst.instrumentId, value: pick(worst)},
    };
  };

  return {
    meta: {
      script_id: input.scriptId,
      tf: input.tf,
      from_ms: input.fromMs,
      to_ms: input.toMs,
      account_currency: input.accountCurrency,
      periods_per_year: 365,
      rf: 0,
      instruments: count,
    },
    headline: {
      instruments: count,
      net_pnl: netPnl,
      trades: 4 * count,
      wins: 3 * count,
      losses: count,
      win_rate: 0.75,
      profit_factor: 2.5,
      avg_win: 60,
      avg_loss: -45,
      best_trade: 100,
      worst_trade: -45,
      max_drawdown: maxDrawdown,
      sharpe: mean(row => row.sharpe),
      sortino: mean(row => row.sortino),
      volatility: 0.2,
      cagr: 0.4,
    },
    pooled_equity: {
      points: [
        [base, initialEquity],
        [base + DAY_MS, initialEquity + 60],
        [base + 2 * DAY_MS, initialEquity + 100],
      ],
      truncated: false,
    },
    per_symbol: rows.map(row => ({
      instrument_id: row.instrumentId,
      venue: row.venue,
      asset_class: row.assetClass,
      market_type: row.marketType,
      net_pnl: row.netPnl,
      trades: 4,
      wins: 3,
      losses: 1,
      win_rate: 0.75,
      profit_factor: 2.5,
      avg_win: 60,
      avg_loss: -45,
      best_trade: 100,
      worst_trade: -45,
      max_consecutive_wins: 2,
      max_consecutive_losses: 1,
      max_drawdown: row.maxDrawdown,
      sharpe: row.sharpe,
      sortino: row.sortino,
      volatility: row.volatility,
      cagr: row.cagr,
    })),
    leaderboard: [
      {metric: 'net_pnl', ...rankOf(row => row.netPnl)},
      {metric: 'profit_factor', ...rankOf(() => 2.5)},
      {metric: 'sharpe', ...rankOf(row => row.sharpe)},
      {metric: 'max_drawdown', ...rankOf(row => row.maxDrawdown)},
    ],
    correlation: {
      labels: rows.map(row => row.instrumentId),
      matrix: rows.map((row, i) =>
        rows.map((_, j) => (i === j ? 1 : 0.15))
      ),
      average_pairwise: count > 1 ? 0.15 : null,
      diversification_score: count > 1 ? 0.85 : null,
    },
    contributions: {
      symbols: rows.map(row => ({
        instrument_id: row.instrumentId,
        asset_class: row.assetClass,
        venue: row.venue,
        net_pnl: row.netPnl,
      })),
      sectors: groupRows(sectors).map(({key, instruments, net_pnl}) => ({
        key,
        instruments,
        net_pnl,
      })),
      venues: groupRows(venues).map(({key, instruments, net_pnl}) => ({
        key,
        instruments,
        net_pnl,
      })),
    },
    breakdown: {
      by_asset_class: groupRows(sectors),
      by_venue: groupRows(venues),
      by_market_type: groupRows(marketTypes),
      daily_pnl: [
        {key: dayKey(base + DAY_MS), pnl: 60},
        {key: dayKey(base + 2 * DAY_MS), pnl: 40},
      ],
      weekly_pnl: [{key: mondayKey(base), pnl: 100}],
      monthly_pnl: [{key: dayKey(base).slice(0, 7), pnl: 100}],
      yearly_pnl: [{key: dayKey(base).slice(0, 4), pnl: 100}],
    },
    tags: {
      by_exit_reason: [
        {
          tag: '',
          count: count,
          wins: 0,
          losses: count,
          total_pnl: -45 * count,
          avg_pnl: -45,
          win_rate: 0,
        },
        {
          tag: 'signal',
          count: 3 * count,
          wins: 3 * count,
          losses: 0,
          total_pnl: 180 * count,
          avg_pnl: 60,
          win_rate: 1,
        },
      ],
      by_direction: [
        {
          tag: 'long',
          count: 3 * count,
          wins: 3 * count,
          losses: 0,
          total_pnl: 180 * count,
          avg_pnl: 60,
          win_rate: 1,
        },
        {
          tag: 'short',
          count: count,
          wins: 0,
          losses: count,
          total_pnl: -45 * count,
          avg_pnl: -45,
          win_rate: 0,
        },
      ],
    },
    exposure: {
      per_instrument: rows.map((row, index) => ({
        instrument_id: row.instrumentId,
        time_in_market_ms: DAY_MS + index * HOUR_MS,
        time_in_market_frac: count === 0 ? null : (index + 1) / (count + 1),
      })),
      concurrent: {
        max_concurrent: count,
        avg_concurrent: count / 2,
        time_with_any_position_ms: 2 * DAY_MS,
      },
    },
    open_trades:
      rows[0] === undefined
        ? []
        : [
            {
              instrument_id: rows[0].instrumentId,
              direction: 'short',
              entry_time_ms: base + DAY_MS,
              entry_price: 100,
              quantity: 1,
              pnl: 30,
              exit_reason: '',
            },
          ],
    drawdown: {
      pooled_max_drawdown: -0.005,
      pooled_episodes: [
        {
          start: dayKey(base),
          valley: dayKey(base + DAY_MS),
          end: dayKey(base + 2 * DAY_MS),
          days: 3,
          max_drawdown: -0.5,
          max_drawdown_99: -0.5,
        },
      ],
      per_instrument_max_drawdown: rows.map(row => ({
        instrument_id: row.instrumentId,
        max_drawdown: row.maxDrawdown,
      })),
    },
  };
}