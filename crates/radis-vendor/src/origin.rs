//! URI-origin parsing and normalization for `RADIS-Invalidation-Origin`
//! (delivery profile §5.2.1) and the `[auth].invalidate_origins` allowlist
//! it is checked against (§5.2.2), as read by `/vendor/invalidate` — this
//! crate's own contract, not the delivery profile's own out-of-band
//! endpoint (see `crate` root docs).
//!
//! Semantic normalization and Structured Fields decoding are shared
//! through `radis-http`; this module keeps only the `Option<String>`
//! adapter `radis-vendor`'s handlers use.

/// Parse a `RADIS-Invalidation-Origin` field value: one RFC 9651 String
/// Item. The shared parser ignores well-formed unknown parameters, rejects
/// malformed parameters and List-shaped input, then normalizes the URI
/// origin.
#[must_use]
pub fn parse_invalidation_origin_field(raw: &str) -> Option<String> {
    radis_http::parse_invalidation_origin_field(raw)
        .ok()
        .map(|origin| origin.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_parser_reuses_the_shared_string_item_grammar() {
        assert_eq!(
            parse_invalidation_origin_field("\"https://shop.example\"").as_deref(),
            Some("https://shop.example")
        );
        for bad in [
            "not-quoted",
            "\"https://a\", \"https://b\"",
            "\"shop.example\"",
            "",
        ] {
            assert!(
                parse_invalidation_origin_field(bad).is_none(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn normalizes_case_and_default_port() {
        assert_eq!(
            parse_invalidation_origin_field("\"https://Shop.Example:443\"").as_deref(),
            Some("https://shop.example")
        );
    }
}
