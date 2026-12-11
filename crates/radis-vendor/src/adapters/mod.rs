//! The bundled adapters, one module each, every one behind its own Cargo
//! feature (see the workspace root `README.md` for the feature table).
//!
//! Each adapter implements `radis_vendor_core::VendorAdapter` (and, for
//! `cloudfront` only, `ConfirmingVendorAdapter`) exactly as a third party
//! would from outside this repository — nothing here has private access
//! to anything `radis-vendor-core` does not already expose publicly. See
//! that crate's docs for the trait itself.

// Shared internals. `civil` is calendar arithmetic both signing schemes
// need; `sigv4` is CloudFront's. Neither is part of this crate's public
// surface: an adapter written outside this repository signs its own
// requests, and would not want this crate's opinions about how.
use std::time::Duration;

const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024;
#[cfg(any(
    feature = "custom",
    feature = "cloudflare",
    feature = "fastly",
    feature = "cloudfront",
    feature = "akamai"
))]
const MAX_RESPONSE_EXCERPT_CHARS: usize = 300;

#[cfg(feature = "cloudfront")]
pub(crate) mod civil;
#[cfg(feature = "cloudfront")]
pub(crate) mod sigv4;

#[cfg(feature = "akamai")]
pub mod akamai;
#[cfg(feature = "cloudflare")]
pub mod cloudflare;
#[cfg(feature = "cloudfront")]
pub mod cloudfront;
#[cfg(feature = "custom")]
pub mod custom;
#[cfg(feature = "fastly")]
pub mod fastly;

/// Derive a ProviderKey v1 after validating and normalizing the HTTP origin.
///
/// Application emitters using projected tags must use the same origin/group
/// identity as the purge adapter. This checked boundary accepts equivalent host
/// case/default-port spellings, without changing the v1 projection algorithm.
/// It does not enforce a provider's response-tag count or serialization limits.
///
/// # Errors
/// Rejects origins with paths, query, userinfo or unsupported schemes.
pub fn provider_key(
    origin: &str,
    group: &radis_core::Group,
) -> Result<radis_vendor_core::ProviderKey, String> {
    let origin = radis_http::UriOrigin::parse(origin)
        .map_err(|_| "provider key requires a bare HTTP(S) origin".to_string())?;
    if !matches!(origin.scheme(), "http" | "https") {
        return Err("provider key requires a bare HTTP(S) origin".into());
    }
    Ok(radis_vendor_core::ProviderKey::v1(
        &origin.to_string(),
        group,
    ))
}

/// Build the shared outbound HTTP client every adapter's constructor
/// takes, applying mTLS client-certificate material when the `mtls`
/// feature is compiled in and configured.
///
/// A single client is shared across every configured target in a given
/// process (`radis-vendor` can fan a purge out to several targets at once
/// — see `config::TargetConfig`) rather than each adapter building its
/// own, so connection pooling and TLS configuration are set in one place.
#[cfg(feature = "mtls")]
pub fn build_http_client(
    mtls: Option<&crate::config::MtlsConfig>,
) -> Result<reqwest::Client, String> {
    build_http_client_with_timeout(mtls, DEFAULT_HTTP_TIMEOUT)
}

#[cfg(feature = "mtls")]
fn build_http_client_with_timeout(
    mtls: Option<&crate::config::MtlsConfig>,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    crate::mtls::build_client_with_timeout(mtls, timeout)
}

/// Build the shared outbound HTTP client without mTLS support.
///
/// # Errors
/// Rejects an explicitly supplied client identity when the `mtls` feature
/// is disabled, including calls made directly by an embedding application.
#[cfg(not(feature = "mtls"))]
pub fn build_http_client(
    mtls: Option<&crate::config::MtlsConfig>,
) -> Result<reqwest::Client, String> {
    build_http_client_with_timeout(mtls, DEFAULT_HTTP_TIMEOUT)
}

#[cfg(not(feature = "mtls"))]
fn build_http_client_with_timeout(
    mtls: Option<&crate::config::MtlsConfig>,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    if mtls.is_some() {
        return Err("mTLS configuration requires the mtls feature".into());
    }
    reqwest::Client::builder()
        // A purge acknowledgment belongs to the endpoint the adapter
        // addressed. Following a redirect would let some other resource's
        // success stand in for that endpoint's 3xx response, and could also
        // carry adapter credentials farther than the operator configured.
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())
}

