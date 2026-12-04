// SPDX-License-Identifier: AGPL-3.0-only

const periods = ['1D', '1W', '1M', '3M', '6M', 'YTD', '1Y'];
const limits = [3, 6, 10, 20, 25, 30, 30];
const bitcoin = 'binance:spot:BTCUSDT';
const elements = Object.fromEntries(
  Array.from(document.querySelectorAll('[id]')).map(element => [
    element.id,
    element,
  ])
);

let wasm;
let boards;
let settings;
let sector = null;
let selectedTile = null;
let chartSession = null;

/**
 * Fetches JSON from a same-origin path and throws a displayable API error.
 * @param {string} path Relative endpoint URL.
 * @param {AbortSignal=} signal Optional cancellation signal.
 * @return {!Promise<*>} Parsed response body.
 */
async function getJson(path, signal) {
  const response = await fetch(path, {signal});
  const body = await response.json();
  if (!response.ok) {
    throw new Error(body.message ?? `HTTP ${response.status}`);
  }
  return body;
}

/**
 * Builds a DOM node with an optional text label and class.
 * @param {string} tag HTML tag name.
 * @param {string=} text Optional plain text.
 * @param {string=} className Optional CSS class.
 * @return {!HTMLElement} Detached node.
 */
function node(tag, text = '', className = '') {
  const element = document.createElement(tag);
  element.textContent = text;
  element.className = className;
  return element;
}

/**
 * Formats a percentage value for the chart, tooltip, and accessibility labels.
 * @param {?number} change Percent units, or null if history is insufficient.
 * @return {string} Signed percentage or unavailable label.
 */
function percent(change) {
  return change === null
    ? 'Unavailable'
    : new Intl.NumberFormat('en', {
        signDisplay: 'exceptZero',
        maximumFractionDigits: 2,
      }).format(change) + '%';
}

/**
 * Maps returns to CSS colors according to the selected legend saturation.
 * @param {?number} change Percent units, or null if history is insufficient.
 * @param {number} limit Positive saturation limit in percent units.
 * @return {string} CSS color.
 */
function color(change, limit) {
  if (!change) return 'var(--neutral)';
  const strength = Math.round(Math.min(Math.abs(change) / limit, 1) * 100);
  return `color-mix(in srgb, var(--${change > 0 ? 'gain' : 'loss'}) ${strength}%, var(--neutral))`;
}

/**
 * Groups market tiles and applies the documented capitalization fallback.
 * @param {!Array<!Object>} tiles Fixture tiles carrying sector and nullable weight.
 * @return {{groups: !Array<!Object>, equal: boolean}} Groups with normalized tile weights.
 */
function groupTiles(tiles) {
  const known = tiles.filter(({weight}) => weight > 0);
  const equal = known.length < tiles.length / 2;
  const smallest = known.length
    ? Math.min(...known.map(({weight}) => weight))
    : 1;
  const grouped = Map.groupBy(tiles, ({sector}) => sector);
  const groups = Array.from(grouped, ([name, members]) => {
    const weighted = members.map(tile => ({
      ...tile,
      size: equal ? 1 : (tile.weight ?? smallest),
    }));
    return {
      name,
      tiles: weighted,
      size: weighted.reduce((sum, tile) => sum + tile.size, 0),
    };
  });
  return {groups, equal};
}

/**
 * Positions an element using the Rust treemap rectangle coordinates.
 * @param {!HTMLElement} element Absolutely positioned element.
 * @param {!Float64Array} bound Four pixel coordinates [left, top, width, height].
 */
function position(element, bound) {
  const [left, top, width, height] = bound;
  Object.assign(element.style, {
    left: `${left}px`,
    top: `${top}px`,
    width: `${width}px`,
    height: `${height}px`,
  });
}

/**
 * Zooms to the named sector, or returns to the board when next is null.
 * @param {?string} next Sector label in the displayed board, or null.
 * @param {boolean=} focus Whether to restore focus to the board navigation.
 */
