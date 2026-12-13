/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO broker, its Strategy Report and the DEMO
 * sample strategy: hand-worked fills and metrics, the properties they read,
 * and the report contract the Terminal validates.
 */

import {isStrategyReport, type Candle} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {DEMO_SAMPLE_STRATEGY_ID, runDemoSample} from './demo-sample-strategy';
import {DemoStrategyClient} from './demo-strategy-client';
import {
  demoProps,
  runDemoStrategy,
  type DemoOrder,
  type DemoStrategyBar,
} from './demo-strategy-report';

const DAY = 86_400_000;

/**
 * Returns a flat bar on day `day`.
 * @param day Day index.
 * @param open Open.
 * @param close Close.
 * @return Bar with high and low one away from the body.
 */
function bar(day: number, open: number, close: number): DemoStrategyBar {
  return {
    time_ms: day * DAY,
    open,
    high: Math.max(open, close) + 1,
    low: Math.min(open, close) - 1,
    close,
  };
}

/** Context of the hand-worked runs. */
const CONTEXT = {symbol: 'TEST', timeframe: '1d', inputs: []};

describe('runDemoStrategy', () => {
  const bars = [
    bar(0, 100, 100),
    bar(1, 100, 104),
    bar(2, 110, 110),
    bar(3, 110, 106),
    bar(4, 106, 106),
  ];
  /**
   * Places a long on day 0, a short reversal on day 1 and a close on day 3.
   * @param i Bar index.
   * @return Orders.
   */
  function script(i: number): DemoOrder[] {
    if (i === 0) return [{action: 'long', id: 'L'}];
    if (i === 1) return [{action: 'short', id: 'S', comment: 'Flip'}];
    if (i === 3) return [{action: 'close', id: 'X'}];
    return [];
  }

  it('fills market orders at the next open and reverses', () => {
    const props = demoProps({initial_capital: 1000}, 0.01);
    const out = runDemoStrategy(bars, props, script, CONTEXT);
    expect(out.fills.map(f => [f.bar, f.price, f.qty, f.exit])).toEqual([
      [1, 100, 1, false],
      [2, 110, -1, true],
      [2, 110, -1, false],
      [4, 106, 1, true],
    ]);
    expect(out.fills[2]?.reversal_close).toBe(1);
    const {report} = out;
    expect(report.all.total_trades).toBe(2);
    expect(report.all.net_profit).toBe(14);
    expect(report.long.net_profit).toBe(10);
    expect(report.short.net_profit).toBe(4);
    expect(report.all.profit_factor).toBeNull();
    expect(report.trades.map(t => [t.entry_signal, t.exit_signal])).toEqual([
      ['L', 'Flip'],
      ['Flip', 'X'],
    ]);
    expect(report.trades[1]?.cum_profit).toBe(14);
    expect(report.buy_hold_pct).toBeCloseTo(6);
    expect(report.equity.map(p => p.equity)).toEqual([
      1000, 1004, 1010, 1014, 1014,
    ]);
    // The Monte Carlo of the two closed trades (+10 long, +4 short) on
    // 1000 capital: both orders end at 1014, so the final equity is
    // constant; the first trade is 1010 or 1004, so the step-1 band
    // spans the two; neither order dips, so no drawdown and no ruin.
    const mc = report.monte_carlo;
    expect(mc?.draws).toBe(1000);
    expect(mc?.seed).toBe(20261214);
    expect(mc?.final_equity.min).toBe(1014);
    expect(mc?.final_equity.max).toBe(1014);
    expect(mc?.bands.p5[0]).toBe(1000);
    expect(mc?.bands.p5[1]).toBeGreaterThanOrEqual(1004);
    expect(mc?.bands.p5[1]).toBeLessThanOrEqual(1010);
    expect(mc?.bands.p50[2]).toBe(1014);
    expect(mc?.max_drawdown.max).toBe(0);
    expect(mc?.risk_of_ruin).toBe(0);
    // Five bars and two trades: too little data for either window.
    expect(report.rolling).toBeNull();
    // Seasonality: the exits are on day 2 (Sat Jan 3) and day 4
    // (Mon Jan 5), 1970; the entries on day 1 (Fri) and day 2
    // (Sat), both at 00:00 UTC.
    const season = report.seasonality;
    expect(season?.months).toEqual([
      {year: 1970, month: 1, net_profit: 14, trades: 2, winners: 2},
    ]);
    expect(season?.years).toEqual([
      {year: 1970, net_profit: 14, trades: 2, winners: 2},
    ]);
    expect(season?.weekdays).toHaveLength(7);
    expect(season?.weekdays[6]).toMatchObject({
      weekday: 6,
      net_profit: 10,
      trades: 1,
      winners: 1,
    });
    expect(season?.weekdays[1]).toMatchObject({
      weekday: 1,
      net_profit: 4,
      trades: 1,
      winners: 1,
    });
    expect(season?.weekdays[0]).toMatchObject({trades: 0, net_profit: 0});
    expect(season?.entry).toEqual([
      {weekday: 5, hour: 0, net_profit: 10, trades: 1, winners: 1},
      {weekday: 6, hour: 0, net_profit: 4, trades: 1, winners: 1},
    ]);
    // Outcomes: both trades win (+10 on 100, +4 on 110), so the trades'
    // VaR interpolates between 4/110 and 0.1; the equity only rises, so
    // its pain and ulcer indexes are zero; the position is open on
    // three of the five bars (bars 1, 2 and 3).
    const outcomes = report.outcomes;
    expect(outcomes?.trade_returns).toMatchObject({confidence: 95});
    expect(outcomes?.trade_returns?.var).toBeCloseTo(
      (4 / 110) * 0.95 + 0.1 * 0.05,
      10
    );
    expect(outcomes?.trade_returns?.cvar).toBeCloseTo(4 / 110, 10);
    // The sorted equity returns are 0, 0, 4/1010, 0.004, 6/1004: the
    // VaR sits at position 0.2, between the two zeros, and the CVaR
    // averages them.
    expect(outcomes?.equity_returns.var).toBe(0);
    expect(outcomes?.equity_returns.cvar).toBe(0);
    expect(outcomes?.time_in_market).toBe(60);
    expect(outcomes?.pain_index).toBe(0);
    expect(outcomes?.ulcer_index).toBe(0);
    expect(isStrategyReport(out)).toBe(true);
  });

  it('rolls trade and bar windows', () => {
    // 110 bars rising one point a day; a long on each even bar and a
    // close on the next odd bar fills 50 round trips of +1 each.
    const rising = Array.from({length: 110}, (_, i) =>
      bar(i, 100 + i, 100 + i)
    );
    const props = demoProps({initial_capital: 1000}, 0.01);
    const out = runDemoStrategy(
      rising,
      props,
      i => {
        if (i >= 100) return [];
        return i % 2 === 0
          ? [{action: 'long', id: `E${i}`}]
          : [{action: 'close', id: `X${i}`}];
      },
      CONTEXT
    );
    expect(out.report.all.total_trades).toBe(50);
    const rolling = out.report.rolling;
    expect(rolling).not.toBeNull();
    // Trade windows: 30 of the 50 trades rolled 21 positions, each
    // window all winners.
    expect(rolling?.trades?.window).toBe(30);
    expect(rolling?.trades?.points).toHaveLength(21);
    expect(rolling?.trades?.points[0]).toMatchObject({
      index: 30,
      net_profit: 30,
      win_rate: 100,
    });
    expect(rolling?.trades?.points.at(-1)).toMatchObject({
      index: 50,
      net_profit: 30,
      win_rate: 100,
    });
    // All winners: the Sharpe is defined, the Sortino has no downside.
    expect(rolling?.trades?.points[0]?.sharpe).not.toBeNull();
    expect(rolling?.trades?.points[0]?.sortino).toBeNull();
    // Bar windows: 100 of the 110 bars rolled 11 positions; the first
    // ends at bar 99, where 49 trades have closed (+49).
    expect(rolling?.bars?.window).toBe(100);
    expect(rolling?.bars?.points).toHaveLength(11);
    expect(rolling?.bars?.points[0]).toMatchObject({
      index: 99,
      net_profit: 49,
    });
    // Seasonality: the exits land on the bar after each close order —
    // even days from 1970-01-02 to 1970-04-11 — so they span four
    // months of 1970; every entry sits at 00:00 UTC on one of the
    // seven weekdays.
    const season = out.report.seasonality;
    expect(season?.months).toHaveLength(4);
    expect(season?.months[0]).toMatchObject({
      year: 1970,
      month: 1,
      trades: 15,
    });
    expect(season?.months.at(-1)).toMatchObject({
      year: 1970,
      month: 4,
      trades: 6,
    });
    expect(season?.years).toEqual([
      {year: 1970, net_profit: 50, trades: 50, winners: 50},
    ]);
    expect(season?.entry).toHaveLength(7);
    expect(season?.entry.every(cell => cell.hour === 0)).toBe(true);
    // Outcomes: every trade wins, so both VaRs are positive; the
    // equity only rises, so the pain and ulcer indexes are zero; the
    // position is open on the 50 odd bars between the first entry's
    // fill and the last close.
    const outcomes = out.report.outcomes;
    expect(outcomes?.trade_returns?.var).toBeGreaterThan(0);
    expect(outcomes?.equity_returns.var).toBeGreaterThanOrEqual(0);
    expect(outcomes?.time_in_market).toBeCloseTo(5000 / 110, 10);
    expect(outcomes?.pain_index).toBe(0);
    expect(outcomes?.ulcer_index).toBe(0);
    expect(isStrategyReport(out)).toBe(true);
  });

  it('charges commission and slippage and fills on the close', () => {
    const props = demoProps(
      {
        initial_capital: 1000,
        commission_type: 'strategy.commission.cash_per_order',
        commission_value: 2,
        slippage: 100,
        process_orders_on_close: true,
      },
      0.01
    );
    const out = runDemoStrategy(bars, props, script, CONTEXT);
    // Day 0's long fills at its close plus one point of slippage.
    expect(out.fills[0]).toMatchObject({bar: 0, price: 101, qty: 1});
    expect(out.report.all.commission).toBe(8);
    expect(out.pending).toEqual([]);
  });

  it('sizes by percent of equity and keeps waiting orders', () => {
    const props = demoProps(
      {
        initial_capital: 1000,
        default_qty_type: 'percent_of_equity',
        default_qty_value: 50,
      },
      0.01
    );
    const out = runDemoStrategy(
      bars,
      props,
      i => (i === 4 ? [{action: 'long', id: 'Late'}] : []),
      CONTEXT
    );
    expect(out.fills).toEqual([]);
    expect(out.pending).toHaveLength(1);
    expect(out.pending[0]).toMatchObject({id: 'Late', kind: 'entry'});
    expect(out.pending[0]?.qty).toBeCloseTo(500 / 106);
    expect(isStrategyReport(out)).toBe(true);
  });

  it('turns away entries beyond pyramiding and margin', () => {
    const props = demoProps({initial_capital: 50, pyramiding: 1}, 0.01);
    const out = runDemoStrategy(
      bars,
      props,
      () => [{action: 'long', id: 'L'}],
      CONTEXT
    );
    // One contract at 100 needs 100 of margin against 50 of equity.
    expect(out.fills).toEqual([]);
    const half = demoProps(
      {initial_capital: 1000, margin_long: 50, pyramiding: 2},
      0.01
    );
    const twice = runDemoStrategy(
      bars,
      half,
      () => [{action: 'long', id: 'L'}],
      CONTEXT
    );
    expect(twice.fills).toHaveLength(2);
    expect(twice.report.max_margin_used).toBeGreaterThan(0);
  });

  it('reads Pine v5 and v6 defaults', () => {
    expect(demoProps({}, 0.5)).toMatchObject({
      initial_capital: 1_000_000,
      qty_type: 'fixed',
      margin_long: 100,
      mintick: 0.5,
      nearest_exit: true,
    });
    expect(demoProps({pine_version: 5, currency: 'currency.EUR'}, 0)).toEqual(
      expect.objectContaining({margin_long: 0, mintick: 0.01, currency: 'EUR'})
    );
  });
});

