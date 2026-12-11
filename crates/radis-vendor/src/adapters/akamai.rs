//! Akamai's Fast Purge (CCU v3) API: `POST
//! /ccu/v3/invalidate/tag/production`, EdgeGrid-signed.
//!
//! # Unverified, and shipping as unverified
//!
//! Per `docs/PROVIDER-TRUTH.md`: "Akamai's Fast Purge (CCU) API uses
//! EdgeGrid request signing, and its semantics, account configuration and
//! completion reporting are more involved than the others. None of it has
//! been verified against a real account by this project."
//! This adapter is wired end-to-end — request shape,
//! EdgeGrid signing, and dispatch all run — because EdgeGrid signing is
//! small enough to hand-roll in this pass (a keyed-HMAC recipe, not
//! SigV4's multi-step canonical-request process) and
//! `docs/PROVIDER-TRUTH.md` describes Akamai as unverified rather than
//! unimplemented. "Unverified" is the honest state for the whole
//! adapter: [`AkamaiAdapter::VERIFIED_AGAINST_REAL_ACCOUNT`] is `false`,
//! surfaced at startup, and this adapter can never implement
//! `ConfirmingVendorAdapter` — Fast Purge acknowledges receipt, nothing
//! more.
//!
//! **The signing-key question is settled**, checked against Akamai's own
//! authentication documentation on 2026-08-25. An earlier revision of
//! this module flagged it as a guess; it is not one.
//!
//! Akamai documents the derivation as "the base64 encoding of the SHA-256
//! HMAC timestamp string with the client secret as the key", with this
//! reference command:
//!
//! ```text
//! signingKey=`echo -n ${timestamp} | openssl dgst -sha256 -hmac ${client_secret} -binary | base64`
//! ```
//!
//! Two things follow, and `sign_edgegrid` implements both:
//!
//! 1. `client_secret` is the HMAC **key**, used as its raw UTF-8 bytes.
//!    It is not base64-decoded first, despite looking base64-ish.
//! 2. The resulting `signingKey` is a **base64 string**, and that
//!    string's own bytes are the key for the final signature — the shell
//!    example passes it straight to `-hmac`, so no decode happens between
//!    the two steps either.
//!
//! What remains unverified is everything *around* the algorithm: the Fast
//! Purge endpoint's behavior on a real contract, its error taxonomy, and
//! whether it exposes any completion signal. `VERIFIED_AGAINST_REAL_ACCOUNT`
//! stays `false` until somebody runs this against one. A correct signature
//! is not a working adapter.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use hmac::{Hmac, Mac};
use radis_core::Group;
use radis_vendor_core::{PurgeFuture, PurgeOutcome, PurgeRequest, Rejection, VendorAdapter};
use serde::Deserialize;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// The Fast Purge (CCU v3) request path for tag-based, production-network
/// invalidation.
pub const PURGE_PATH: &str = "/ccu/v3/invalidate/tag/production";

/// `[adapter.akamai]` settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AkamaiConfig {
    /// The EdgeGrid API host, e.g. `"akaa-xxxx.purge.akamaiapis.net"`.
    pub host: String,
    /// Name of the environment variable holding the EdgeGrid client
    /// token.
    pub client_token_env: String,
    /// Name of the environment variable holding the EdgeGrid client
    /// secret.
    pub client_secret_env: String,
    /// Name of the environment variable holding the EdgeGrid access
    /// token.
    pub access_token_env: String,
}

/// Resolved EdgeGrid credentials (env vars already read).
struct EdgeGridCredentials {
    host: String,
    client_token: String,
    client_secret: String,
    access_token: String,
}

impl std::fmt::Debug for EdgeGridCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeGridCredentials")
            .field("host", &self.host)
            .field("client_token", &"[REDACTED]")
            .field("client_secret", &"[REDACTED]")
            .field("access_token", &"[REDACTED]")
            .finish()
    }
}

