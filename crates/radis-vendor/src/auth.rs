//! Bearer authentication for `POST /vendor/invalidate`, `radis-vendor`'s
//! own contract (spec §5.4: authentication is a MUST for the delivery
//! profile's identical request shape, and this project follows the same
//! rule even though this endpoint is not itself part of the profile).
//!
//! Checked before anything else about the request is read, so an
//! unauthenticated caller can never use response differences to learn
//! whether its `Cache-Group-Invalidation` value would have parsed (spec
//! §5.3, "Authentication precedes parsing" — the same probing risk applies
//! to any endpoint that authenticates before it validates).

/// The result of checking a request's `Authorization` header against
/// `radis-vendor`'s own configured token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthDecision {
    /// The credential is exactly the configured token.
    Ok,
    /// Rejected. The `&'static str` is the `WWW-Authenticate` challenge
    /// value to send back (RFC 9110 §11.6.1).
    Unauthorized(&'static str),
}

/// Check `authorization` (the raw `Authorization` request header value, if
/// present) against `token`.
///
/// Always answers with a 401-shaped [`AuthDecision::Unauthorized`] on
/// rejection, never a 403: delivery-profile §5.3 permits either for a
/// rejected credential, and picking one uniformly keeps this decision a
/// pure function of the two inputs.
#[must_use]
pub fn authenticate(token: &str, authorization: Option<&str>) -> AuthDecision {
    if token.is_empty() {
        return AuthDecision::Unauthorized("Bearer error=\"invalid_token\"");
    }
    let Some(value) = authorization else {
        return AuthDecision::Unauthorized("Bearer");
    };

    let Some(presented) = value.strip_prefix("Bearer ").or_else(|| {
        // RFC 9110 requires the scheme name to be matched case-insensitively.
        let (scheme, rest) = value.split_once(' ')?;
        scheme.eq_ignore_ascii_case("bearer").then_some(rest)
    }) else {
        return AuthDecision::Unauthorized(
            "Bearer error=\"invalid_request\", error_description=\"expected a Bearer credential\"",
        );
    };

    if constant_time_eq(presented.trim().as_bytes(), token.as_bytes()) {
        AuthDecision::Ok
    } else {
        // RFC 6750 §3.1: an invalid token is a 401, not a 403.
        AuthDecision::Unauthorized("Bearer error=\"invalid_token\"")
    }
}

/// Compare two byte strings without leaking the position of the first
/// difference through timing.
///
/// The length is not secret (an attacker can vary its own token freely),
/// so the early length check is deliberate.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "s3cret-vendor-token";

    #[test]
    fn correct_bearer_token_is_ok() {
        assert_eq!(
            authenticate(TOKEN, Some("Bearer s3cret-vendor-token")),
            AuthDecision::Ok
        );
    }

    #[test]
    fn scheme_name_is_case_insensitive() {
        assert_eq!(
            authenticate(TOKEN, Some("bearer s3cret-vendor-token")),
            AuthDecision::Ok
        );
    }

    #[test]
    fn missing_credential_is_unauthorized() {
        assert_eq!(
            authenticate(TOKEN, None),
            AuthDecision::Unauthorized("Bearer")
        );
    }

    #[test]
    fn wrong_token_is_unauthorized_with_invalid_token_challenge() {
        assert_eq!(
            authenticate(TOKEN, Some("Bearer wrong")),
            AuthDecision::Unauthorized("Bearer error=\"invalid_token\"")
        );
    }

    #[test]
    fn non_bearer_scheme_is_unauthorized() {
        assert!(matches!(
            authenticate(TOKEN, Some("Basic aGk6dGhlcmU=")),
            AuthDecision::Unauthorized(_)
        ));
    }

    /// Regression: an empty configured credential must never
    /// authenticate (radis-sync: `an_empty_configured_credential_never_authenticates`).
    #[test]
    fn an_empty_configured_credential_never_authenticates() {
        // Positive control: the configured token still authenticates.
        assert_eq!(
            authenticate(TOKEN, Some("Bearer s3cret-vendor-token")),
            AuthDecision::Ok
        );
        for presented in [
            None,
            Some("Bearer "),
            Some("Bearer \t"),
            Some("bearer   "),
            Some("Bearer value"),
        ] {
            assert!(
                matches!(authenticate("", presented), AuthDecision::Unauthorized(_)),
                "{presented:?} authenticated against an empty configured token"
            );
        }
    }

    #[test]
    fn constant_time_eq_is_still_an_equality_test() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(constant_time_eq(b"", b""));
    }
}
