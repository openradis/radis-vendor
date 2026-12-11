//! Cross-cutting client-certificate authentication (`--client-cert` /
//! `--client-key` at the CLI, `[mtls]` in config): any adapter, including
//! `custom`, can present a client certificate to its outbound HTTP calls.
//! Real operator need — internal caches and some enterprise CDN endpoints
//! authenticate purge calls by client certificate rather than a bearer
//! token — and orthogonal to which adapter is active, which is why it is
//! implemented once here rather than per adapter.
//!
//! No extra dependency: `reqwest`'s `rustls` feature (already a base
//! dependency of this crate) parses a PEM-encoded certificate and private
//! key directly via [`reqwest::Identity::from_pem`], so this module is
//! only a thin, testable wrapper around reading the two configured files
//! and building the client.

use std::time::Duration;

use crate::config::MtlsConfig;

/// Build the shared outbound HTTP client, applying `mtls`'s certificate
/// and key as a client identity when present.
///
/// # Errors
///
/// A specific message naming the unreadable file, or an identity that
/// `reqwest`/`rustls` rejects as malformed (mismatched cert/key, an
/// unsupported key format, or similar).
pub fn build_client(mtls: Option<&MtlsConfig>) -> Result<reqwest::Client, String> {
    build_client_with_timeout(mtls, Duration::from_secs(30))
}

/// Timed form used by the shared adapter constructor and its tests.
pub(crate) fn build_client_with_timeout(
    mtls: Option<&MtlsConfig>,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    // The response must come from the configured purge endpoint itself.
    // This also prevents an mTLS identity or adapter credential from being
    // offered along a redirect chain the operator did not configure.
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(timeout);
    let Some(mtls) = mtls else {
        return builder.build().map_err(|e| e.to_string());
    };
    let identity = load_identity(mtls)?;
    builder
        .identity(identity)
        .build()
        .map_err(|e| e.to_string())
}

fn load_identity(mtls: &MtlsConfig) -> Result<reqwest::Identity, String> {
    let mut pem = std::fs::read(&mtls.client_cert_path).map_err(|e| {
        format!(
            "could not read client certificate {}: {e}",
            mtls.client_cert_path.display()
        )
    })?;
    let key = std::fs::read(&mtls.client_key_path).map_err(|e| {
        format!(
            "could not read client key {}: {e}",
            mtls.client_key_path.display()
        )
    })?;
    // reqwest::Identity::from_pem accepts one PEM blob containing both the
    // certificate chain and the private key, in either order; a newline
    // between the two files' contents is enough to keep them as distinct
    // PEM blocks even if a file does not already end in one.
    pem.push(b'\n');
    pem.extend_from_slice(&key);
    reqwest::Identity::from_pem(&pem).map_err(|e| {
        format!(
            "client certificate/key at {}/{} is not a valid identity: {e}",
            mtls.client_cert_path.display(),
            mtls.client_key_path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_certificate_file_is_a_named_error() {
        let mtls = MtlsConfig {
            client_cert_path: "/nonexistent/does-not-exist.crt".into(),
            client_key_path: "/nonexistent/does-not-exist.key".into(),
        };
        let err = build_client(Some(&mtls)).unwrap_err();
        assert!(err.contains("does-not-exist.crt"), "{err}");
    }

    #[test]
    fn no_mtls_config_builds_a_plain_client() {
        assert!(build_client(None).is_ok());
    }
}
