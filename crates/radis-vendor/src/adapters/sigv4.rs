//! AWS Signature Version 4 request signing, hand-rolled.
//!
//! This local implementation avoids an AWS SDK dependency, but makes this
//! project responsible for maintaining and validating the signer. Tests pin
//! complete signatures against a separate Python standard-library calculation;
//! they do not establish interoperability with a live AWS account.
//!
//! # The algorithm
//!
//! Four steps, per AWS's own specification:
//!
//! 1. **Canonical request** — method, URI, query, headers, signed-header
//!    list, and the hex SHA-256 of the payload, joined by newlines.
//! 2. **String to sign** — the algorithm name, the timestamp, the
//!    credential scope, and the hex SHA-256 of the canonical request.
//! 3. **Signing key** — an HMAC chain over date, region, service and the
//!    literal `aws4_request`, starting from `"AWS4" + secret`. The chain
//!    exists so a derived key can be scoped to one day, one region and
//!    one service rather than the long-lived secret travelling further
//!    than it must.
//! 4. **Signature** — HMAC of the string-to-sign under that key, hex.
//!
//! # What is deliberately narrow here
//!
//! This signs exactly the shape CloudFront's `CreateInvalidation` and
//! `GetInvalidation` need: a small set of headers, no query string worth
//! canonicalizing, and a path made of literal segments and a distribution
//! ID. It is **not** a general SigV4 implementation, and two omissions
//! would matter if it were used as one:
//!
//! - **Path segments are not URI-encoded.** CloudFront distribution IDs
//!   are alphanumeric, so every path this signs is already canonical.
//!   Signing an arbitrary path containing spaces or non-ASCII would
//!   produce a signature AWS rejects.
//! - **The canonical query is empty.** Callers must not supply a query
//!   in `path`; the CloudFront calls here carry none.
//!
//! These are caller preconditions, not general-purpose canonicalization.
//! Widening the supported request shape requires new canonicalization and
//! independently checked vectors.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use super::civil::utc_parts;

type HmacSha256 = Hmac<Sha256>;

/// The algorithm name AWS expects, and the one this module implements.
pub(crate) const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// Lowercase hex, without a dependency for sixteen characters.
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex(&hasher.finalize())
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// `YYYYMMDDTHHMMSSZ`, the only timestamp format SigV4 accepts.
#[must_use]
pub(crate) fn amz_date(unix_seconds: i64) -> String {
    let (y, m, d, hh, mm, ss) = utc_parts(unix_seconds);
    format!("{y:04}{m:02}{d:02}T{hh:02}{mm:02}{ss:02}Z")
}

/// Everything one signed request needs from its caller.
pub(crate) struct SigningInput<'a> {
    /// HTTP method, uppercase.
    pub method: &'a str,
    /// Host header value, which is also part of the canonical headers.
    pub host: &'a str,
    /// Absolute request path. Must already be canonical — see module docs.
    pub path: &'a str,
    /// Request body, empty for GET.
    pub payload: &'a [u8],
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    /// `YYYYMMDDTHHMMSSZ`, from [`amz_date`].
    pub amz_date: &'a str,
}