/// The Akamai Fast Purge adapter. See module docs: unverified, and marked
/// so everywhere this project surfaces adapter provenance.
#[derive(Debug)]
pub struct AkamaiAdapter {
    client: reqwest::Client,
    credentials: EdgeGridCredentials,
}

impl AkamaiAdapter {
    /// Per `docs/PROVIDER-TRUTH.md`'s verification table: unverified
    /// against a real Akamai contract.
    pub const VERIFIED_AGAINST_REAL_ACCOUNT: bool = false;

    /// Build an `AkamaiAdapter`, resolving all three env vars
    /// immediately.
    ///
    /// # Errors
    ///
    /// A message naming whichever of `client_token_env` /
    /// `client_secret_env` / `access_token_env` is unset.
    pub fn new(config: &AkamaiConfig, client: reqwest::Client) -> Result<Self, String> {
        let resolve = |name: &str| -> Result<String, String> {
            std::env::var(name).map_err(|_| {
                format!(
                    "[adapter.akamai] names environment variable {name:?}, which is unset in \
                     this process's environment"
                )
            })
        };
        Ok(Self {
            client,
            credentials: EdgeGridCredentials {
                host: config.host.clone(),
                client_token: resolve(&config.client_token_env)?,
                client_secret: resolve(&config.client_secret_env)?,
                access_token: resolve(&config.access_token_env)?,
            },
        })
    }
}

/// Body of a Fast Purge tag-invalidation request.
fn purge_body(groups: &[Group]) -> serde_json::Value {
    serde_json::json!({
        "objects": groups.iter().map(Group::as_str).collect::<Vec<_>>(),
    })
}

// Intersection of Akamai's documented origin tag and purge alphabets.
// https://techdocs.akamai.com/purge-cache/docs/assign-cache-tags
// https://techdocs.akamai.com/purge-cache/reference/rate-limiting
// Per-object 128-tag limits do not cap a purge spanning multiple objects.
fn checked_purge_body(groups: &[Group]) -> Result<String, String> {
    if groups.is_empty()
        || groups.iter().any(|g| {
            let value = g.as_str();
            value.is_empty()
                || value.len() > 128
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'+-.^_`|~".contains(&b))
        })
    {
        return Err("Akamai requires nonempty tags of at most 128 ASCII characters from its origin-tag alphabet; no projection is configured".into());
    }
    let body = purge_body(groups).to_string();
    // Use decimal KB conservatively; never send an over-50,000-byte body.
    if body.len() > 50_000 {
        return Err(
            "Akamai purge body exceeds the 50 KB request limit; partition before dispatch".into(),
        );
    }
    Ok(body)
}

/// Format a Unix timestamp as EdgeGrid's `yyyyMMdd'T'HH:mm:ss+0000` (always
/// UTC), by a small self-contained calendar calculation (Howard Hinnant's
/// `civil_from_days`) rather than pulling in a date/time crate for one
/// format string.
fn edgegrid_timestamp(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86400);
    let secs_of_day = unix_seconds.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let hh = secs_of_day / 3600;
    let mm = (secs_of_day % 3600) / 60;
    let ss = secs_of_day % 60;
    format!("{y:04}{m:02}{d:02}T{hh:02}:{mm:02}:{ss:02}+0000")
}

/// Howard Hinnant's `civil_from_days`: days-since-epoch to a proleptic
/// Gregorian `(year, month, day)`. Public-domain algorithm; see
/// <http://howardhinnant.github.io/date_algorithms.html>.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn hmac_base64(key: &[u8], data: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts any key length");
    mac.update(data);
    BASE64.encode(mac.finalize().into_bytes())
}

