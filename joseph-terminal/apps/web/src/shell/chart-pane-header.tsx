/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart pane's header: symbol, venue, price-adjustment,
 * listing, access and timeframe chips, the bar countdown, the market
 * status badge, the link-group and feed-mode controls, the comparison
 * chips, the OHLC status line and the provenance meta row.
 */

'use client';
import {type ChartBar} from '@joseph/chart-core';
import {
  VENUE_NAMES,
  parseInstrumentId,
  type BarCalendar,
  type ChartState,
  type FeedMode,
  type Instrument,
  type PriceAdjustment,
} from '@joseph/contracts';
import {
  type BarCountdown,
  type ReplayState,
  type ResolvedChartSettings,
  formatCountdown,
  timeframeTitle,
} from '@joseph/terminal-shell';
import {X} from 'lucide-react';
import {type ReactElement, type ReactNode} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {type LargeNumberStyle} from './chart-appearance';
import {type CompareEntry} from './chart-pane-hooks';
import {FEED_MODES, LINK_GROUPS, type PaneStatus} from './chart-pane-model';
import {type ChartFeedState} from './feed-status';
import {
  barChangeText,
  formatInstrumentPrice,
  formatUtcTime,
  formatVolume,
} from './format';
import {MarketStatusBadge} from './market-status';
import {type VenueAccess} from './markets';
import {ProvenanceBadge} from './provenance';

/** Props of the chart pane header. */
export interface ChartPaneHeaderProps {
  /** Venue access (delay and missing credentials). */
  access: VenueAccess;
  /** Age of the latest update (ms). */
  ageMs: number;
  /** Session calendar of the instrument. */
  calendar: BarCalendar;
  /** Chart state from the workspace. */
  chart: ChartState;
  /** Chart identity. */
  chartId: string;
  /** Compared instruments with their closes. */
  compare: readonly CompareEntry[];
  /** Countdown of the current bar. */
  countdown: BarCountdown;
  /** Displayed provenance of the pane. */
  effectiveState: ChartFeedState;
  /** Extra header buttons (e.g. open in another window). */
  headerActions?: ReactNode;
  /** Instrument metadata, or null before it arrives. */
  instrument: Instrument | null;
  /** Instrument id of the chart. */
  instrumentId: string;
  /** Market name for the session calendar notices. */
  market: string;
  /** Current time (UTC ms). */
  now: number;
  /** Large-number formatting style. */
  numberStyle: LargeNumberStyle;
  /** Price adjustment of the loaded history, or null. */
  priceAdjustment: PriceAdjustment | null;
  /** Close of the bar before the displayed one, or null. */
  previousClose: number | null;
  /** Whether the instrument is a yield (percent axis). */
  rate: boolean;
  /** Replay state, or null when not replaying. */
  replay: ReplayState | null;
  /** Runtime dispatching the header's actions. */
  runtime: TerminalRuntime;
  /** Bar under the crosshair, or the latest bar. */
  shown: ChartBar | null;
  /** Load status of the pane. */
  status: PaneStatus;
  /** Status line settings with every value resolved. */
  statusLine: ResolvedChartSettings['status_line'];
  /** Returns the display symbol of an instrument id. */
  symbolOf: (id: string) => string;
  /** Chart timeframe. */
  timeframe: ChartState['timeframe'];
}

/**
 * Renders the chart pane header.
 * @param props Header values and controls.
 * @return Header element.
 */