function zoom(next, focus = true) {
  const previous = sector;
  sector = next;
  renderBoard();
  if (!focus) return;
  if (next) {
    elements.back.focus();
  } else {
    const headers = document.querySelectorAll('[data-sector]');
    Array.from(headers)
      .find(header => header.dataset.sector === previous)
      ?.focus();
  }
}

/** Draws the selected board, updating controls and resetting any tooltip. */
function renderBoard() {
  if (elements.overview.hidden) return;
  const board = boards[elements.market.value];
  const index = elements.period.selectedIndex;
  const {groups, equal} = groupTiles(board.tiles);
  const limit = limits[index];
  elements.back.hidden = !sector;
  elements.universe.textContent = `${board.universe} · ${equal ? 'Equal weight' : elements.market.value === 'crypto' ? '24h quote volume' : 'Market capitalization'}`;
  elements.legend.replaceChildren(
    ...[
      -limit,
      (-2 * limit) / 3,
      -limit / 3,
      0,
      limit / 3,
      (2 * limit) / 3,
      limit,
    ].map(change => {
      const stop = node('li', percent(change));
      stop.style.background = color(change, limit);
      return stop;
    })
  );

  const focused = elements.board.contains(document.activeElement)
    ? (document.activeElement.dataset.tile ??
      document.activeElement.dataset.sector)
    : null;
  elements.board.replaceChildren();
  elements.overflow.replaceChildren();
  elements.overflow.hidden = true;
  elements['tile-tooltip'].hidden = true;
  const visible = sector ? groups.filter(({name}) => name === sector) : groups;
  const width = elements.board.clientWidth;
  const height = elements.board.clientHeight;
  const dimensions = wasm.treemap_layout(
    Float64Array.from(visible, ({size}) => size),
    width,
    height
  );
  const drawable = [];
  visible.forEach((group, index) => {
    const [, , w, h] = dimensions.subarray(index * 4, index * 4 + 4);
    if (!sector && (w < 88 || h < 66)) {
      const button = node('button', group.name);
      button.dataset.sector = group.name;
      button.addEventListener('click', () => zoom(group.name));
      elements.overflow.append(button);
      elements.overflow.hidden = false;
    } else {
      drawable.push(group);
    }
  });
  const rectangles = wasm.treemap_layout(
    Float64Array.from(drawable, ({size}) => size),
    width,
    height
  );
  drawable.forEach((group, i) => {
    renderSector(
      group,
      index,
      limit,
      board.currency,
      rectangles.subarray(i * 4, i * 4 + 4)
    );
  });
  if (focused) {
    const candidate = document.querySelectorAll('[data-tile], [data-sector]');
    Array.from(candidate)
      .find(
        element => (element.dataset.tile ?? element.dataset.sector) === focused
      )
      ?.focus();
  }
}

/**
 * Renders one sector rectangle with a zoom control and accessible tiles.
 * @param {!Object} group Sector name, size and weighted fixture tiles.
 * @param {number} period Index of the selected return window.
 * @param {number} limit Positive legend saturation in percent units.
 * @param {string} currency ISO quote currency or USDT.
 * @param {!Float64Array} rect Sector pixel rectangle.
 */
