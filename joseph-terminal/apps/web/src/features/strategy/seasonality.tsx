/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's seasonality analytics, the Joseph
 * extension beyond TradingView: when the run made and lost its money.
 * The realized profit and loss by month and year as a calendar heatmap,
 * by weekday as bars around a zero line, and the entry grid of profit
 * and loss by entry hour and weekday — the cross-tab of entry time and
 * outcome.
 */

'use client';
import type {
  BacktestSeasonality,
  BacktestSeasonEntryCell,
  BacktestSeasonMonth,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import {formatMoney} from './report-model';
import styles from './report.module.css';

/** Calendar month names, January first. */
const MONTH_NAMES = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
] as const;

/** Weekday names, Sunday first, like the report's weekday buckets. */
const WEEKDAY_NAMES = [
  'Sun',
  'Mon',
  'Tue',
  'Wed',
  'Thu',
  'Fri',
  'Sat',
] as const;

/** Props of the seasonality panel. */
export interface SeasonalityProps {
  /** The report's seasonality analytics, null without closed trades. */
  seasonality: BacktestSeasonality | null;
  /** Account currency code. */
  currency: string;
}

/**
 * Returns the inline background of one heatmap cell: the profit token
 * (--bid) or the loss token (--ask) mixed with transparency by the
 * cell's share of the largest absolute cell, blank for zero.
 * @param value Net profit of the cell.
 * @param max Largest absolute net profit of the view.
 * @return CSS background, or undefined for an empty cell.
 */
function cellColor(value: number, max: number): string | undefined {
  if (value === 0 || max <= 0) return undefined;
  const share = Math.max(14, Math.round((Math.abs(value) / max) * 100));
  const token = value > 0 ? 'var(--bid)' : 'var(--ask)';
  return `color-mix(in srgb, ${token} ${share}%, transparent)`;
}

/**
 * Returns the tooltip of one profit-and-loss bucket.
 * @param when When the bucket sits (a month, a weekday, an hour slot).
 * @param net Net profit.
 * @param trades Trade count.
 * @param winners Winner count.
 * @param currency Account currency code.
 * @return Tooltip text.
 */
function bucketTitle(
  when: string,
  net: number,
  trades: number,
  winners: number,
  currency: string
): string {
  return trades === 1
    ? translate(
        '{{when}}: {{amount}} over 1 trade, {{winners}} won',
        'features-other',
        {
          when,
          amount: formatMoney(net, currency),
          winners,
        }
      )
    : translate(
        '{{when}}: {{amount}} over {{count}} trades, {{winners}} won',
        'features-other',
        {
          when,
          amount: formatMoney(net, currency),
          count: trades,
          winners,
        }
      );
}

/**
 * Renders the seasonality analytics: the year tiles, the monthly
 * calendar heatmap, the weekday bars around a zero line and the entry
 * grid of profit and loss by entry hour and weekday. Null analytics
 * render the empty note.
 * @param props The analytics and the currency.
 * @return Element.
 */