/// Build the EdgeGrid `Authorization` header value for one request. See
/// module docs for the one signing-key-encoding detail this
/// implementation guesses at.
fn sign_edgegrid(
    creds: &EdgeGridCredentials,
    method: &str,
    path_with_query: &str,
    body: &str,
    timestamp: &str,
    nonce: &str,
) -> String {
    let auth_header_no_signature = format!(
        "EG1-HMAC-SHA256 client_token={};access_token={};timestamp={};nonce={};",
        creds.client_token, creds.access_token, timestamp, nonce
    );
    let content_hash = if body.is_empty() {
        String::new()
    } else {
        let mut hasher = <Sha256 as sha2::Digest>::new();
        sha2::Digest::update(&mut hasher, body.as_bytes());
        BASE64.encode(sha2::Digest::finalize(hasher))
    };
    let data_to_sign = format!(
        "{}\thttps\t{}\t{}\t\t{}\t{}",
        method.to_ascii_uppercase(),
        creds.host,
        path_with_query,
        content_hash,
        auth_header_no_signature,
    );
    let signing_key = hmac_base64(creds.client_secret.as_bytes(), timestamp.as_bytes());
    let signature = hmac_base64(signing_key.as_bytes(), data_to_sign.as_bytes());
    format!("{auth_header_no_signature}signature={signature}")
}

fn random_nonce() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn unix_seconds(now: std::time::SystemTime) -> Result<i64, String> {
    let seconds = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock is before the Unix epoch: {e}"))?
        .as_secs();
    i64::try_from(seconds).map_err(|_| "system clock is outside the supported range".to_string())
}

fn now_unix() -> Result<i64, String> {
    unix_seconds(std::time::SystemTime::now())
}

