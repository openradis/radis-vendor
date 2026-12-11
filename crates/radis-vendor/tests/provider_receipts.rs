//! Real adapter seam against a local TLS stub. Never contacts a provider.
#![cfg(all(feature = "cloudfront", feature = "cloudflare", feature = "custom"))]
use radis_core::Group;
use radis_vendor::adapters::{
    cloudflare::{CloudflareAdapter, CloudflareConfig},
    cloudfront::{CloudFrontAdapter, CloudFrontConfig},
    custom::{CustomAdapter, CustomConfig},
};
use radis_vendor_core::{
    ConfirmedPurgeOutcome, ConfirmingVendorAdapter, PurgeOutcome, PurgeRequest, Rejection,
    VendorAdapter,
};
use std::time::Duration;
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(std::env::var("POSTFIX_PROXY").unwrap()).unwrap())
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap()
}
#[tokio::test]
#[ignore = "requires local TLS stub: python3 tests/provider_receipts.py"]
async fn cloudfront_receipts_survive_poll_failure() {
    let groups = [Group::new("article:1").unwrap()];
    for case in ["POLLERROR", "COMPLETED", "PENDING", "CREATEFAIL"] {
        let adapter = CloudFrontAdapter::new(
            &CloudFrontConfig {
                distribution_id: case.into(),
                access_key_id_env: "POSTFIX_KEY".into(),
                secret_access_key_env: "POSTFIX_SECRET".into(),
                region: "us-east-1".into(),
                completion_await_secs: 1,
                project_group_keys: false,
            },
            client(),
        )
        .unwrap();
        let outcome = adapter
            .purge_confirming(
                PurgeRequest {
                    groups: &groups,
                    origin: "https://shop.example",
                },
                Duration::from_secs(1),
            )
            .await;
        println!("CLOUDFRONT {case}: {outcome:?}");
        match case {
            "POLLERROR" => assert!(
                matches!(outcome,ConfirmedPurgeOutcome::Accepted{provider_reference:Some(ref id),detail:Some(ref detail)} if id=="ACCEPTED-POLLERROR" && detail.contains("completion polling failed"))
            ),
            "CREATEFAIL" => assert!(matches!(outcome, ConfirmedPurgeOutcome::Rejected(_))),
            "COMPLETED" => assert!(
                matches!(outcome,ConfirmedPurgeOutcome::Confirmed{provider_reference:Some(ref id)} if id=="ACCEPTED-COMPLETED")
            ),
            _ => assert!(
                matches!(outcome,ConfirmedPurgeOutcome::Accepted{provider_reference:Some(ref id),detail:Some(ref detail)} if id=="ACCEPTED-PENDING" && detail.contains("still InProgress"))
            ),
        }
    }
}
#[tokio::test]
#[ignore = "requires local TLS stub: python3 tests/provider_receipts.py"]
async fn cloudflare_response_envelope() {
    let groups = [Group::new("article:1").unwrap()];
    for case in ["FALSE", "TRUE", "MALFORMED", "HTTPERROR"] {
        let adapter = CloudflareAdapter::new(
            &CloudflareConfig {
                zone_id: case.into(),
                api_token_env: "POSTFIX_KEY".into(),
                project_group_keys: false,
            },
            client(),
        )
        .unwrap();
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &groups,
                origin: "https://shop.example",
            })
            .await;
        println!("CLOUDFLARE {case}: {outcome:?}");
        match case {
            "TRUE" => assert!(
                matches!(outcome,PurgeOutcome::Accepted{provider_reference:Some(ref id),..} if id=="CF-RECEIPT")
            ),
            "MALFORMED" => assert!(matches!(outcome, PurgeOutcome::TransportFailed { .. })),
            _ => assert!(matches!(outcome, PurgeOutcome::Rejected(_))),
        }
    }
}
#[tokio::test]
#[ignore = "requires local TLS stub: python3 tests/provider_receipts.py"]
async fn custom_truncated_response_secret() {
    let groups = [Group::new("article:1").unwrap()];
    let adapter = CustomAdapter::new(
        &CustomConfig {
            url: "https://custom.example/TRUNCATED?api_key=SYNTHETIC-QUERY-SECRET".into(),
            token_env: None,
            operator_declares_synchronous: false,
        },
        client(),
    )
    .unwrap();
    assert!(!format!("{adapter:?}").contains("SYNTHETIC-QUERY-SECRET"));
    let outcome = adapter
        .purge(PurgeRequest {
            groups: &groups,
            origin: "https://shop.example",
        })
        .await;
    println!("CUSTOM TRUNCATED: {outcome:?}");
    assert!(
        matches!(&outcome, PurgeOutcome::Rejected(Rejection::RefusedByProvider { reason })
        if reason.contains("custom endpoint answered 503")
            && reason.contains("<unreadable provider response:"))
    );
    assert!(!format!("{outcome:?}").contains("SYNTHETIC-QUERY-SECRET"));
}
