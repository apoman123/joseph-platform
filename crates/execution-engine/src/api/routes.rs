// SPDX-License-Identifier: AGPL-3.0-only
//! HTTP handlers of the system, accounts, trading, risk and deployment
//! routers (ports of `api/routers/*.py`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use joseph_execution_core::decimals;
use joseph_execution_core::domain::deployments::{DeploymentLimits, SizingModel};
use joseph_execution_core::domain::intents::OrderIntentRequest;
use joseph_execution_core::enums::{
    DeploymentMode, IntentSource, KillSwitchScope, OrderState, OrderType,
};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::oms::audit_log::{AuditEntry, AuditLog};
use joseph_execution_core::risk::limits;
use serde_json::{Value, json};

use super::error::{ApiError, FieldError};
use super::validate::{self, models};
use super::{AppState, Auth, Service, blocking};

/// Builds every HTTP route (the user stream is added by the caller).
pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/metrics", get(metrics))
        .route("/v1/accounts", get(list_accounts))
        .route("/v1/accounts/connect/start", post(connect))
        .route("/v1/accounts/{account_id}/verify", post(verify))
        .route("/v1/accounts/{account_id}/revoke", post(revoke))
        .route(
            "/v1/accounts/{account_id}/live-consent",
            post(grant_live_consent).delete(revoke_live_consent),
        )
        .route("/v1/accounts/{account_id}/summary", get(summary))
        .route("/v1/accounts/{account_id}/capabilities", get(capabilities))
        .route("/v1/orders/preview", post(preview))
        .route("/v1/orders/intents", post(submit))
        .route("/v1/orders", get(list_orders))
        .route("/v1/orders/{order_id}/cancel", post(cancel))
        .route("/v1/orders/{order_id}/amend", post(amend))
        .route("/v1/positions", get(list_positions))
        .route(
            "/v1/positions/{position_id}/close-preview",
            post(close_preview),
        )
        .route("/v1/positions/{position_id}/close", post(close))
        .route("/v1/fills", get(list_fills))
        .route("/v1/risk/kill-switch", get(list_switches).post(set_switch))
        .route("/v1/risk/limits", get(get_limits).put(put_limits))
        .route("/v1/audit/events", get(audit_events))
        .route(
            "/v1/deployments",
            get(list_deployments).post(create_deployment),
        )
        .route(
            "/v1/deployments/{deployment_id}/disable",
            post(disable_deployment),
        )
        .route(
            "/v1/deployments/{deployment_id}/live-consent",
            post(deployment_live_consent),
        )
        .route("/internal/v1/signals", post(ingest_signal))
}

/// Handler result: JSON or a contract error.
type ApiResult = Result<Response, ApiError>;

/// Returns `value` as a 200 JSON response.
fn ok(value: Value) -> ApiResult {
    Ok(Json(value).into_response())
}

/// Returns `value` as a JSON response with `status`.
fn with_status(status: StatusCode, value: Value) -> ApiResult {
    Ok((status, Json(value)).into_response())
}

/// Validates `raw` as `model`.
///
/// # Errors
///
/// The 422 validation error.
fn parse(model: &validate::Model, raw: &[u8]) -> Result<Value, ApiError> {
    validate::body(model, raw).map_err(ApiError::validation)
}

/// Returns the text field `key` of a validated `body`.
fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Returns the boolean field `key` of a validated `body`.
fn flag(body: &Value, key: &str) -> bool {
    body.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Returns the optional decimal field `key` of a validated `body`.
///
/// # Errors
///
/// `VALIDATION_FAILED` for an unparsable decimal.
fn opt_decimal(body: &Value, key: &str) -> Result<Option<rust_decimal::Decimal>, ApiError> {
    Ok(decimals::parse_optional(
        body.get(key).and_then(Value::as_str),
    )?)
}

/// Returns the `Idempotency-Key` header of `headers`.
///
/// # Errors
///
/// `VALIDATION_FAILED` when it is missing or empty.
fn idempotency(headers: &HeaderMap) -> Result<String, ApiError> {
    headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            ApiError::from(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "Idempotency-Key header is required",
            ))
        })
}

