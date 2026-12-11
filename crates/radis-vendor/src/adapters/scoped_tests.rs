//! Local provider stubs; never contact external accounts.
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode},
    response::IntoResponse,
};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

#[derive(Clone)]
struct StubState {
    replies: Arc<Mutex<VecDeque<(StatusCode, String, HeaderMap)>>>,
    requests: Arc<Mutex<Vec<(Method, HeaderMap, serde_json::Value)>>>,
    active: Arc<AtomicUsize>,
    maximum: Arc<AtomicUsize>,
    delay: Duration,
}
pub(super) struct Stub {
    pub url: String,
    pub requests: Arc<Mutex<Vec<(Method, HeaderMap, serde_json::Value)>>>,
    pub maximum: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Stub {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Stub {
    pub async fn start(replies: Vec<(StatusCode, String, HeaderMap)>, delay: Duration) -> Self {
        async fn handle(
            State(s): State<StubState>,
            method: Method,
            headers: HeaderMap,
            body: Bytes,
        ) -> impl IntoResponse {
            let current = s.active.fetch_add(1, Ordering::SeqCst) + 1;
            s.maximum.fetch_max(current, Ordering::SeqCst);
            s.requests.lock().unwrap().push((
                method,
                headers,
                serde_json::from_slice(&body).unwrap(),
            ));
            tokio::time::sleep(s.delay).await;
            s.active.fetch_sub(1, Ordering::SeqCst);
            let (status, body, headers) = s.replies.lock().unwrap().pop_front().unwrap_or((
                StatusCode::INTERNAL_SERVER_ERROR,
                String::new(),
                HeaderMap::new(),
            ));
            (status, headers, body)
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = StubState {
            replies: Arc::new(Mutex::new(replies.into())),
            requests: Arc::new(Mutex::new(vec![])),
            active: Arc::new(AtomicUsize::new(0)),
            maximum: Arc::new(AtomicUsize::new(0)),
            delay,
        };
        let requests = state.requests.clone();
        let maximum = state.maximum.clone();
        let task = tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(handle).with_state(state))
                .await
                .unwrap();
        });
        Self {
            url,
            requests,
            maximum,
            task,
        }
    }
}
pub(super) fn reply(status: StatusCode, body: &str) -> (StatusCode, String, HeaderMap) {
    (status, body.into(), HeaderMap::new())
}

/// Exercise the real management router with an actual adapter, not a mock
/// VendorAdapter. Provider I/O still terminates at the local Stub.
pub(super) fn bridge(adapter: impl radis_vendor_core::VendorAdapter + 'static) -> Router {
    let state = crate::AppState::try_new(
        "bridge-secret".into(),
        vec!["https://docs.example".into()],
        vec![crate::TargetHandle {
            name: "guide-test".into(),
            adapter: Arc::new(crate::AdapterHandle::Plain(Box::new(adapter))),
        }],
        1,
        crate::config::DEFAULT_MAX_HEADER_BYTES,
        crate::config::DEFAULT_MAX_HEADER_MEMBERS,
    )
    .unwrap();
    crate::build_router(state)
}

pub(super) async fn dispatch(
    router: Router,
    token: &str,
    origin: &str,
    groups: &[radis_core::Group],
) -> (StatusCode, HeaderMap, String) {
    use axum::body::{Body, to_bytes};
    use radis_core::{CachePolicy, DeliveryPolicy};
    use tower::ServiceExt;
    let mut policy = DeliveryPolicy::new(CachePolicy::no_store());
    for group in groups {
        policy = policy.invalidates(group.clone());
    }
    let mut headers = HeaderMap::new();
    radis_http::emit(&policy, &[], &mut headers);
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(crate::VENDOR_INVALIDATE_PATH)
        .header("authorization", format!("Bearer {token}"))
        .header("radis-invalidation-origin", format!("\"{origin}\""))
        .header(
            "cache-group-invalidation",
            &headers["cache-group-invalidation"],
        )
        .body(Body::empty())
        .unwrap();
    request
        .headers_mut()
        .insert("content-length", "0".parse().unwrap());
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = to_bytes(response.into_body(), 128 * 1024).await.unwrap();
    (status, headers, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn queued_deadline_sends_nothing_and_releases_no_unowned_permit() {
    use super::scoped::Batch;
    use radis_vendor_core::PurgeOutcome;
    let stub = Stub::start(vec![], Duration::ZERO).await;
    let slots = tokio::sync::Semaphore::new(1);
    let held = slots.acquire().await.unwrap();
    let client = super::build_http_client(None).unwrap();
    let result = Batch {
        client: &client,
        slots: &slots,
        url: &stub.url,
        method: Method::POST,
        headers: HeaderMap::new(),
        requests: vec![("tag".into(), serde_json::json!({"CacheTag":"tag"}))],
        success: StatusCode::NO_CONTENT,
        myra_envelope: false,
    }
    .dispatch_with_timeout(Duration::from_millis(15))
    .await;
    let PurgeOutcome::TransportFailed { reason } = result else {
        panic!("queued deadline must fail")
    };
    assert!(reason.contains("\"attempted\":0") && reason.contains("\"not_attempted\":1"));
    assert!(reason.contains("\"unconfirmed_selector\":null"));
    assert!(stub.requests.lock().unwrap().is_empty());
    assert_eq!(slots.available_permits(), 0);
    drop(held);
    assert_eq!(slots.available_permits(), 1);
}

#[tokio::test]
async fn batch_deadline_and_response_limit_never_report_acceptance() {
    use super::scoped::Batch;
    use radis_vendor_core::PurgeOutcome;
    let client = super::build_http_client(None).unwrap();
    let slots = tokio::sync::Semaphore::new(1);
    let stub = Stub::start(
        vec![reply(StatusCode::OK, "{}")],
        Duration::from_millis(100),
    )
    .await;
    let result = Batch {
        client: &client,
        slots: &slots,
        url: &stub.url,
        method: Method::PUT,
        headers: HeaderMap::new(),
        requests: vec![("/a".into(), serde_json::json!({}))],
        success: StatusCode::OK,
        myra_envelope: true,
    }
    .dispatch_with_timeout(Duration::from_millis(15))
    .await;
    assert!(
        matches!(result,PurgeOutcome::TransportFailed{reason} if reason.contains("deadline") && reason.contains("accepted_selectors\":[]"))
    );
    let stub = Stub::start(
        vec![reply(StatusCode::OK, &"x".repeat(70_000))],
        Duration::ZERO,
    )
    .await;
    let result = Batch {
        client: &client,
        slots: &slots,
        url: &stub.url,
        method: Method::PUT,
        headers: HeaderMap::new(),
        requests: vec![("/a".into(), serde_json::json!({}))],
        success: StatusCode::OK,
        myra_envelope: true,
    }
    .dispatch()
    .await;
    assert!(matches!(result,PurgeOutcome::TransportFailed{reason} if reason.contains("oversized")));
}