/// The headers a signed request must carry, in the order AWS canonicalizes
/// them: `(name, value)` pairs including the finished `Authorization`.
#[must_use]
pub(crate) fn sign(input: &SigningInput<'_>) -> Vec<(&'static str, String)> {
    let datestamp = &input.amz_date[..8];
    let payload_hash = sha256_hex(input.payload);

    // Canonical headers must be sorted by lowercase name, and these three
    // already are: host < x-amz-content-sha256 < x-amz-date.
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_headers = format!(
        "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n",
        input.host, payload_hash, input.amz_date
    );

    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        input.method, input.path, "", canonical_headers, signed_headers, payload_hash
    );

    let scope = format!(
        "{}/{}/{}/aws4_request",
        datestamp, input.region, input.service
    );
    let string_to_sign = format!(
        "{}\n{}\n{}\n{}",
        ALGORITHM,
        input.amz_date,
        scope,
        sha256_hex(canonical_request.as_bytes())
    );

    // The derivation chain: each step narrows what the resulting key can
    // sign for, so the long-lived secret never signs a request directly.
    let k_date = hmac(
        format!("AWS4{}", input.secret_access_key).as_bytes(),
        datestamp.as_bytes(),
    );
    let k_region = hmac(&k_date, input.region.as_bytes());
    let k_service = hmac(&k_region, input.service.as_bytes());
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = hex(&hmac(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "{} Credential={}/{}, SignedHeaders={}, Signature={}",
        ALGORITHM, input.access_key_id, scope, signed_headers, signature
    );

    vec![
        ("x-amz-date", input.amz_date.to_string()),
        ("x-amz-content-sha256", payload_hash),
        ("authorization", authorization),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Public AWS example credentials, not private account material.
    /// The fixtures below are locally calculated, not AWS-published vectors.
    const EXAMPLE_KEY_ID: &str = "AKIDEXAMPLE";
    const EXAMPLE_SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    fn input<'a>(payload: &'a [u8], date: &'a str) -> SigningInput<'a> {
        SigningInput {
            method: "POST",
            host: "cloudfront.amazonaws.com",
            path: "/2020-05-31/distribution/E123/invalidation",
            payload,
            access_key_id: EXAMPLE_KEY_ID,
            secret_access_key: EXAMPLE_SECRET,
            region: "us-east-1",
            service: "cloudfront",
            amz_date: date,
        }
    }

    #[test]
    fn signing_is_deterministic_for_one_instant_and_payload() {
        // The property every signature scheme must have and which a
        // careless use of "now" inside the signer would destroy.
        let a = sign(&input(b"<x/>", "20260825T093007Z"));
        let b = sign(&input(b"<x/>", "20260825T093007Z"));
        assert_eq!(a, b);
    }

    #[test]
    fn a_different_payload_produces_a_different_signature() {
        let a = sign(&input(b"<x/>", "20260825T093007Z"));
        let b = sign(&input(b"<y/>", "20260825T093007Z"));
        assert_ne!(a, b, "the payload hash is part of the canonical request");
    }

    #[test]
    fn a_different_second_produces_a_different_signature() {
        let a = sign(&input(b"<x/>", "20260825T093007Z"));
        let b = sign(&input(b"<x/>", "20260825T093008Z"));
        assert_ne!(a, b);
    }

    #[test]
    fn the_credential_scope_names_the_day_region_and_service() {
        let headers = sign(&input(b"", "20260825T093007Z"));
        let auth = &headers
            .iter()
            .find(|(name, _)| *name == "authorization")
            .expect("an authorization header")
            .1;
        assert!(
            auth.contains("Credential=AKIDEXAMPLE/20260825/us-east-1/cloudfront/aws4_request"),
            "{auth}"
        );
        assert!(
            auth.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date"),
            "{auth}"
        );
        assert!(auth.starts_with("AWS4-HMAC-SHA256 "), "{auth}");
    }

    #[test]
    fn the_empty_payload_hash_is_the_documented_sha256_of_nothing() {
        // AWS documents this constant, and every SigV4 implementation
        // gets it wrong in the same way if it hashes "" incorrectly.
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn hex_encodes_low_bytes_with_a_leading_zero() {
        // The classic hand-rolled-hex bug: 0x0a rendering as "a".
        assert_eq!(hex(&[0x00, 0x0a, 0xff]), "000aff");
    }

    #[test]
    fn the_timestamp_format_is_the_one_sigv4_accepts() {
        assert_eq!(amz_date(1_787_650_207), "20260825T093007Z");
        assert_eq!(amz_date(0), "19700101T000000Z");
    }

    #[test]
    fn complete_signatures_match_independent_known_answers() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/sigv4.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let field = |key: &str| case[key].as_str().unwrap();
            let signed = sign(&SigningInput {
                method: field("method"),
                host: field("host"),
                path: field("path"),
                payload: field("payload").as_bytes(),
                access_key_id: field("access_key_id"),
                secret_access_key: field("secret_access_key"),
                region: field("region"),
                service: field("service"),
                amz_date: field("amz_date"),
            });
            assert_eq!(
                signed,
                vec![
                    ("x-amz-date", field("amz_date").to_owned()),
                    (
                        "x-amz-content-sha256",
                        field("expected_payload_hash").to_owned()
                    ),
                    ("authorization", field("expected_authorization").to_owned()),
                ]
            );
        }
    }
}
