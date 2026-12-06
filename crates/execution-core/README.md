# joseph-execution-core

Pure Rust port of the Execution domain of `joseph-execution-engine`
(`joseph_execution/{domain,risk,oms,reconciliation}` and the PAPER venue).
It has no async runtime, HTTP, database, vault-crypto or broker dependency;
side effects go through the synchronous traits in `ports`. The
`execution-engine` service wires storage, HTTP/WS and the vault to these
ports; the crypto venue adapters live in
[`joseph-execution-venues`](../execution-venues/README.md) and broker
adapters are still to come.

## Module map

| Python (`joseph_execution`) | Rust (`joseph_execution_core`) |
| --- | --- |
| `domain/decimals.py` | `decimals` |
| `domain/ids.py` | `ids` (canonical JSON, SHA-256, UUIDv7, client order ids) |
| `domain/enums.py` | `enums` |
| `domain/errors.py` | `error` (`ExecutionError` + `ErrorCode` + `ErrorKind`) |
| `domain/{market,intents,orders,positions,accounts,risk,kill_switch,audit,deployments,equities,identity,signals}.py` | `domain::*` (`signals` lives in `domain::identity`) |
| `domain/tracing.py`, `audit/service.py` | `oms::audit_log` |
| `risk/{limits,context,checks,gateway}.py` | `risk::*` |
| `oms/preview.py` | `oms::preview` |
| `oms/valuation.py`, `oms/equity_inputs.py` | `oms::valuation` |
| `oms/service.py` | `oms::service::Oms` |
| `oms/kill_switch.py` | `oms::kill_switch` |
| `accounts/service.py` (LIVE arming), `oms/deployments.py` (consent) | `oms::live::LiveGate` |
| `reconciliation/service.py` | `reconciliation` |
| `ports/{trading,repositories,services,market}.py` | `ports` |
| in-memory repositories, `adapters/market_static.py` | `memory`, `demo_market` |
| `adapters/paper.py` | `paper::PaperVenue` (with `FaultPlan`) |

## Design notes