/// Production clients disable redirects. For caller-supplied clients, also
/// refuse an acknowledgement whose final URL differs from the addressed URL.
/// Callers must disable redirects themselves to prevent the extra request;
/// this final-URL check cannot recover a redirect chain back to its start.
pub(crate) async fn send_direct(
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, String> {
    // `reqwest::Error`'s Display appends the full request URL, query
    // included; these strings reach response bodies and evidence records.
    let (client, request) = request.build_split();
    let request = request.map_err(|e| e.without_url().to_string())?;
    let addressed = request.url().clone();
    let response = client
        .execute(request)
        .await
        .map_err(|e| e.without_url().to_string())?;
    if response.url() != &addressed {
        return Err(
            "redirected provider response is not an acknowledgement from the addressed endpoint"
                .into(),
        );
    }
    Ok(response)
}

/// Read a provider response without letting the peer choose the allocation
/// size. Provider payloads consumed here are small JSON or XML documents.
pub(crate) async fn bounded_response_text(
    mut response: reqwest::Response,
) -> Result<String, String> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_RESPONSE_BODY_BYTES as u64)
    {
        return Err(format!(
            "provider response body exceeds {MAX_RESPONSE_BODY_BYTES} bytes"
        ));
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| e.without_url().to_string())?
    {
        let Some(next_len) = body.len().checked_add(chunk.len()) else {
            return Err("provider response body length overflowed".to_string());
        };
        if next_len > MAX_RESPONSE_BODY_BYTES {
            return Err(format!(
                "provider response body exceeds {MAX_RESPONSE_BODY_BYTES} bytes"
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Bound remote text again when it is copied into a diagnostic response.
#[cfg(any(
    feature = "custom",
    feature = "cloudflare",
    feature = "fastly",
    feature = "cloudfront",
    feature = "akamai"
))]
pub(crate) fn response_excerpt(text: &str) -> String {
    text.chars().take(MAX_RESPONSE_EXCERPT_CHARS).collect()
}

#[cfg(all(test, not(feature = "mtls")))]
mod disabled_mtls_tests {
    #[test]
    fn an_explicit_identity_cannot_silently_be_ignored() {
        let mtls = crate::config::MtlsConfig {
            client_cert_path: "/nonexistent/client.pem".into(),
            client_key_path: "/nonexistent/key.pem".into(),
        };
        assert!(
            super::build_http_client(Some(&mtls))
                .unwrap_err()
                .contains("mtls feature")
        );
        assert!(super::build_http_client(None).is_ok());
    }
}

#[cfg(feature = "bunny")]
pub mod bunny;
#[cfg(feature = "myra")]
pub mod myra;
#[cfg(any(feature = "bunny", feature = "myra"))]
mod scoped;

#[cfg(all(test, any(feature = "bunny", feature = "myra")))]
mod scoped_tests;

#[cfg(test)]
mod provider_key_tests {
    use super::provider_key;
    use radis_core::Group;

    #[test]
    fn checked_projection_preserves_vectors_and_origin_isolation() {
        let group = Group::new("article:42").unwrap();
        let expected = "r1c536d5557e023948a6fc8bbf002ea22d7147ae7da63f7a8608d6d8d3d57b6e09";
        for origin in [
            "https://shop.example",
            "https://Shop.Example:443",
            "https://shop.example/",
        ] {
            assert_eq!(provider_key(origin, &group).unwrap().as_str(), expected);
        }
        assert_ne!(
            provider_key("https://other.example", &group)
                .unwrap()
                .as_str(),
            expected
        );
        assert_ne!(
            provider_key("https://shop.example:444", &group)
                .unwrap()
                .as_str(),
            expected
        );
        for invalid in [
            "https://shop.example/path",
            "https://shop.example/?q=1",
            "https://secret@shop.example",
            "ftp://shop.example",
        ] {
            assert!(provider_key(invalid, &group).is_err(), "{invalid}");
        }
    }
}
