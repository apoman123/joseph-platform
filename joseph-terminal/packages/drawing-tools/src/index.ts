/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview First-party drawing tools. Each tool lives in its own
 * directory and is also available as a subpath export
 * (`@joseph/drawing-tools/trendline`). Removing a tool from
 * `FIRST_PARTY_TOOLS` hides it; saved drawings stay readable as
 * unsupported placeholders.
 */

import type {ToolPlugin} from '@joseph/drawing-core';
import {abcdPatternTool} from './abcd-pattern';
import {anchoredVwapTool} from './anchored-vwap';
import {arcTool} from './arc';
import {arrowTool} from './arrow';
import {arrowMarkDownTool, arrowMarkUpTool} from './arrow-mark';
import {brushTool} from './brush';
import {calloutTool} from './callout';
import {circleTool} from './circle';
import {crossLineTool} from './cross-line';
import {curveTool} from './curve';
import {datePriceRangeTool, dateRangeTool} from './date-range';
import {elliottCorrectionTool} from './elliott-correction';
import {elliottImpulseTool} from './elliott-impulse';
import {elliottTriangleTool} from './elliott-triangle';
import {ellipseTool} from './ellipse';
import {extendedLineTool} from './extended-line';
import {fibCirclesTool} from './fib-circles';
import {fibExtensionTool} from './fib-extension';
import {fibRetracementTool} from './fib-retracement';
import {fibTimeZonesTool} from './fib-time-zones';
import {flatTopBottomTool} from './flat-top-bottom';
import {gannBoxTool} from './gann-box';
import {gannFanTool} from './gann-fan';
import {headAndShouldersTool} from './head-and-shoulders';
import {highlighterTool} from './highlighter';
import {horizontalLineTool} from './horizontal-line';
import {horizontalRayTool} from './horizontal-ray';
import {longPositionTool} from './long-position';
import {parallelChannelTool} from './parallel-channel';
import {
  modifiedSchiffPitchforkTool,
  pitchforkTool,
  schiffPitchforkTool,
} from './pitchfork';
import {polylineTool} from './polyline';
import {priceLabelTool} from './price-label';
import {priceRangeTool} from './price-range';
import {rayTool} from './ray';
import {rectangleTool} from './rectangle';
import {regressionChannelTool} from './regression-channel';
import {rotatedRectangleTool} from './rotated-rectangle';
import {shortPositionTool} from './short-position';
import {textTool} from './text';
import {infoLineTool, trendlineTool} from './trendline';
import {triangleTool} from './triangle';
import {trianglePatternTool} from './triangle-pattern';
import {verticalLineTool} from './vertical-line';
import {
  anchoredVolumeProfileTool,
  fixedRangeVolumeProfileTool,
} from './volume-profile';
import {xabcdPatternTool} from './xabcd-pattern';
import {zoneBoxTool} from './zone-box';
import {LEGACY_ALIAS_TOOLS} from './legacy-aliases';
import {REFERENCE_TOOLS, REPLACED_REFERENCE_KINDS} from './reference';

export {
  abcdPatternTool,
  anchoredVolumeProfileTool,
  anchoredVwapTool,
  arcTool,
  arrowMarkDownTool,
  arrowMarkUpTool,
  arrowTool,
  brushTool,
  calloutTool,
  circleTool,
  crossLineTool,
  curveTool,
  datePriceRangeTool,
  dateRangeTool,
  elliottCorrectionTool,
  elliottImpulseTool,
  elliottTriangleTool,
  ellipseTool,
  extendedLineTool,
  fibCirclesTool,
  fibExtensionTool,
  fibRetracementTool,
  fibTimeZonesTool,
  fixedRangeVolumeProfileTool,
  flatTopBottomTool,
  gannBoxTool,
  gannFanTool,
  headAndShouldersTool,
  highlighterTool,
  horizontalLineTool,
  horizontalRayTool,
  infoLineTool,
  longPositionTool,
  modifiedSchiffPitchforkTool,
  parallelChannelTool,
  pitchforkTool,
  polylineTool,
  priceLabelTool,
  priceRangeTool,
  rayTool,
  rectangleTool,
  regressionChannelTool,
  rotatedRectangleTool,
  schiffPitchforkTool,
  shortPositionTool,
  textTool,
  trendlineTool,
  trianglePatternTool,
  triangleTool,
  verticalLineTool,
  xabcdPatternTool,
  zoneBoxTool,
};

/**
 * Tools shipped with the terminal, in toolbar order (grouped). Anchored
 * VWAP and the regression channel are engine-backed: they request their
 * values from the market engine (`/v1/indicators/series`) and only draw
 * them; nothing is computed in the browser.
 */
export const FIRST_PARTY_TOOLS: readonly ToolPlugin[] = [
  trendlineTool,
  rayTool,
  extendedLineTool,
  horizontalLineTool,
  horizontalRayTool,
  verticalLineTool,
  parallelChannelTool,
  pitchforkTool,
  schiffPitchforkTool,
  modifiedSchiffPitchforkTool,
  infoLineTool,
  crossLineTool,
  flatTopBottomTool,
  rectangleTool,
  zoneBoxTool,
  polylineTool,
  ellipseTool,
  circleTool,
  triangleTool,
  rotatedRectangleTool,
  arcTool,
  curveTool,
  fibRetracementTool,
  fibExtensionTool,
  fibTimeZonesTool,
  fibCirclesTool,
  gannFanTool,
  gannBoxTool,
  xabcdPatternTool,
  abcdPatternTool,
  headAndShouldersTool,
  elliottImpulseTool,
  elliottCorrectionTool,
  elliottTriangleTool,
  trianglePatternTool,
  longPositionTool,
  shortPositionTool,
  priceRangeTool,
  dateRangeTool,
  datePriceRangeTool,
  anchoredVwapTool,
  regressionChannelTool,
  fixedRangeVolumeProfileTool,
  anchoredVolumeProfileTool,
  textTool,
  arrowTool,
  brushTool,
  highlighterTool,
  calloutTool,
  priceLabelTool,
  arrowMarkUpTool,
  arrowMarkDownTool,
];

export {
  REFERENCE_TOOLS,
  REFERENCE_PREFIX,
  REPLACED_REFERENCE_KINDS,
  isReferenceDocument,
  referenceFactoryStyle,
} from './reference';
export {
  LEGACY_ALIAS_TOOLS,
  contractColor,
  legacyAlias,
  referenceView,
} from './legacy-aliases';

/**
 * Every tool the Terminal registers: the first-party tools, the reference
 * bridge (less the kinds first-party tools replaced) and the hidden
 * aliases that open drawings stored under the replaced reference ids.
 */
export const TERMINAL_TOOLS: readonly ToolPlugin[] = [
  ...FIRST_PARTY_TOOLS,
  ...REFERENCE_TOOLS,
  ...LEGACY_ALIAS_TOOLS,
];

/**
 * First-party tools the toolbar shows next to the reference tools: the
 * ones that replaced reference kinds, and the zone box. (Engine-backed
 * tools are shown too; the toolbar finds them by their series request.)
 */
export const TOOLBAR_FIRST_PARTY_IDS: ReadonlySet<string> = new Set([
  ...Object.values(REPLACED_REFERENCE_KINDS),
  'zone-box',
]);