- **Decimals.** Money, prices and quantities are `rust_decimal::Decimal`
  and contract decimal strings on the wire (`decimals::fmt` matches
  Python's `fmt`). Stored and served quotients (average fill and entry
  prices, position and preview margins) are computed with
  `decimals::py_div`, `py_mul` and `py_add`, Python's default context:
  every step rounds half-even to 28 significant digits, so both services
  write and return the same text. Plain `Decimal` division keeps 28
  decimal places instead; where it remains (e.g. a price-band deviation
  shown in a risk check's `observed` text) a repeating quotient can differ
  in its last digits.
- **Ports are blocking.** Python awaits adapters with `wait_for`; here an
  adapter reports a timed-out call as `ExecutionError::adapter_timeout`
  (`is_timeout`), a refused-before-send call as `adapter_unavailable`
  (`is_unavailable`, rate limits included). The OMS acts on those kinds
  exactly as Python acts on the exception classes.
- **Transactions.** `Store::transact` commits on `Ok` and rolls back every
  write on `Err`; `MemoryStore` runs the work on a copy of the state.
  `OrderRepository::save` is compare-and-set on the order version.
- **Immutability.** `OrderIntent` has private fields and only getters;
  `OrderIntentRequest::validate` is Python's `__post_init__`.
- **Audit chain.** `domain::audit::chain_hash` is byte-identical to Python
  (sorted-key compact JSON with non-ASCII kept, SHA-256 over
  `prev_hash + body`); payloads are scrubbed of secret-like keys before
  hashing. The trace id is a thread-local (`bind_trace_id`).
- **Errors.** One typed `ExecutionError` carries the contract code, the
  retryable flag, JSON details and the Python class (`ErrorKind`,
  `class_name`).

## Cross-language vectors

`tests/fixtures/python_vectors.json` holds an audit chain, an intent body
hash, a preview token, LIVE arming and consent scope hashes, a position id,
a client order id and decimal formatting, all computed by the Python code.
`tests/cross_language.rs` reproduces each one. Regenerate with:

```sh
cd joseph-execution-engine
uv run python ../crates/execution-core/tests/fixtures/gen_python_vectors.py \
  > ../crates/execution-core/tests/fixtures/python_vectors.json
```

## Test mapping (Python -> Rust)

Integration tests use `tests/harness` (port of `testing/harness.py`: memory
store, manual clock, `DemoMarket`, `PaperVenue`, OMS, kill switch service,
reconciler).

| Python test | Rust test |
| --- | --- |
| `integration/test_oms_flows.py::test_market_order_fills_and_releases_reservation` | `oms_flows::market_order_fills_and_releases_reservation` |
| `...::test_limit_order_rests_then_fills_as_maker` | `oms_flows::limit_order_rests_then_fills_as_maker` |
| `...::test_partial_fills_keep_reservation_until_terminal` | `oms_flows::partial_fills_keep_reservation_until_terminal` |
| `...::test_bracket_children_and_oco` | `oms_flows::bracket_children_and_oco` |
| `...::test_close_never_flips_and_oversized_reduce_is_rejected` | `oms_flows::close_never_flips_and_oversized_reduce_is_rejected` |
| `...::test_full_close_completes_across_partial_fills` | `oms_flows::full_close_completes_across_partial_fills` |
| `...::test_reverse_is_close_then_open` | `oms_flows::reverse_is_close_then_open` |
| `...::test_cancel_resting_and_cancel_fill_race` | `oms_flows::cancel_resting_and_cancel_fill_race` |
| `...::test_amend_version_tick_and_success` | `oms_flows::amend_version_tick_and_success` |
| `...::test_kill_switch_blocks_opening_allows_reduce_and_options` | `oms_flows::kill_switch_blocks_opening_allows_reduce_and_options` |
| `...::test_stale_market_data_blocks_new_exposure` | `oms_flows::stale_market_data_blocks_new_exposure` |
| `...::test_daily_loss_pauses_new_exposure` | `oms_flows::daily_loss_pauses_new_exposure` |
| `...::test_insufficient_margin_and_tenant_isolation` | `oms_flows::insufficient_margin_and_tenant_isolation` |
| `...::test_reconciler_skips_unmanaged_holdings` | `oms_flows::reconciler_skips_unmanaged_holdings` |
| idempotency replay/conflict (`test_api.py` idempotency cases, at OMS level) | `oms_flows::idempotency_key_replays_and_conflicts` |
| preview token required/expired (`test_live_arming.py`, at OMS level) | `oms_flows::live_manual_orders_need_a_matching_preview` |
| audit chain verify (`test_security.py` audit case, at OMS level) | `oms_flows::audit_chain_verifies_after_flows` |
| `chaos/test_fault_injection.py::test_ack_loss_reconciles_without_duplicate_submit` | `chaos::ack_loss_reconciles_without_duplicate_submit` |
| `...::test_timeout_before_acceptance_resubmits_once` | `chaos::timeout_before_acceptance_resubmits_once` |
| `...::test_no_query_capability_requires_manual_intervention` | `chaos::no_query_capability_requires_manual_intervention` |
| `...::test_failing_queries_back_off_then_escalate` | `chaos::failing_queries_back_off_then_escalate` |
| `...::test_worker_crash_after_marking_submitting_is_recovered` | `chaos::worker_crash_after_marking_submitting_is_recovered` |
| `...::test_duplicate_and_reordered_events_apply_once` | `chaos::duplicate_and_reordered_events_apply_once` |
| `...::test_dropped_fill_events_are_recovered_from_status` | `chaos::dropped_fill_events_are_recovered_from_status` |
| `...::test_reconciler_applies_missed_fills_and_flags_mismatch` | `chaos::reconciler_applies_missed_fills_and_flags_mismatch` |
| `...::test_cancel_timeout_is_resolved_by_reconciliation` | `chaos::cancel_timeout_is_resolved_by_reconciliation` |
| `...::test_venue_outage_fails_cleanly_and_rejects_count` | `chaos::venue_outage_fails_cleanly_and_rejects_count` |
| (new) refused-before-send at dispatch | `chaos::adapter_unavailable_at_send_fails_the_order` |
| (new) cancel during unknown ACK | `chaos::cancel_while_unknown_is_refused` |
| (new) bounded resubmits | `chaos::resubmit_budget_is_bounded` |
| `property/test_invariants.py::test_order_invariants_under_random_operations` | `properties::order_invariants_under_random_operations` |
| `...::test_position_quantity_equals_signed_fill_sum` | `properties::position_quantity_equals_signed_fill_sum` |
| `...::test_rounding_never_increases_quantity` | `properties::rounding_never_increases_quantity` |
| `...::test_oms_random_flows_keep_reservations_and_positions_consistent` | `properties::oms_random_flows_keep_reservations_and_positions_consistent` |
| (new) transition table is exhaustive | `properties::no_illegal_transitions` |
| (new) fill replay | `properties::fill_replay_is_idempotent` |
| (new) venue event replay | `properties::venue_event_replay_is_idempotent` |
| (new) Python hash/token vectors | `cross_language::*` |

Unit tests (`tests/common` holds the shared fixtures: TWSE/TPEx/US
instruments, sessions, broker capability tables, a contract-schema
validator). Python test names keep their name in Rust unless shown;
parametrized cases are one table-driven Rust test.

| Python test (`tests/unit/`) | Rust test |
| --- | --- |
| `test_orders.py`: `transition_table_is_exhaustive`, `terminal_states_are_absorbing`, `every_state_has_a_row`, `version_increments_on_each_mutation`, `fill_is_idempotent_by_venue_fill_id`, `fills_complete_order_with_weighted_average`, `overfill_is_rejected`, `fill_during_cancel_pending_stays_pending`, `late_fill_on_terminal_order_keeps_state`, `amend_requires_working_order_and_quantity_above_filled`, `acknowledge_sets_exchange_id`, `contract_shape` | `domain_cases::*` |
| `test_positions_intents.py`: `position_open_increase_and_average`, `position_reduce_realizes_pnl_net_of_fee`, `position_flip_resets_entry`, `position_close_to_flat`, `unrealized_and_margin`, `request_validation`, `request_round_trip_and_body_hash`, `audit_chain_detects_tampering`, `kill_switch_scopes`, `live_consent_binds_scope_and_expiry`, `sizing_validation`, `risk_decision_round_trip`, `decimal_helpers` | `domain_cases::*` |
| `test_positions_intents.py::test_ids` | `domain_cases::ids_are_ordered_and_venue_safe` |
| `test_risk.py`: all 15 tests | `risk_cases::*` |
| `test_equity_risk.py`: all 17 tests | `risk_cases::*` |
| `test_equities_domain.py`: all 21 tests except `test_client_id_helpers` | `equities_cases::*` |
| `test_preview_platform.py`: `normalize_floors_quantity_and_rounds_prices`, `normalize_rejects_zero_quantity`, `book_walk_of_nothing_fills_nothing`, `estimates`, `preview_token_binding_tamper_and_expiry` | `preview_cases::*` |
| `test_adapters.py`: `market_order_fills_at_ask_with_taker_fee`, `duplicate_client_id_is_deduplicated`, `limit_rests_then_fills_as_maker_on_tick`, `partial_fills_on_tick`, `stop_triggers_and_reduce_only_is_enforced`, `post_only_and_ioc_semantics`, `fault_injection`, `cancel_race_reports_fill` | `paper_cases::*` |
| `test_paper_equities.py`: all 13 tests | `paper_cases::*` |
| `test_equity_failure_paths.py::test_paper_maps_market_data_errors_to_unknowns` | `paper_cases::paper_maps_market_data_errors_to_unknowns` |

Skipped unit tests, all of which belong to the `execution-engine` binary:
broker client-id helpers, the AES vault, TOTP step-up, config, log
redaction, Prometheus metrics and the stream hub; the shadow adapter,
the live fail-closed adapters, the HTTP market gateway and the Python
resolver; and the OMS-bootstrap, IBKR-fake and broker-job cases of
`test_equity_failure_paths.py`.

## Not ported yet (execution-engine follow-up)

- Storage: SQLite/PostgreSQL repositories, schema migrations, unique
  constraints and CAS in SQL (`adapters/persistence`).
- HTTP/WS API, MCP tools, user streams, background loops (ticker, outbox
  worker, reconciler, stream supervisor) and per-call submit timeouts.
- Vault envelope encryption and reading legacy Python envelopes
  (`adapters/vault.py`); `memory::PlainVault` only marks fields sealed.
- Real venue and broker adapters, request signing vectors, rate limits,
  private streams (`adapters/venues`, `adapters/brokers`,
  `reconciliation/live_streams.py`), the SHADOW recorder
  (`adapters/shadow.py`) and the fail-closed LIVE resolver.
- Account service flows other than LIVE arming (connect, verify, revoke
  credentials, summaries), deployment create/disable, signal intake
  (`oms/signal_intake.py`), metrics/logging adapters.