/// Returns the non-empty query parameter `name`.
fn query_text(query: &HashMap<String, String>, name: &str) -> Option<String> {
    query.get(name).cloned()
}

// ---------------------------------------------------------------------
// System
// ---------------------------------------------------------------------

/// `GET /health`.
async fn health(State(engine): State<AppState>) -> ApiResult {
    ok(json!({
        "status": "ok",
        "service": "joseph-execution-engine",
        "live_trading_enabled": engine.settings.live_trading_enabled,
        "emergency_halt": engine.settings.emergency_halt,
        "market_gateway": engine.settings.market_gateway,
    }))
}

/// `GET /metrics` (service token).
async fn metrics(State(engine): State<AppState>, _service: Service) -> ApiResult {
    Ok((
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        engine.metrics.render(),
    )
        .into_response())
}

// ---------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------

/// `GET /v1/accounts`.
async fn list_accounts(State(engine): State<AppState>, Auth(principal): Auth) -> ApiResult {
    let accounts = blocking(move || engine.accounts.list(&principal)).await?;
    ok(json!({ "accounts": accounts }))
}

/// `POST /v1/accounts/connect/start` (201).
async fn connect(State(engine): State<AppState>, Auth(principal): Auth, raw: Bytes) -> ApiResult {
    let body = parse(&models::connect(), &raw)?;
    let credentials: BTreeMap<String, String> = body
        .get("credentials")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    let summary = blocking(move || {
        engine.accounts.connect_start(
            &principal,
            text(&body, "venue"),
            text(&body, "label"),
            &credentials,
            flag(&body, "withdrawal_permission_disabled"),
        )
    })
    .await?;
    with_status(StatusCode::CREATED, summary)
}

/// `POST /v1/accounts/{account_id}/verify`.
async fn verify(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(account_id): Path<String>,
) -> ApiResult {
    ok(blocking(move || engine.accounts.verify(&principal, &account_id)).await?)
}

/// `POST /v1/accounts/{account_id}/revoke`.
async fn revoke(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(account_id): Path<String>,
) -> ApiResult {
    ok(blocking(move || engine.accounts.revoke(&principal, &account_id)).await?)
}

/// `POST /v1/accounts/{account_id}/live-consent`.
async fn grant_live_consent(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(account_id): Path<String>,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::account_live_consent(), &raw)?;
    ok(blocking(move || {
        engine.accounts.grant_live_consent(
            &principal,
            &account_id,
            text(&body, "step_up_code"),
            flag(&body, "acknowledge_risk"),
            body.get("duration_ms").and_then(Value::as_i64),
        )
    })
    .await?)
}

/// `DELETE /v1/accounts/{account_id}/live-consent`.
async fn revoke_live_consent(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(account_id): Path<String>,
) -> ApiResult {
    ok(blocking(move || engine.accounts.revoke_live_consent(&principal, &account_id)).await?)
}

/// `GET /v1/accounts/{account_id}/summary`.
async fn summary(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(account_id): Path<String>,
) -> ApiResult {
    ok(blocking(move || engine.accounts.summary(&principal, &account_id)).await?)
}

/// `GET /v1/accounts/{account_id}/capabilities`.
async fn capabilities(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(account_id): Path<String>,
) -> ApiResult {
    ok(blocking(move || {
        let account = engine.accounts.get(&principal, &account_id)?;
        Ok(engine.accounts.capabilities(&account)?.to_contract())
    })
    .await?)
}

// ---------------------------------------------------------------------
// Orders and positions
// ---------------------------------------------------------------------

/// Builds the domain request of a validated intent `body`.
///
/// # Errors
///
/// `VALIDATION_FAILED` when the request breaks a domain invariant.
fn intent_request(body: &Value) -> Result<OrderIntentRequest, ApiError> {
    Ok(OrderIntentRequest::from_contract(body)?)
}

/// `POST /v1/orders/preview`.
async fn preview(State(engine): State<AppState>, Auth(principal): Auth, raw: Bytes) -> ApiResult {
    let body = parse(&models::intent(), &raw)?;
    let request = intent_request(&body)?;
    let result = blocking(move || engine.oms.preview(&principal, &request, None)).await?;
    ok(result.to_contract())
}