export function ChartPaneHeader({
  access,
  ageMs,
  calendar,
  chart,
  chartId,
  compare,
  countdown,
  effectiveState,
  headerActions,
  instrument,
  instrumentId,
  market,
  now,
  numberStyle,
  priceAdjustment,
  previousClose,
  rate,
  replay,
  runtime,
  shown,
  status,
  statusLine,
  symbolOf,
  timeframe,
}: ChartPaneHeaderProps): ReactElement {
  const {t} = useTranslation('shell');
  const {venue, venueMarketId} = parseInstrumentId(instrumentId);
  const currency = rate ? null : (instrument?.key.quote ?? null);
  const direction = shown && shown.close >= shown.open ? 'j-pos' : 'j-neg';
  const linkIndex = LINK_GROUPS.indexOf(chart.link_group ?? null);
  return (
    <header className="pane__header">
      <div className="pane__title">
        {statusLine.title && (
          <>
            <strong className="pane__symbol" data-testid="pane-symbol">
              {instrument?.display_symbol ?? venueMarketId}
            </strong>
            <span className="pane__chip">{VENUE_NAMES[venue]}</span>
          </>
        )}
        {priceAdjustment && (
          <span
            className="pane__chip"
            data-testid="price-adjustment"
            title={
              priceAdjustment === 'ALL'
                ? t(
                    'Provider-adjusted historical OHLC for splits, dividends and other corporate actions. Volume stays as reported. History can change after later actions; this is not point-in-time data.'
                  )
                : priceAdjustment === 'SPLIT'
                  ? t(
                      'Historical OHLC normalized for stock splits using provider data. Current quotes and order prices remain native.'
                    )
                  : t(
                      'Unadjusted prices. Corporate actions may create visible price gaps.'
                    )
            }
          >
            {priceAdjustment === 'ALL'
              ? t('Adjusted · splits & dividends')
              : priceAdjustment === 'SPLIT'
                ? t('Split adjusted')
                : t('Raw prices')}
          </span>
        )}
        {instrument?.listing_exchange && (
          <span
            className="pane__chip"
            title={
              currency
                ? t('Listed on {{exchange}}, quoted in {{currency}}', {
                    exchange: instrument.listing_exchange,
                    currency,
                  })
                : t('Listed on {{exchange}}', {
                    exchange: instrument.listing_exchange,
                  })
            }
            data-testid="listing-exchange"
          >
            {instrument.listing_exchange}
            {currency ? ` · ${currency}` : ''}
          </span>
        )}
        {access.delay && (
          <span
            className="pane__chip pane__chip--warning"
            data-testid="data-delay"
            title={t(
              '{{delay}}: this deployment receives delayed data for this venue',
              {
                delay: access.delay,
              }
            )}
          >
            {access.delay}
          </span>
        )}
        {access.missingCredentials && (
          <span
            className="pane__chip pane__chip--danger"
            data-testid="missing-credentials"
            title={access.missingCredentials}
          >
            {t('No API key')}
          </span>
        )}
        {rate && (
          <span className="pane__chip" title={t('Published yield in percent')}>
            {t('Yield %')}
          </span>
        )}
        <span className="pane__chip" title={timeframeTitle(timeframe)}>
          {timeframe}
        </span>
        {!replay && status.phase === 'ready' && countdown.kind === 'closes' && (
          <span
            className="pane__chip pane__countdown j-tabular"
            title={
              calendar.continuous
                ? t('Time until this bar closes (UTC calendar)')
                : t(
                    'Time until this bar closes ({{market}} session calendar)',
                    {
                      market,
                    }
                  )
            }
            data-testid="bar-countdown"
          >
            {formatCountdown(countdown.ms)}
          </span>
        )}
        {!calendar.continuous && (
          <MarketStatusBadge calendar={calendar} market={market} nowMs={now} />
        )}
        <button
          type="button"
          className="pane__chip pane__chip--button"
          data-testid="link-group"
          title={t(
            'Link group: linked charts follow each other when sync is on'
          )}
          aria-label={t('{{state}}: change link group', {
            state: chart.link_group
              ? t('Link {{group}}', {group: chart.link_group})
              : t('Unlinked'),
          })}
          onClick={() =>
            void runtime.dispatch({
              type: 'setLinkGroup',
              chartId,
              group: LINK_GROUPS[(linkIndex + 1) % LINK_GROUPS.length] ?? null,
            })
          }
        >
          {chart.link_group
            ? t('Link {{group}}', {group: chart.link_group})
            : t('Unlinked')}
        </button>
        <label className="sr-only" htmlFor={`feed-mode-${chartId}`}>
          {t('Feed mode')}
        </label>
        <select
          id={`feed-mode-${chartId}`}
          className="pane__feed"
          value={chart.feed_mode === 'REPLAY' ? 'AUTO' : chart.feed_mode}
          title={t('Requested market-data transport')}
          // The options are exactly `FEED_MODES`.
          onChange={event =>
            void runtime.dispatch({
              type: 'setFeedMode',
              chartId,
              feedMode: event.target.value as FeedMode,
            })
          }
        >
          {FEED_MODES.map(([mode, label]) => (
            <option key={mode} value={mode}>
              {t(label)}
            </option>
          ))}
        </select>
        {compare.map(entry => (
          <span
            key={entry.instrumentId}
            className="pane__compare"
            style={{borderColor: entry.color, color: entry.color}}
            data-testid={`compare-chip-${entry.instrumentId}`}
            title={entry.error ?? t('Compared on the left % axis')}
          >
            {symbolOf(entry.instrumentId)}
            {entry.error ? t(' (unavailable)') : ''}
            <button
              type="button"
              aria-label={t('Stop comparing {{symbol}}', {
                symbol: symbolOf(entry.instrumentId),
              })}
              onClick={() =>
                void runtime.dispatch({
                  type: 'setCompare',
                  chartId,
                  instrumentIds: (chart.compare ?? []).filter(
                    id => id !== entry.instrumentId
                  ),
                })
              }
            >
              <X size={11} aria-hidden="true" />
            </button>
          </span>
        ))}
      </div>
      <dl
        className="pane__ohlc j-tabular"
        data-testid="status-line"
        aria-label={
          rate
            ? t('Open, high, low, close')
            : t('Open, high, low, close and volume')
        }
      >
        {(statusLine.ohlc
          ? (['open', 'high', 'low', 'close'] as const)
          : []
        ).map(key => (
          <div key={key}>
            <dt>{key.charAt(0).toUpperCase()}</dt>
            <dd className={key === 'close' ? direction : undefined}>
              {shown
                ? formatInstrumentPrice(String(shown[key]), instrument)
                : '—'}
            </dd>
          </div>
        ))}
        {statusLine.change && (
          <div
            data-testid="bar-change"
            title={t('Change of the selected bar against the previous close')}
          >
            <dt className="sr-only">{t('Change')}</dt>
            <dd className={direction}>
              {barChangeText(shown, previousClose, instrument)}
            </dd>
          </div>
        )}
        {!rate && statusLine.volume && (
          <div
            data-testid="bar-volume"
            title={t(
              'Volume of the selected bar; follows the crosshair and replay cursor'
            )}
          >
            <dt>V</dt>
            <dd aria-label={t('Bar volume')}>
              {formatVolume(shown?.volume, instrument, numberStyle)}
            </dd>
          </div>
        )}
      </dl>
      <div className="pane__meta">
        {headerActions}
        <ProvenanceBadge state={effectiveState} ageMs={ageMs} />
        {status.lastUpdateMs !== null && (
          <span className="pane__asof j-tabular">
            {`${t('as of')} ${formatUtcTime(status.lastUpdateMs, true)}`}
          </span>
        )}
      </div>
    </header>
  );
}