function renderSector(group, period, limit, currency, rect) {
  const box = node('section', '', 'sector');
  position(box, rect);
  const colored = group.tiles.filter(({change}) => change[period] !== null);
  const weight = colored.reduce((sum, tile) => sum + tile.size, 0);
  const average = weight
    ? colored.reduce((sum, tile) => sum + tile.size * tile.change[period], 0) /
      weight
    : null;
  const title = node(
    'button',
    `${group.name} · ${percent(average)}`,
    'sector-title'
  );
  title.title = sector ? 'Back to all sectors' : `Zoom into ${group.name}`;
  title.dataset.sector = group.name;
  title.addEventListener('click', () => zoom(sector ? null : group.name));
  const tiles = node('div', '', 'tiles');
  const boxes = wasm.treemap_layout(
    Float64Array.from(group.tiles, ({size}) => size),
    Math.max(1, rect[2] - 2),
    Math.max(1, rect[3] - 30)
  );
  group.tiles.forEach((tile, i) => {
    const bounds = boxes.subarray(i * 4, i * 4 + 4);
    const button = node('button', tile.ticker, 'tile');
    if (bounds[2] >= 135 && bounds[3] >= 110) {
      button.classList.add('tile-roomy');
    }
    button.dataset.tile = tile.ticker;
    const change = tile.change[period];
    const label = `${tile.ticker} · ${percent(change)} · Open chart`;
    button.setAttribute('aria-label', label);
    button.style.background = color(change, limit);
    if (bounds[2] >= 45 && bounds[3] >= 40) {
      button.append(node('span', percent(change), 'change'));
    }
    position(button, bounds);
    button.addEventListener('pointerenter', () =>
      showTooltip(button, tile, currency, change)
    );
    button.addEventListener('focus', () =>
      showTooltip(button, tile, currency, change)
    );
    button.addEventListener('pointerleave', () => {
      if (document.activeElement !== button)
        elements['tile-tooltip'].hidden = true;
    });
    button.addEventListener('blur', () => {
      elements['tile-tooltip'].hidden = true;
    });
    button.addEventListener('click', () => openChart(tile));
    tiles.append(button);
  });
  box.append(title, tiles);
  elements.board.append(box);
}

/**
 * Shows fixture provenance and a sparkline near a hovered or focused tile.
 * @param {!HTMLButtonElement} target Tile to describe.
 * @param {!Object} tile Fixture prices, identity, and sector.
 * @param {string} currency Quote currency label.
 * @param {?number} change The selected period return in percent units or null.
 */
function showTooltip(target, tile, currency, change) {
  const tooltip = elements['tile-tooltip'];
  const size =
    tile.weight === null
      ? 'Weight unavailable'
      : new Intl.NumberFormat('en', {
          notation: 'compact',
          maximumFractionDigits: 1,
        }).format(tile.weight) + ` ${currency}`;
  const spark = node('canvas');
  spark.setAttribute('aria-hidden', 'true');
  tooltip.replaceChildren(
    node('strong', `${tile.name} · ${tile.ticker}`),
    node('p', tile.sector),
    node(
      'p',
      `${tile.price.toLocaleString('en')} ${currency} · ${percent(change)}`
    ),
    node('p', size),
    spark
  );
  tooltip.hidden = false;
  const rect = target.getBoundingClientRect();
  const left = Math.max(
    8,
    Math.min(rect.left, innerWidth - tooltip.offsetWidth - 8)
  );
  const above = rect.top - tooltip.offsetHeight - 6;
  const top = Math.max(
    8,
    above >= 8
      ? above
      : Math.min(rect.bottom + 6, innerHeight - tooltip.offsetHeight - 8)
  );
  Object.assign(tooltip.style, {left: `${left}px`, top: `${top}px`});
  const {context, width, height} = canvasContext(spark);
  const min = Math.min(...tile.spark);
  const max = Math.max(...tile.spark);
  context.strokeStyle = getComputedStyle(spark).getPropertyValue('--accent');
  context.beginPath();
  tile.spark.forEach((close, index) => {
    const x = (width * index) / (tile.spark.length - 1);
    const y =
      2 + (height - 4) * (max === min ? 0.5 : (max - close) / (max - min));
    if (index === 0) context.moveTo(x, y);
    else context.lineTo(x, y);
  });
  context.stroke();
}

/**
 * Switches between the market overview and the selected chart.
 * @param {boolean} show True to display the overview.
 */
function showOverview(show) {
  elements.overview.hidden = !show;
  elements.chart.hidden = show;
  elements['toggle-overview'].setAttribute('aria-expanded', String(show));
  elements['tile-tooltip'].hidden = true;
  if (show) renderBoard();
  else startChart();
}