/// `POST /v1/orders/intents` (201, or 200 when replayed).
async fn submit(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    headers: HeaderMap,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::intent(), &raw)?;
    let request = intent_request(&body)?;
    let key = idempotency(&headers)?;
    let result = blocking(move || {
        engine
            .oms
            .submit_intent(&principal, &request, &key, None, None)
    })
    .await?;
    let status = if result.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    with_status(status, result.to_contract())
}

/// Parses the comma-separated `state` filter.
///
/// # Errors
///
/// `VALIDATION_FAILED` for an unknown state.
fn states(state: &str) -> Result<Vec<OrderState>, ApiError> {
    state
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse().map_err(|_| {
                ApiError::from(ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    "unknown order state",
                ))
            })
        })
        .collect()
}

/// `GET /v1/orders?account_id=&state=`.
async fn list_orders(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let account = query_text(&query, "account_id");
    let filter = match query_text(&query, "state").filter(|s| !s.is_empty()) {
        Some(state) => states(&state)?,
        None => Vec::new(),
    };
    let orders = blocking(move || {
        engine
            .oms
            .list_orders(&principal, account.as_deref(), &filter)
    })
    .await?;
    ok(json!({ "orders": orders.iter().map(|o| o.to_contract()).collect::<Vec<_>>() }))
}

/// `POST /v1/orders/{order_id}/cancel`.
async fn cancel(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(order_id): Path<String>,
) -> ApiResult {
    let order = blocking(move || engine.oms.cancel_order(&principal, &order_id)).await?;
    ok(order.to_contract())
}

/// `POST /v1/orders/{order_id}/amend`.
async fn amend(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(order_id): Path<String>,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::amend(), &raw)?;
    let limit = opt_decimal(&body, "limit_price")?;
    let trigger = opt_decimal(&body, "trigger_price")?;
    let quantity = opt_decimal(&body, "quantity_base")?;
    let expected = body
        .get("expected_version")
        .and_then(Value::as_i64)
        .and_then(|v| u64::try_from(v).ok());
    let order = blocking(move || {
        engine
            .oms
            .amend_order(&principal, &order_id, limit, trigger, quantity, expected)
    })
    .await?;
    ok(order.to_contract())
}

/// `GET /v1/positions?account_id=`.
async fn list_positions(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let account = query_text(&query, "account_id");
    let positions =
        blocking(move || engine.oms.list_positions(&principal, account.as_deref())).await?;
    ok(json!({ "positions": positions }))
}

/// Builds the close request of `position_id` from a validated close `body`.
///
/// # Errors
///
/// The errors of `Oms::close_request`.
fn close_request(
    engine: &AppState,
    principal: &joseph_execution_core::domain::identity::Principal,
    position_id: &str,
    body: &Value,
) -> joseph_execution_core::ports::PortResult<OrderIntentRequest> {
    let fraction = decimals::parse(text(body, "fraction"))?;
    let order_type: OrderType = text(body, "order_type").parse()?;
    let limit = decimals::parse_optional(body.get("limit_price").and_then(Value::as_str))?;
    engine.oms.close_request(
        principal,
        position_id,
        fraction,
        order_type,
        limit,
        IntentSource::ManualTicket,
    )
}

/// `POST /v1/positions/{position_id}/close-preview`.
async fn close_preview(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(position_id): Path<String>,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::close(), &raw)?;
    let result = blocking(move || {
        let draft = close_request(&engine, &principal, &position_id, &body)?;
        engine.oms.preview(&principal, &draft, None)
    })
    .await?;
    ok(result.to_contract())
}

/// `POST /v1/positions/{position_id}/close` (201, or 200 when replayed).
async fn close(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(position_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::close(), &raw)?;
    let key = idempotency(&headers)?;
    let result = blocking(move || {
        let mut draft = close_request(&engine, &principal, &position_id, &body)?;
        if let Some(token) = body.get("preview_token").and_then(Value::as_str)
            && !token.is_empty()
        {
            let mut contract = draft.to_contract();
            contract["preview_token"] = Value::String(token.to_owned());
            draft = OrderIntentRequest::from_contract(&contract)?;
        }
        engine
            .oms
            .submit_intent(&principal, &draft, &key, None, None)
    })
    .await?;
    let status = if result.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    with_status(status, result.to_contract())
}