impl VendorAdapter for AkamaiAdapter {
    fn name(&self) -> &'static str {
        "akamai"
    }

    fn verified_against_real_account(&self) -> bool {
        Self::VERIFIED_AGAINST_REAL_ACCOUNT
    }

    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            if request.groups.is_empty() {
                return PurgeOutcome::Rejected(Rejection::RefusedLocally {
                    reason: "no groups named".to_string(),
                });
            }
            let body = match checked_purge_body(request.groups) {
                Ok(body) => body,
                Err(reason) => return PurgeOutcome::Rejected(Rejection::RefusedLocally { reason }),
            };
            let now = match now_unix() {
                Ok(now) => now,
                Err(reason) => return PurgeOutcome::TransportFailed { reason },
            };
            let timestamp = edgegrid_timestamp(now);
            let nonce = random_nonce();
            let authorization = sign_edgegrid(
                &self.credentials,
                "POST",
                PURGE_PATH,
                &body,
                &timestamp,
                &nonce,
            );
            let url = format!("https://{}{PURGE_PATH}", self.credentials.host);
            let outbound = self
                .client
                .post(url)
                .header("Authorization", authorization)
                .header("Content-Type", "application/json")
                .body(body);
            let response = super::send_direct(outbound).await;
            match response {
                Ok(response) if response.status().is_success() => PurgeOutcome::Accepted {
                    detail: Some(
                        "Akamai's EdgeGrid signing has not been verified against a real \
                         account — see docs/PROVIDER-TRUTH.md"
                            .to_string(),
                    ),
                    provider_reference: None,
                },
                Ok(response) => {
                    let status = response.status();
                    let text = super::bounded_response_text(response)
                        .await
                        .unwrap_or_else(|e| format!("<unreadable provider response: {e}>"));
                    PurgeOutcome::Rejected(Rejection::RefusedByProvider {
                        reason: format!(
                            "Akamai answered {status}: {}",
                            super::response_excerpt(&text)
                        ),
                    })
                }
                Err(e) => PurgeOutcome::TransportFailed {
                    reason: e.to_string(),
                },
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn purge_limits_are_enforced_without_confusing_object_and_batch_caps() {
        use super::*;
        for tag in ["article:42".to_owned(), "star*".to_owned(), "a".repeat(129)] {
            assert!(checked_purge_body(&[Group::new(&tag).unwrap()]).is_err());
        }
        assert!(checked_purge_body(&[]).is_err());
        assert!(checked_purge_body(&[Group::new("article-42").unwrap()]).is_ok());
        assert!(checked_purge_body(&vec![Group::new("a").unwrap(); 129]).is_ok());
        assert!(checked_purge_body(&vec![Group::new("a".repeat(128)).unwrap(); 400]).is_err());
    }

    /// Regression: Debug must never print EdgeGrid credentials.
    #[test]
    fn debug_never_prints_edgegrid_credentials() {
        let adapter = AkamaiAdapter {
            client: reqwest::Client::new(),
            credentials: EdgeGridCredentials {
                host: "akaa-host.example".to_string(),
                client_token: "synthetic-secret-sentinel-XYZ-client-token".to_string(),
                client_secret: "synthetic-secret-sentinel-XYZ-client-secret".to_string(),
                access_token: "synthetic-secret-sentinel-XYZ-access-token".to_string(),
            },
        };
        let rendered = format!("{adapter:?}");
        assert!(rendered.contains("akaa-host.example"), "{rendered}");
        assert!(
            !rendered.contains("synthetic-secret-sentinel-XYZ"),
            "{rendered}"
        );
    }
    use super::*;

    fn group(name: &str) -> Group {
        Group::new(name).unwrap()
    }

    // ---- civil_from_days / edgegrid_timestamp: pure, testable without
    // any network or crypto involved ------------------------------------

    #[test]
    fn unix_epoch_is_1970_01_01() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn a_known_date_round_trips() {
        // 2024-03-21 is 19,803 days after the epoch.
        assert_eq!(civil_from_days(19_803), (2024, 3, 21));
    }

    #[test]
    fn edgegrid_timestamp_matches_the_documented_format() {
        // 2024-03-21T19:34:21+0000, from a well-known EdgeGrid docs
        // example timestamp.
        let unix = 19_803 * 86400 + 19 * 3600 + 34 * 60 + 21;
        assert_eq!(edgegrid_timestamp(unix), "20240321T19:34:21+0000");
    }

    #[test]
    fn a_clock_before_the_unix_epoch_is_a_regular_error_not_a_panic() {
        let before_epoch = std::time::UNIX_EPOCH - std::time::Duration::from_secs(1);
        let error = unix_seconds(before_epoch).expect_err("a pre-epoch clock must fail");
        assert!(error.contains("before the Unix epoch"), "{error}");
    }

    // ---- purge_body -----------------------------------------------------

    #[test]
    fn purge_body_names_every_group_as_an_object() {
        let groups = [group("article:42"), group("homepage")];
        let body = purge_body(&groups);
        assert_eq!(
            body["objects"],
            serde_json::json!(["article:42", "homepage"])
        );
    }

    // ---- sign_edgegrid: structural shape, not cryptographic correctness
    // against a real account (there is none to check against yet) -------

    #[test]
    fn the_signed_header_carries_every_documented_field_and_ends_in_a_signature() {
        let creds = EdgeGridCredentials {
            host: "akaa-example.purge.akamaiapis.net".to_string(),
            client_token: "ct".to_string(),
            client_secret: "cs".to_string(),
            access_token: "at".to_string(),
        };
        let header = sign_edgegrid(
            &creds,
            "POST",
            PURGE_PATH,
            "{\"objects\":[\"article:42\"]}",
            "20240321T19:34:21+0000",
            "nonce-1",
        );
        assert!(header.starts_with("EG1-HMAC-SHA256 "), "{header}");
        assert!(header.contains("client_token=ct;"), "{header}");
        assert!(header.contains("access_token=at;"), "{header}");
        assert!(
            header.contains("timestamp=20240321T19:34:21+0000;"),
            "{header}"
        );
        assert!(header.contains("nonce=nonce-1;"), "{header}");
        assert!(header.contains("signature="), "{header}");
    }

    #[test]
    fn signing_is_deterministic_for_identical_inputs() {
        let creds = EdgeGridCredentials {
            host: "h".to_string(),
            client_token: "ct".to_string(),
            client_secret: "cs".to_string(),
            access_token: "at".to_string(),
        };
        let a = sign_edgegrid(&creds, "POST", PURGE_PATH, "body", "ts", "nonce");
        let b = sign_edgegrid(&creds, "POST", PURGE_PATH, "body", "ts", "nonce");
        assert_eq!(a, b);
    }

    #[test]
    fn changing_the_body_changes_the_signature() {
        let creds = EdgeGridCredentials {
            host: "h".to_string(),
            client_token: "ct".to_string(),
            client_secret: "cs".to_string(),
            access_token: "at".to_string(),
        };
        let a = sign_edgegrid(&creds, "POST", PURGE_PATH, "body-a", "ts", "nonce");
        let b = sign_edgegrid(&creds, "POST", PURGE_PATH, "body-b", "ts", "nonce");
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn an_empty_group_list_is_refused_locally_without_any_http_call() {
        let adapter = AkamaiAdapter {
            client: reqwest::Client::new(),
            credentials: EdgeGridCredentials {
                host: "h".to_string(),
                client_token: "ct".to_string(),
                client_secret: "cs".to_string(),
                access_token: "at".to_string(),
            },
        };
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[],
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ),
            "{outcome:?}"
        );
    }
    #[test]
    // Published AkamaiOPEN-edgegrid-python fixtures, revision
    // 42640cbf8386736a90a1b8791bbe93d523b8256a, first three cases.
    // Apache-2.0; see tests/fixtures/edgegrid/LICENSE and SOURCE.json.
    // Expected signatures are upstream constants, not recomputed by this signer.
    fn official_edgegrid_known_answers() {
        let creds = EdgeGridCredentials {
            host: "akaa-baseurl-xxxxxxxxxxx-xxxxxxxxxxxxx.luna.akamaiapis.net".into(),
            client_token: "akab-client-token-xxx-xxxxxxxxxxxxxxxx".into(),
            client_secret: "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx=".into(),
            access_token: "akab-access-token-xxx-xxxxxxxxxxxxxxxx".into(),
        };
        assert_eq!(
            sign_edgegrid(
                &creds,
                "GET",
                "/",
                "",
                "20140321T19:34:21+0000",
                "nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
            ),
            "EG1-HMAC-SHA256 client_token=akab-client-token-xxx-xxxxxxxxxxxxxxxx;access_token=akab-access-token-xxx-xxxxxxxxxxxxxxxx;timestamp=20140321T19:34:21+0000;nonce=nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx;signature=tL+y4hxyHxgWVD30X3pWnGKHcPzmrIF+LThiAOhMxYU=",
            "simple GET"
        );
        assert_eq!(
            sign_edgegrid(
                &creds,
                "GET",
                "/testapi/v1/t1?p1=1&p2=2",
                "",
                "20140321T19:34:21+0000",
                "nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
            ),
            "EG1-HMAC-SHA256 client_token=akab-client-token-xxx-xxxxxxxxxxxxxxxx;access_token=akab-access-token-xxx-xxxxxxxxxxxxxxxx;timestamp=20140321T19:34:21+0000;nonce=nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx;signature=hKDH1UlnQySSHjvIcZpDMbQHihTQ0XyVAKZaApabdeA=",
            "GET with querystring"
        );
        assert_eq!(
            sign_edgegrid(
                &creds,
                "POST",
                "/testapi/v1/t3",
                "datadatadatadatadatadatadatadata",
                "20140321T19:34:21+0000",
                "nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
            ),
            "EG1-HMAC-SHA256 client_token=akab-client-token-xxx-xxxxxxxxxxxxxxxx;access_token=akab-access-token-xxx-xxxxxxxxxxxxxxxx;timestamp=20140321T19:34:21+0000;nonce=nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx;signature=hXm4iCxtpN22m4cbZb4lVLW5rhX8Ca82vCFqXzSTPe4=",
            "POST inside limit"
        );
    }
}