/**
 * Opens a tile chart, or BTCUSDT when no tile is supplied.
 * @param {?Object=} tile Optional fixture instrument tile.
 */
function openChart(tile = null) {
  selectedTile = tile;
  if (tile?.ticker === 'BTC') elements.instrument.value = bitcoin;
  showOverview(false);
  elements['chart-title'].setAttribute('tabindex', '-1');
  elements['chart-title'].focus();
}

/**
 * Updates canvas intrinsic pixels for device scale, returning CSS-pixel drawing coordinates.
 * @param {!HTMLCanvasElement} canvas Canvas sized with CSS.
 * @return {{context: !CanvasRenderingContext2D, width: number, height: number}} Output surface.
 */
function canvasContext(canvas) {
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  const scale = devicePixelRatio || 1;
  canvas.width = Math.round(width * scale);
  canvas.height = Math.round(height * scale);
  const context = canvas.getContext('2d');
  context.scale(scale, scale);
  return {context, width, height};
}

/** Repaints the currently visible chart using geometry from Rust/Wasm. */
function drawChart() {
  if (elements.chart.hidden || !chartSession) return;
  const {context, width, height} = canvasContext(elements.candles);
  const bars = Array.from(chartSession.bars.values())
    .sort((a, b) => a.start_ms - b.start_ms)
    .slice(-90);
  const plotWidth = Math.max(1, width - 77);
  const plotHeight = Math.max(1, height - 30);
  const values = Float64Array.from(
    bars.flatMap(({start_ms, open, high, low, close}) => [
      start_ms,
      open,
      high,
      low,
      close,
    ])
  );
  const smoothed = elements['chart-style'].value === 'heikin-ashi';
  const project = smoothed ? wasm.heikin_ashi_layout : wasm.candle_layout;
  const last = bars.at(-1);
  const interval = last?.end_ms ? last.end_ms - last.start_ms : 86_400_000;
  const layout = project(values, interval, plotWidth, plotHeight);
  if (!layout.length) {
    elements['last-close'].textContent = '';
    return;
  }
  const [min, max, bodyWidth] = layout;
  context.font = '12px system-ui';
  const theme = getComputedStyle(elements.candles);
  context.strokeStyle = theme.getPropertyValue('--line');
  const axisColor = theme.getPropertyValue('--muted');
  const upColor = theme.getPropertyValue('--chart-up');
  const downColor = theme.getPropertyValue('--chart-down');
  context.fillStyle = axisColor;
  for (let i = 1; i <= 4; i++) {
    const fraction = i / 5;
    const y = plotHeight * fraction;
    context.beginPath();
    context.moveTo(0, y);
    context.lineTo(plotWidth, y);
    context.stroke();
    context.fillText(
      (max - fraction * (max - min)).toLocaleString('en', {
        maximumFractionDigits: 2,
      }),
      plotWidth + 5,
      y + 4
    );
  }
  bars.forEach((bar, index) => {
    const [x, open, high, low, close] = layout.subarray(
      3 + index * 5,
      8 + index * 5
    );
    context.fillStyle = close <= open ? upColor : downColor;
    context.globalAlpha = bar.is_final ? 1 : 0.6;
    context.fillRect(x - 0.5, high, 1, low - high);
    context.fillRect(
      x - bodyWidth / 2,
      Math.min(open, close),
      bodyWidth,
      Math.max(1, Math.abs(close - open))
    );
  });
  context.globalAlpha = 1;
  context.fillStyle = axisColor;
  const stamp = new Date(bars.at(-1).start_ms)
    .toISOString()
    .slice(0, 16)
    .replace('T', ' ');
  context.fillText(`${stamp} UTC`, Math.max(3, plotWidth - 127), height - 8);
  const bar = bars.at(-1);
  elements['last-close'].textContent =
    `${bar.is_final ? 'Close' : 'Last price'} ${bar.close}`;
  elements.candles.setAttribute(
    'aria-label',
    `${elements['chart-title'].textContent} ${smoothed ? 'Heikin-Ashi' : 'candlestick'} chart, ${bars.length} bars. ${elements['last-close'].textContent}.`
  );
}