/// `GET /v1/fills?account_id=`.
async fn list_fills(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let account = query_text(&query, "account_id");
    let fills = blocking(move || engine.oms.list_fills(&principal, account.as_deref())).await?;
    ok(json!({ "fills": fills.iter().map(|f| f.to_contract()).collect::<Vec<_>>() }))
}

// ---------------------------------------------------------------------
// Risk and audit
// ---------------------------------------------------------------------

/// `GET /v1/risk/kill-switch`.
async fn list_switches(State(engine): State<AppState>, Auth(principal): Auth) -> ApiResult {
    let switches = blocking(move || engine.kill_switches.list(&principal)).await?;
    ok(json!({ "switches": switches.iter().map(|s| s.to_contract()).collect::<Vec<_>>() }))
}

/// `POST /v1/risk/kill-switch`.
async fn set_switch(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::kill_switch(), &raw)?;
    let scope: KillSwitchScope = text(&body, "scope").parse()?;
    let (switch, _actions) = blocking(move || {
        engine.kill_switches.set(
            &principal,
            scope,
            body.get("target_id").and_then(Value::as_str),
            flag(&body, "engage"),
            flag(&body, "cancel_open_orders"),
            flag(&body, "flatten_positions"),
            text(&body, "reason"),
        )
    })
    .await?;
    ok(switch.to_contract())
}

/// Returns the limits response of `account_id` with `effective` limits in
/// `currency`.
fn limits_body(
    account_id: &str,
    effective: &limits::RiskLimits,
    currency: &str,
    factor: rust_decimal::Decimal,
) -> Value {
    json!({
        "account_id": account_id,
        "limits": effective.to_map(),
        "hard_limits": limits::hard_limits(currency, factor).to_map(),
        "policy_version": limits::POLICY_VERSION,
    })
}

/// `GET /v1/risk/limits?account_id=`.
async fn get_limits(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let Some(account_id) = query_text(&query, "account_id") else {
        return Err(ApiError::validation(vec![FieldError {
            field: "query.account_id".into(),
            message: "Field required".into(),
        }]));
    };
    ok(blocking(move || {
        let account = engine.accounts.get(&principal, &account_id)?;
        let factor = engine.settings.twd_limit_factor;
        let stored = joseph_execution_core::ports::Store::read(engine.store.as_ref(), |uow| {
            uow.risk_limits().get(&principal.tenant_id, &account_id)
        })?;
        let effective = limits::from_mapping(stored.as_ref(), &account.currency, factor)?;
        Ok(limits_body(
            &account_id,
            &effective,
            &account.currency,
            factor,
        ))
    })
    .await?)
}

/// `PUT /v1/risk/limits`.
async fn put_limits(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::limits(), &raw)?;
    let account_id = text(&body, "account_id").to_owned();
    let values: BTreeMap<String, String> = body
        .get("limits")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    ok(blocking(move || {
        let account = engine.accounts.get(&principal, &account_id)?;
        let factor = engine.settings.twd_limit_factor;
        let effective = limits::from_mapping(Some(&values), &account.currency, factor)?;
        let audit = AuditLog::new(Arc::clone(&engine.clock), Arc::clone(&engine.ids));
        let actor = principal.actor();
        joseph_execution_core::ports::Store::transact(engine.store.as_ref(), |uow| {
            uow.risk_limits()
                .put(&principal.tenant_id, &account_id, effective.to_map());
            audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "risk.limits_changed",
                    entity_type: "account",
                    entity_id: &account_id,
                    account_id: Some(&account_id),
                },
                effective
                    .to_map()
                    .into_iter()
                    .map(|(k, v)| (k, Value::String(v)))
                    .collect(),
            );
            Ok(())
        })?;
        Ok(limits_body(
            &account_id,
            &effective,
            &account.currency,
            factor,
        ))
    })
    .await?)
}

