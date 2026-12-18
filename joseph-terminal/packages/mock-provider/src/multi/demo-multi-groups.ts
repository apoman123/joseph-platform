/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO instrument-group catalogue: the seven preset groups
 * of the Rust resolver (`crates/instrument-groups/src/groups.rs`) with
 * synthetic DEMO memberships. Where a preset's rule needs live venue or
 * market-cap data the real resolver reads, DEMO substitutes its mock
 * securities; `treasury-rates` resolves to the empty list because DEMO
 * has no rate series.
 */

/** One DEMO preset group definition. */
export interface DemoGroupDef {
  /** Stable preset id such as `crypto-top-n`. */
  group_id: string;
  /** Human-readable name. */
  name: string;
  /** One line on what the group covers. */
  description: string;
  /** How membership resolves. */
  rule_kind:
    | 'static_ids'
    | 'top_n_by_market_cap'
    | 'index_constituents'
    | 'asset_class_filter';
  /** The rule snapshot the resolver answers with, straight from Rust. */
  rule: Record<string, unknown>;
  /** DEMO membership the resolver substitutes for the real rule. */
  members: readonly string[];
  /** Default top-N cap of a top-N preset, when it has one. */
  default_top_n?: number;
}

/** The three crypto majors of the `crypto-majors` preset. */
const CRYPTO_MAJORS = [
  'binance:spot:BTCUSDT',
  'binance:spot:ETHUSDT',
  'binance:spot:SOLUSDT',
];

/** DEMO's stand-in equity set for the index- and venue-filter presets. */
const DEMO_EQUITIES = [
  'mock:stock:ACME',
  'mock:etf:TLTD',
  'mock:stock:9901',
  'mock:etf:00999B',
];

/** DEMO's perpetual set. */
const DEMO_PERPS = ['mock:perp:BTCUSD', 'mock:perp:ETHUSD', 'mock:perp:SOLUSD'];

/**
 * Every DEMO preset group, in the crate's declaration order.
 */
export const DEMO_GROUP_DEFS: readonly DemoGroupDef[] = [
  {
    group_id: 'crypto-majors',
    name: 'Crypto majors',
    description:
      "BTC, ETH and SOL spot on Binance — the platform's fixed majors set.",
    rule_kind: 'static_ids',
    rule: {kind: 'static_ids', ids: [...CRYPTO_MAJORS]},
    members: CRYPTO_MAJORS,
  },
  {
    group_id: 'crypto-top-n',
    name: 'Crypto top N',
    description:
      'The N largest crypto instruments by market cap; N defaults to 50 and can be overridden per request.',
    rule_kind: 'top_n_by_market_cap',
    rule: {kind: 'top_n_by_market_cap', default_n: 50},
    members: CRYPTO_MAJORS,
    default_top_n: 50,
  },
  {
    group_id: 'sp500',
    name: 'S&P 500',
    description:
      'The supplied S&P 500 constituent set, intersected with the live instrument list.',
    rule_kind: 'index_constituents',
    rule: {kind: 'index_constituents'},
    members: DEMO_EQUITIES,
  },
  {
    group_id: 'us-equities',
    name: 'US equities',
    description: 'Equities listed on the US exchanges (nasdaq, nyse, cboe).',
    rule_kind: 'asset_class_filter',
    rule: {
      kind: 'asset_class_filter',
      asset_classes: ['EQUITY'],
      market_types: ['stock', 'etf'],
      venues: ['nasdaq', 'nyse', 'cboe'],
    },
    members: ['mock:stock:ACME', 'mock:etf:TLTD'],
  },
  {
    group_id: 'tw-equities',
    name: 'TW equities',
    description: 'Equities listed on the TW exchanges (twse, tpex).',
    rule_kind: 'asset_class_filter',
    rule: {
      kind: 'asset_class_filter',
      asset_classes: ['EQUITY'],
      market_types: ['stock', 'etf'],
      venues: ['twse', 'tpex'],
    },
    members: ['mock:stock:9901', 'mock:etf:00999B'],
  },
  {
    group_id: 'perps',
    name: 'Perpetuals',
    description:
      'Every perpetual-future instrument across all crypto venues.',
    rule_kind: 'asset_class_filter',
    rule: {
      kind: 'asset_class_filter',
      asset_classes: [],
      market_types: ['perp'],
      venues: [],
    },
    members: DEMO_PERPS,
  },
  {
    group_id: 'treasury-rates',
    name: 'Treasury rates',
    description:
      'Published treasury rate series (non-tradable rate instruments).',
    rule_kind: 'asset_class_filter',
    rule: {
      kind: 'asset_class_filter',
      asset_classes: [],
      market_types: ['rate'],
      venues: ['treasury'],
    },
    members: [],
  },
];

/**
 * Resolves one DEMO group to its membership: a top-N preset slices to the
 * handed cap (or its default), every other preset returns its members.
 * @param def The group definition.
 * @param topN The membership cap handed to the resolver, or null.
 * @return Member ids in the group's order.
 */
export function demoGroupMembers(
  def: DemoGroupDef,
  topN: number | null
): string[] {
  if (def.default_top_n === undefined) return [...def.members];
  return [...def.members].slice(0, topN ?? def.default_top_n);
}