/**
 * Applies a candle to the session without allowing older open observations
 * to overwrite confirmed bars or newer live observations.
 * @param {!Object} session Active chart session.
 * @param {!Object} bar One v1 candle.
 */
function acceptCandle(session, bar) {
  const prior = session.bars.get(bar.start_ms);
  const stale =
    prior &&
    (prior.is_final
      ? !bar.is_final || prior.revision > bar.revision
      : !bar.is_final &&
        (prior.event_ts_ms ?? prior.received_at_ms) >
          (bar.event_ts_ms ?? bar.received_at_ms));
  if (!stale) session.bars.set(bar.start_ms, bar);
  if (session.bars.size > 160) {
    const oldest = Math.min(...session.bars.keys());
    session.bars.delete(oldest);
  }
}

/**
 * Loads the current chart history while leaving existing series visible on failure.
 * @param {!Object} session Active chart session with a cancellation controller.
 * @param {!Object} params Series identity and HTTP timeframe.
 */
async function refreshHistory(session, params) {
  try {
    const query = new URLSearchParams({...params, limit: '90'});
    const history = await getJson(
      `/v1/candles?${query}`,
      session.controller.signal
    );
    if (chartSession !== session) return;
    history.candles.forEach(bar => acceptCandle(session, bar));
    if (!session.live) {
      elements['chart-source'].textContent = settings.fixture
        ? 'Synthetic Binance fixture · REST history'
        : `Source · ${history.source}`;
      elements['chart-status'].textContent = history.complete
        ? 'History loaded'
        : 'History has gaps';
    }
    drawChart();
  } catch (error) {
    if (
      chartSession === session &&
      !session.controller.signal.aborted &&
      !session.live
    ) {
      elements['chart-status'].textContent = error.message;
    }
  }
}

/**
 * Subscribes to v1 market data and requests a new history snapshot when needed.
 * @param {!Object} session Active chart session.
 * @param {!Object} params Series identity and selected interval.
 */
function connectChart(session, params) {
  const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const socket = new WebSocket(`${scheme}//${location.host}/v1/stream/market`);
  session.socket = socket;
  const channels = [
    {
      channel: 'candles',
      instrument_id: params.instrument_id,
      timeframe: params.tf,
    },
  ];
  socket.onopen = () =>
    socket.send(
      JSON.stringify({
        action: 'subscribe',
        channels,
        last_sequence: session.lastSequence,
      })
    );
  socket.onmessage = ({data}) => {
    if (chartSession !== session || session.controller.signal.aborted) return;
    const event = JSON.parse(data);
    if (event.type === 'candle.updated') {
      session.lastSequence = event.sequence;
      acceptCandle(session, event.payload);
      session.live = event.payload.source.endsWith('.ws');
      elements['chart-source'].textContent = settings.fixture
        ? 'Synthetic Binance fixture'
        : `Source · ${event.payload.source}`;
      if (!session.live && session.interrupted) {
        session.recovered = true;
        elements['chart-status'].textContent = 'Backfill received';
      } else if (session.live) {
        elements['chart-status'].textContent = session.recovered
          ? 'Live · Backfill received'
          : 'Live';
      }
      drawChart();
    } else if (event.type === 'snapshot_required') {
      void refreshHistory(session, params);
      if (event.payload.reason === 'candle stream must be resubscribed') {
        socket.send(JSON.stringify({action: 'subscribe', channels}));
      }
    } else if (event.type === 'error') {
      session.interrupted = true;
      session.live = false;
      elements['chart-status'].textContent =
        `Reconnecting · ${event.payload.message}`;
    }
  };
  socket.onclose = () => {
    if (chartSession !== session || session.controller.signal.aborted) return;
    session.interrupted = true;
    session.live = false;
    elements['chart-status'].textContent = 'Stream disconnected · Reconnecting';
    session.retry = setTimeout(() => connectChart(session, params), 1000);
  };
}