/// Parses the `limit` query parameter (1..=1000, default 200).
///
/// # Errors
///
/// The 422 validation error of `query.limit`.
fn audit_limit(raw: Option<String>) -> Result<usize, ApiError> {
    let field = |message: &str| {
        ApiError::validation(vec![FieldError {
            field: "query.limit".into(),
            message: message.into(),
        }])
    };
    let Some(raw) = raw else {
        return Ok(200);
    };
    let value: i64 = raw.trim().parse().map_err(|_| {
        field("Input should be a valid integer, unable to parse string as an integer")
    })?;
    if value < 1 {
        return Err(field("Input should be greater than or equal to 1"));
    }
    if value > 1000 {
        return Err(field("Input should be less than or equal to 1000"));
    }
    Ok(usize::try_from(value).unwrap_or(200))
}

/// `GET /v1/audit/events?account_id=&limit=`.
async fn audit_events(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let limit = audit_limit(query_text(&query, "limit"))?;
    let account = query_text(&query, "account_id");
    let (events, valid) = blocking(move || {
        engine
            .store
            .audit_page(&principal.tenant_id, account.as_deref(), limit)
    })
    .await?;
    ok(json!({
        "events": events.iter().map(|e| e.to_contract()).collect::<Vec<_>>(),
        "chain_valid": valid,
    }))
}

// ---------------------------------------------------------------------
// Deployments and signal intake
// ---------------------------------------------------------------------

/// `GET /v1/deployments`.
async fn list_deployments(State(engine): State<AppState>, Auth(principal): Auth) -> ApiResult {
    let items = blocking(move || engine.deployments.list(&principal)).await?;
    ok(json!({ "deployments": items.iter().map(|d| d.to_contract()).collect::<Vec<_>>() }))
}

/// `POST /v1/deployments` (201).
async fn create_deployment(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::deployment(), &raw)?;
    let mode: DeploymentMode = text(&body, "mode").parse()?;
    let limits = DeploymentLimits::from_contract(body.get("limits").unwrap_or(&Value::Null))?;
    let sizing = SizingModel::from_contract(body.get("sizing").unwrap_or(&Value::Null))?;
    let deployment = blocking(move || {
        engine.deployments.create(
            &principal,
            text(&body, "strategy_version_id"),
            text(&body, "account_id"),
            mode,
            limits,
            sizing,
        )
    })
    .await?;
    with_status(StatusCode::CREATED, deployment.to_contract())
}

/// `POST /v1/deployments/{deployment_id}/disable`.
async fn disable_deployment(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(deployment_id): Path<String>,
) -> ApiResult {
    let deployment =
        blocking(move || engine.deployments.disable(&principal, &deployment_id)).await?;
    ok(deployment.to_contract())
}

/// `POST /v1/deployments/{deployment_id}/live-consent`.
async fn deployment_live_consent(
    State(engine): State<AppState>,
    Auth(principal): Auth,
    Path(deployment_id): Path<String>,
    raw: Bytes,
) -> ApiResult {
    let body = parse(&models::live_consent(), &raw)?;
    let deployment = blocking(move || {
        engine.deployments.grant_live_consent(
            &principal,
            &deployment_id,
            text(&body, "step_up_code"),
            flag(&body, "acknowledge_risk"),
            body.get("duration_ms")
                .and_then(Value::as_i64)
                .unwrap_or(86_400_000),
        )
    })
    .await?;
    ok(deployment.to_contract())
}

/// `POST /internal/v1/signals` (202, service token).
async fn ingest_signal(State(engine): State<AppState>, _service: Service, raw: Bytes) -> ApiResult {
    // Python reads `request.json()`: malformed JSON is an unhandled error
    // (500); a JSON value that is not an object counts as `{}`.
    let value: Value = serde_json::from_slice(&raw).map_err(|_| ApiError::internal())?;
    let body = if value.is_object() { value } else { json!({}) };
    let result = blocking(move || engine.intake.ingest(&body)).await?;
    with_status(StatusCode::ACCEPTED, result)
}