export function SeasonalityChart({
  seasonality,
  currency,
}: SeasonalityProps): ReactNode {
  if (!seasonality) {
    return (
      <p className="j-muted" data-testid="seasonality-empty">
        {translate('Not enough data for seasonality.', 'features-other')}
      </p>
    );
  }
  const monthAt = new Map<number, BacktestSeasonMonth>();
  for (const month of seasonality.months) {
    monthAt.set(month.year * 12 + month.month, month);
  }
  const monthMax = seasonality.months.reduce(
    (max, month) => Math.max(max, Math.abs(month.net_profit)),
    0
  );
  const weekMax = seasonality.weekdays.reduce(
    (max, day) => Math.max(max, Math.abs(day.net_profit)),
    1
  );
  const entryAt = new Map<number, BacktestSeasonEntryCell>();
  for (const cell of seasonality.entry) {
    entryAt.set(cell.weekday * 24 + cell.hour, cell);
  }
  const entryMax = seasonality.entry.reduce(
    (max, cell) => Math.max(max, Math.abs(cell.net_profit)),
    0
  );
  const grid: ReactNode[] = [
    <span key="corner" aria-hidden="true" />,
    ...Array.from({length: 24}, (_, hour) => (
      <span
        key={`hour-${hour}`}
        className={styles.seasonGridHour}
        aria-hidden="true"
      >
        {hour % 3 === 0 ? hour : ''}
      </span>
    )),
  ];
  WEEKDAY_NAMES.forEach((name, weekday) => {
    grid.push(
      <span key={`label-${weekday}`} className={styles.seasonGridLabel}>
        {name}
      </span>
    );
    for (let hour = 0; hour < 24; hour += 1) {
      const cell = entryAt.get(weekday * 24 + hour);
      const when = `${name} ${String(hour).padStart(2, '0')}:00 UTC`;
      grid.push(
        <span
          key={`cell-${weekday}-${hour}`}
          className={styles.seasonGridCell}
          style={{background: cellColor(cell?.net_profit ?? 0, entryMax)}}
          title={
            cell
              ? bucketTitle(
                  when,
                  cell.net_profit,
                  cell.trades,
                  cell.winners,
                  currency
                )
              : translate('{{when}}: no trades', 'features-other', {when})
          }
        />
      );
    }
  });
  return (
    <div className={styles.equity} data-testid="seasonality">
      <div className={styles.seasonYears} data-testid="seasonality-years">
        {seasonality.years.map(year => (
          <span key={year.year} className={styles.seasonTile}>
            <b>{year.year}</b> {formatMoney(year.net_profit, currency)}
          </span>
        ))}
      </div>
      <table className={styles.seasonMonths} data-testid="seasonality-months">
        <thead>
          <tr>
            <th aria-label={translate('Year', 'features-other')} />
            {MONTH_NAMES.map(name => (
              <th key={name} scope="col">
                {name}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {seasonality.years.map(year => (
            <tr key={year.year}>
              <th scope="row">{year.year}</th>
              {MONTH_NAMES.map((name, index) => {
                const month = index + 1;
                const cell = monthAt.get(year.year * 12 + month);
                return (
                  <td
                    key={month}
                    style={{
                      background: cellColor(cell?.net_profit ?? 0, monthMax),
                    }}
                    title={
                      cell
                        ? bucketTitle(
                            `${name} ${year.year}`,
                            cell.net_profit,
                            cell.trades,
                            cell.winners,
                            currency
                          )
                        : translate('{{when}}: no trades', 'features-other', {
                            when: `${name} ${year.year}`,
                          })
                    }
                  />
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
      <div
        className={styles.seasonWeekdays}
        data-testid="seasonality-weekdays"
        role="img"
        aria-label={translate(
          'Realized profit and loss by weekday',
          'features-other'
        )}
      >
        {seasonality.weekdays.map(day => (
          <div
            key={day.weekday}
            className={styles.seasonWeekCol}
            title={bucketTitle(
              WEEKDAY_NAMES[day.weekday] ?? '',
              day.net_profit,
              day.trades,
              day.winners,
              currency
            )}
          >
            <div className={styles.seasonWeekHalf}>
              {day.net_profit > 0 && (
                <div
                  className={styles.seasonWeekPos}
                  style={{height: `${(day.net_profit / weekMax) * 100}%`}}
                />
              )}
            </div>
            <div className={styles.seasonWeekHalf}>
              {day.net_profit < 0 && (
                <div
                  className={styles.seasonWeekNeg}
                  style={{height: `${(-day.net_profit / weekMax) * 100}%`}}
                />
              )}
            </div>
            <span className={styles.sub}>{WEEKDAY_NAMES[day.weekday]}</span>
          </div>
        ))}
      </div>
      <div
        className={styles.seasonGrid}
        data-testid="seasonality-entry"
        role="img"
        aria-label={translate(
          'Profit and loss by entry hour and weekday',
          'features-other'
        )}
      >
        {grid}
      </div>
    </div>
  );
}