/** Cancels the current chart history fetch and releases any active socket. */
function stopChart() {
  if (!chartSession) return;
  chartSession.controller.abort();
  clearTimeout(chartSession.retry);
  chartSession.socket?.close();
  chartSession = null;
}

/** Creates a fixture tile chart or starts the configured Binance series. */
function startChart() {
  stopChart();
  const isBinance = !selectedTile || selectedTile.ticker === 'BTC';
  const tf = elements.timeframe.value;
  const session = {
    bars: new Map(),
    controller: new AbortController(),
    lastSequence: null,
  };
  chartSession = session;
  elements['chart-controls'].hidden = !isBinance;
  elements['chart-title'].textContent = isBinance
    ? 'BTCUSDT'
    : `${selectedTile.ticker} · ${selectedTile.name}`;
  if (isBinance) {
    const params = {instrument_id: elements.instrument.value, tf};
    elements['chart-source'].textContent = settings.fixture
      ? 'Synthetic Binance fixture'
      : 'Binance';
    elements['chart-status'].textContent = 'Loading history…';
    void refreshHistory(session, params);
    connectChart(session, params);
  } else {
    elements['chart-source'].textContent = 'Synthetic overview fixture';
    elements['chart-status'].textContent = 'Daily candles';
    selectedTile.spark.forEach((close, index) => {
      const start_ms = Date.UTC(2026, 10, 10 + index);
      const open = selectedTile.spark[Math.max(0, index - 1)];
      session.bars.set(start_ms, {
        start_ms,
        close,
        open,
        is_final: true,
        high: Math.max(open, close) * 1.005,
        low: Math.min(open, close) * 0.995,
      });
    });
  }
  drawChart();
}

/** Fetches fixtures, initializes Wasm and wires the browser entry points. */
async function initialize() {
  [boards, settings, wasm] = await Promise.all([
    getJson('/spike/overview'),
    getJson('/spike/config'),
    import('/wasm/terminal_web.js'),
  ]);
  await wasm.default();
  for (const [id, board] of Object.entries(boards)) {
    elements.market.add(new Option(board.label, id));
  }
  elements.market.value = 'us';
  for (const period of periods) elements.period.add(new Option(period));
  elements.market.addEventListener('change', () => zoom(null, false));
  elements.period.addEventListener('change', renderBoard);
  elements.back.addEventListener('click', () => zoom(null));
  elements['toggle-overview'].addEventListener('click', () => {
    if (!elements.overview.hidden) showOverview(false);
    else {
      stopChart();
      showOverview(true);
    }
  });
  elements['open-bitcoin'].addEventListener('click', () => openChart());
  elements.instrument.addEventListener('change', startChart);
  elements.timeframe.addEventListener('change', startChart);
  elements['chart-style'].addEventListener('change', drawChart);
  document.addEventListener('keydown', event => {
    if (event.isComposing || event.defaultPrevented || event.repeat) return;
    if (
      event.altKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.shiftKey &&
      event.code === 'KeyM'
    ) {
      event.preventDefault();
      elements['toggle-overview'].click();
    } else if (
      event.key === 'Escape' &&
      !elements.overview.hidden &&
      !(event.target instanceof HTMLSelectElement)
    ) {
      event.preventDefault();
      if (sector) zoom(null);
      else {
        showOverview(false);
        elements['toggle-overview'].focus();
      }
    }
  });
  new ResizeObserver(renderBoard).observe(elements.board);
  new ResizeObserver(drawChart).observe(elements.candles);
  window.addEventListener('pagehide', stopChart);
  window.addEventListener('pageshow', event => {
    if (event.persisted && !elements.chart.hidden) startChart();
  });
  matchMedia('(prefers-color-scheme: light)').addEventListener(
    'change',
    drawChart
  );
  elements['startup-status'].hidden = true;
  showOverview(true);
}

void initialize().catch(error => {
  elements['startup-status'].textContent =
    `Market overview could not load. ${error.message}`;
});