/**
 * Returns `n` DEMO-like daily candles of a wave.
 * @param n Candles.
 * @return Candles.
 */
function candles(n: number): Candle[] {
  return Array.from({length: n}, (_, i) => {
    const price = 100 + Math.sin(i / 6) * 10;
    const candle: Candle = {
      instrument_id: 'mock:perp:BTCUSD',
      timeframe: '1d',
      start_ms: i * DAY,
      end_ms: (i + 1) * DAY,
      open: (price - 0.5).toFixed(4),
      high: (price + 2).toFixed(4),
      low: (price - 2).toFixed(4),
      close: price.toFixed(4),
      base_volume: '1',
      is_final: true,
      revision: 0,
      source: 'DEMO',
      feed_state: 'DEMO',
      received_at_ms: (i + 1) * DAY,
    };
    return candle;
  });
}

describe('runDemoSample', () => {
  it('crosses averages both ways and honours property overrides', () => {
    const base = runDemoSample({
      instrumentId: 'mock:perp:BTCUSD',
      tf: '1d',
      candles: candles(200),
      inputs: {fast: 3, slow: 8},
      properties: null,
      mintick: 0.5,
    });
    const strategy = base.pine?.strategy;
    expect(isStrategyReport(strategy)).toBe(true);
    if (!isStrategyReport(strategy)) return;
    expect(strategy.report.long.total_trades).toBeGreaterThan(0);
    expect(strategy.report.short.total_trades).toBeGreaterThan(0);
    expect(strategy.report.properties.props.initial_capital).toBe(10_000);
    expect(base.plots.map(p => p.name)).toEqual(['Fast', 'Slow']);
    const changed = runDemoSample({
      instrumentId: 'mock:perp:BTCUSD',
      tf: '1d',
      candles: candles(200),
      inputs: {fast: 3, slow: 8},
      properties: {initial_capital: 5000, default_qty_type: 'fixed'},
      mintick: 0.5,
    }).pine?.strategy;
    expect(isStrategyReport(changed)).toBe(true);
    if (!isStrategyReport(changed)) return;
    expect(changed.report.initial_capital).toBe(5000);
    expect(changed.report.properties.props.qty_type).toBe('fixed');
  });

  it('runs through the DEMO strategy client', async () => {
    const client = new DemoStrategyClient({now: () => 1_790_000_000_000});
    const result = await client.backtestStrategy(DEMO_SAMPLE_STRATEGY_ID, {
      instrument_id: 'mock:perp:BTCUSD',
      tf: '1h',
      limit: 300,
      strategy_properties: {initial_capital: 2500},
    });
    expect(result.bars_count).toBe(300);
    expect(isStrategyReport(result.pine?.strategy)).toBe(true);
    expect(result.metrics.initial_capital).toBe(2500);
  });
});
