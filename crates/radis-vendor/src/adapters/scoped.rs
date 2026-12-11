//! Shared bounded dispatch for origin-pinned bunny and Myra targets.
use radis_core::Group;
use radis_vendor_core::{PurgeOutcome, PurgeRequest, Rejection};
use reqwest::{Client, Method, StatusCode, header::HeaderMap};
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::sync::Semaphore;

pub(super) const MAX_SELECTORS: usize = 32;
const BATCH_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn origin(raw: &str) -> Result<String, String> {
    radis_http::UriOrigin::parse(raw)
        .map(|o| o.to_string())
        .map_err(|_| "target origin must be a bare HTTP(S) origin".into())
}

pub(super) fn groups<'a>(
    request: PurgeRequest<'a>,
    expected: &str,
) -> Result<Vec<&'a Group>, String> {
    if origin(request.origin)? != expected {
        return Err("invalidation origin does not match this target".into());
    }
    if request.groups.is_empty() || request.groups.len() > MAX_SELECTORS {
        return Err(format!("a purge requires 1..={MAX_SELECTORS} groups"));
    }
    let mut seen = BTreeSet::new();
    let mut groups = Vec::new();
    for group in request.groups {
        Group::new(group.as_str()).map_err(|_| "invalid group".to_string())?;
        if seen.insert(group.as_str()) {
            groups.push(group);
        }
    }
    Ok(groups)
}

pub(super) fn secret(env: &str) -> Result<String, String> {
    let token = std::env::var(env)
        .map_err(|_| "provider token environment variable is unset".to_string())?;
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("provider token must be nonempty visible ASCII without whitespace".into());
    }
    Ok(token)
}

pub(super) fn refused(reason: String) -> PurgeOutcome {
    PurgeOutcome::Rejected(Rejection::RefusedLocally { reason })
}

/// Call each prevalidated selector once, stopping on failure. There are no
/// adapter retries: delivery owners retain pending intent and back off.
/// Partial acceptance never becomes success; a lost response is ambiguous.
pub(super) struct Batch<'a> {
    pub client: &'a Client,
    pub slots: &'a Semaphore,
    pub url: &'a str,
    pub method: Method,
    pub headers: HeaderMap,
    pub requests: Vec<(String, Value)>,
    pub success: StatusCode,
    pub myra_envelope: bool,
}

impl Batch<'_> {
    pub async fn dispatch(self) -> PurgeOutcome {
        self.dispatch_with_timeout(BATCH_TIMEOUT).await
    }

    pub(super) async fn dispatch_with_timeout(self, timeout: Duration) -> PurgeOutcome {
        let total = self.requests.len();
        let mut accepted = Vec::new();
        let mut attempted = 0;
        let mut unconfirmed_selector = None;
        let result = tokio::time::timeout(timeout, async {
            let _permit = self
                .slots
                .acquire()
                .await
                .map_err(|_| "dispatch unavailable".to_string())?;
            for (selector, body) in self.requests {
                attempted += 1;
                unconfirmed_selector = Some(selector.clone());
                let response = super::send_direct(
                    self.client
                        .request(self.method.clone(), self.url)
                        .headers(self.headers.clone())
                        .json(&body),
                )
                .await
                .map_err(|_| {
                    "transport failed; current selector may already have applied".to_string()
                })?;
                let status = response.status();
                // Do not relay arbitrary provider text or reflected credentials.
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok());
                let body = super::bounded_response_text(response).await.map_err(|_| {
                    "provider response unreadable or oversized; delivery is ambiguous".to_string()
                })?;
                if status != self.success {
                    return Ok(Some(format!(
                        "provider HTTP {}; retry-after seconds: {:?}",
                        status.as_u16(),
                        retry_after
                    )));
                }
                if self.myra_envelope && !body.trim().is_empty() {
                    let value: Value = serde_json::from_str(&body).map_err(|_| {
                        "unrecognized Myra response; delivery is ambiguous".to_string()
                    })?;
                    let object = value
                        .as_object()
                        .ok_or_else(|| "unrecognized Myra response envelope".to_string())?;
                    if let Some(error) = object.get("error") {
                        if error != &Value::Bool(false) {
                            return Ok(Some("Myra returned an error envelope".into()));
                        }
                    }
                }
                accepted.push(selector);
                unconfirmed_selector = None;
            }
            Ok::<Option<String>, String>(None)
        })
        .await;
        let receipt = serde_json::json!({"accepted_selectors": accepted, "attempted": attempted,
            "total": total, "not_attempted": total - attempted,
            "unconfirmed_selector": unconfirmed_selector, "assurance": "provider_acceptance_only"})
        .to_string();
        match result {
            Ok(Ok(None)) => PurgeOutcome::Accepted {
                detail: Some(receipt),
                provider_reference: None,
            },
            Ok(Ok(Some(reason))) => PurgeOutcome::Rejected(Rejection::RefusedByProvider {
                reason: format!("{reason}; {receipt}"),
            }),
            Ok(Err(reason)) => PurgeOutcome::TransportFailed {
                reason: format!("{reason}; {receipt}"),
            },
            Err(_) => PurgeOutcome::TransportFailed {
                reason: format!(
                    "batch deadline exceeded; in-flight delivery is ambiguous; {receipt}"
                ),
            },
        }
    }
}
