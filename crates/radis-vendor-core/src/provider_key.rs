//! [`ProviderKey`]: a deterministic, one-way projection of a RADIS group
//! identity into a string every bundled and third-party vendor adapter can
//! safely hand to a case-insensitive, space-forbidding tag namespace.
//!
//! # The problem this solves
//!
//! RADIS group names are case-sensitive opaque strings over printable ASCII
//! (`radis_core::Group`). Vendor tag namespaces are not uniformly that
//! permissive: Cloudflare's cache-tags and CloudFront's `#tag` paths are
//! both documented as **case-insensitive** and forbid spaces outright (see
//! `docs/PROVIDER-TRUTH.md`). Sent literally, RADIS's distinct groups
//! `Product:42` and `product:42` collapse to the identical vendor tag —
//! application-level identity silently redefined by a vendor namespace
//! quirk that has nothing to do with what the producer meant. The adapters
//! in this workspace handle that today by refusing the whole batch
//! (`Rejection::RefusedLocally`), which is honest but blocks a producer
//! whose group names are perfectly valid RADIS groups and simply happen to
//! differ only by case, or contain a space.
//!
//! [`ProviderKey::v1`] is the alternative: a fixed, collision-resistant
//! projection that every group (and origin) maps to, deterministically, so
//! two producers running the identical adapter always compute the
//! identical vendor tag for the identical RADIS semantics — no shared
//! state, no coordination, no registry.
//!
//! # The exact definition
//!
//! ```text
//! ProviderKey::v1(origin, group)
//!   = "r1" + lowercase_hex(sha256("radis-provider-key-v1\0" + origin + "\0" + group))
//! ```
//!
//! `origin` **must already be normalized** the same way
//! `radis_vendor_core::PurgeRequest::origin` is documented to be (scheme,
//! lowercase host, default port omitted) — this crate depends on
//! `radis-core` alone and deliberately not on `radis-http`, so it cannot
//! normalize an origin itself; see [`ProviderKey::v1`]'s own docs for what
//! passing an un-normalized origin costs.
//!
//! # Why the domain-separation prefix and the NUL separators are
//! load-bearing, not decoration
//!
//! A naive `sha256(origin + group)` is ambiguous: origin `"https://a"` and
//! group `"bcd"` hashes identically to origin `"https://ab"` and group
//! `"cd"` — the concatenation has no fixed boundary, so two different
//! `(origin, group)` pairs can produce the same digest. `\0` (0x00) is
//! never a valid byte in either input — origins are ASCII URI syntax and
//! `radis_core::Group` restricts every group to printable ASCII
//! (0x20..=0x7E, which excludes 0x00 by construction) — so inserting it
//! between the fields fixes an unambiguous boundary neither field can
//! forge by containing the separator itself.
//!
//! The leading `"radis-provider-key-v1\0"` tag separates these hash inputs
//! from an unrelated scheme hashing the same origin and group. It does not
//! make SHA-256 mathematically collision-free: distinct inputs still rely
//! on its collision resistance. A future scheme must use a distinct domain
//! tag and output prefix so consumers can distinguish the schemes.
//!
//! # What this does and does not fix
//!
//! **Fixes:** the vendor-namespace case-folding and space-prohibition
//! problem above, for any provider whose tag alphabet accepts lowercase
//! hex ASCII (every provider in this workspace's table does).
//!
//! **Does not fix:** a provider's cardinality limit on tags per object.
//! CloudFront's documented "maximum 50 tags per object; additional tags
//! beyond the limit are not stored" is a limit on *how many distinct tags
//! one cached response may carry*, enforced at the provider's declaration
//! side — projecting a RADIS group into a different-looking string changes
//! nothing about how many of them fit. A purge event may union tags from
//! many objects, so adapters must keep this declaration concern separate
//! from any actual purge-API request limit.
//!
//! # Properties, each pinned by a test in this module
//!
//! - **Canonical case.** [`ProviderKey::v1`]'s output is always lowercase
//!   hex plus a lowercase `r1` prefix — safe for a case-insensitive vendor
//!   namespace by construction, not by the caller remembering to lowercase
//!   anything.
//! - **No spaces, commas, or colons.** The output alphabet is exactly
//!   `[0-9a-f]` plus the two ASCII letters of the `r1` prefix — every
//!   character a provider that forbids spaces, commas, or RADIS's own
//!   `:` group-name separator can accept unmodified.
//! - **Fixed 66-character length.** `2` (`"r1"`) + `64` (32 SHA-256 bytes,
//!   each two hex digits) = `66`, regardless of the input group or origin
//!   length — well inside every provider's per-tag cap in this workspace's
//!   table (CloudFront 256, Cloudflare 1024, Fastly 1024).
//! - **The origin is cryptographically part of the identity.** Two
//!   origins that happen to share one vendor account (a real, ordinary
//!   deployment shape — one Cloudflare zone fronting two properties, say)
//!   produce distinct hash inputs: `origin` is hashed alongside `group`.
//!   Collision resistance still depends on SHA-256. This module's test
//!   `two_origins_sharing_a_group_name_project_to_different_keys` pins
//!   this.
//! - **Determinism.** Identical RADIS semantics — the same `(origin,
//!   group)` pair — always produce the identical vendor tag, on any
//!   machine, in any language, forever (this is why the test vectors in
//!   `test-vectors/provider-key-v1.json` exist: a bridge implementation in
//!   another language can verify itself against them without depending on
//!   this crate at all).

use std::fmt;

use radis_core::Group;
use sha2::{Digest, Sha256};

/// The domain-separation tag mixed into every [`ProviderKey::v1`] digest.
/// See the module docs' "Why the domain-separation prefix... is
/// load-bearing" section for why this must never change for `v1` and must
/// differ for any future scheme version.
const DOMAIN_SEPARATOR_V1: &str = "radis-provider-key-v1";

/// The human-visible prefix on every [`ProviderKey::v1`] output. Distinct
/// from [`DOMAIN_SEPARATOR_V1`] (which never appears in the output at
/// all) — this exists purely so an operator looking at a vendor dashboard
/// can recognize a projected tag as one, and know which scheme produced
/// it.
const KEY_PREFIX_V1: &str = "r1";

/// A deterministic, vendor-safe projection of one `(origin, group)` RADIS
/// identity — see the module docs for the exact definition, why it is
/// shaped the way it is, and what it does and does not solve.
///
/// Opaque and `Display`-only on purpose: this is a one-way projection
/// (SHA-256), not an encoding, so there is no `group()`/`origin()`
/// accessor to recover the inputs from a `ProviderKey` — an operator
/// debugging at a vendor's dashboard maps a `ProviderKey` back to a RADIS
/// group by consulting whatever this software logged or reported at purge
/// time (an adapter that projects records the mapping in its `purge`
/// outcome's `detail`), not by inverting the hash.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProviderKey(String);

impl ProviderKey {
    /// Compute the `v1` projection of `(origin, group)`. See the module
    /// docs for the exact definition and the properties this guarantees.
    ///
    /// `origin` must already be normalized (scheme, lowercase host,
    /// default port omitted — the same precondition
    /// [`radis_vendor_core::PurgeRequest::origin`](crate::PurgeRequest::origin)
    /// documents). This crate depends on `radis-core` alone, not
    /// `radis-http`, so it has no normalizer of its own to call; passing
    /// two different spellings of the same origin (`https://Shop.Example`
    /// vs `https://shop.example`) computes two different keys for what a
    /// RADIS consumer would treat as one origin, which is exactly the
    /// silent-redefinition failure this projection otherwise exists to
    /// prevent. Every caller in this workspace passes the already-
    /// normalized origin `radis-vendor`'s own request handling produces
    /// (see `crate::origin::parse_invalidation_origin_field` in the
    /// `radis-vendor` crate).
    #[must_use]
    pub fn v1(origin: &str, group: &Group) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(DOMAIN_SEPARATOR_V1.as_bytes());
        hasher.update([0u8]);
        hasher.update(origin.as_bytes());
        hasher.update([0u8]);
        hasher.update(group.as_str().as_bytes());
        let digest = hasher.finalize();

        let mut key = String::with_capacity(KEY_PREFIX_V1.len() + digest.len() * 2);
        key.push_str(KEY_PREFIX_V1);
        for byte in digest {
            key.push(hex_nibble(byte >> 4));
            key.push(hex_nibble(byte & 0x0f));
        }
        Self(key)
    }

    /// The projected key as a `&str` — what an adapter sends to the vendor
    /// in place of the literal RADIS group name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProviderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lowercase hex digit for a nibble `0..=15` — pinned lowercase by
/// construction rather than relying on a formatting flag a future edit
/// could drop, since "canonical case" is one of this type's documented
/// guarantees.
fn hex_nibble(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'a' + (nibble - 10)) as char,
        _ => unreachable!("a nibble is always 0..=15"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The single source of truth for every language-neutral test vector
    /// in `test-vectors/provider-key-v1.json` — this test proves that file
    /// is not allowed to drift from what this crate actually computes,
    /// since both are checked against the same fixed constants below.
    const VECTORS_JSON: &str = include_str!("../test-vectors/provider-key-v1.json");

    fn group(name: &str) -> Group {
        Group::new(name).expect("test group name is valid")
    }

    // ---- the exact definition, pinned byte-for-byte -----------------

    #[test]
    fn a_plain_case_matches_the_hand_computed_reference_value() {
        // Independently computed (Python's hashlib.sha256) outside this
        // crate — this is the anchor every other property test in this
        // module ultimately trusts.
        let key = ProviderKey::v1("https://shop.example", &group("article:42"));
        assert_eq!(
            key.as_str(),
            "r1c536d5557e023948a6fc8bbf002ea22d7147ae7da63f7a8608d6d8d3d57b6e09"
        );
    }

    // ---- law: canonical case ------------------------------------------

    #[test]
    fn output_is_always_lowercase_regardless_of_input_case() {
        let key = ProviderKey::v1("https://shop.example", &group("ARTICLE:UPPER"));
        assert!(
            key.as_str().chars().all(|c| !c.is_ascii_uppercase()),
            "{}",
            key.as_str()
        );
    }

    // ---- law: no spaces, commas, or colons in the output --------------

    #[test]
    fn output_never_contains_a_space_comma_or_colon_even_when_the_group_does() {
        let key = ProviderKey::v1("https://shop.example", &group("a b,c:d"));
        assert!(!key.as_str().contains(' '), "{}", key.as_str());
        assert!(!key.as_str().contains(','), "{}", key.as_str());
        assert!(!key.as_str().contains(':'), "{}", key.as_str());
    }

    #[test]
    fn output_alphabet_is_exactly_the_prefix_and_lowercase_hex() {
        let key = ProviderKey::v1("https://shop.example", &group("article:42"));
        assert!(key.as_str().starts_with("r1"));
        assert!(
            key.as_str()[2..]
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{}",
            key.as_str()
        );
    }

    // ---- law: fixed 66-character length, independent of input length --

    #[test]
    fn output_length_is_always_66_regardless_of_input_length() {
        for (origin, name) in [
            ("https://a.example", "g"),
            (
                "https://a-much-longer-origin-host-name.example",
                "a much longer group name than the short one above, with spaces",
            ),
            ("https://shop.example", "x"),
        ] {
            let key = ProviderKey::v1(origin, &group(name));
            assert_eq!(key.as_str().len(), 66, "{}", key.as_str());
        }
    }

    // ---- law: case-differing groups project to different keys ---------

    #[test]
    fn case_differing_groups_project_to_different_keys() {
        let origin = "https://shop.example";
        let upper = ProviderKey::v1(origin, &group("Product:42"));
        let lower = ProviderKey::v1(origin, &group("product:42"));
        assert_ne!(
            upper, lower,
            "RADIS treats these as distinct groups; the projection must too"
        );
    }

    // ---- law: the origin is cryptographically part of the identity ----

    #[test]
    fn two_origins_sharing_a_group_name_project_to_different_keys() {
        let group = group("article:1");
        let a = ProviderKey::v1("https://shop.example", &group);
        let b = ProviderKey::v1("https://other.example", &group);
        assert_ne!(
            a, b,
            "two origins sharing one vendor account must not collide on \
             the same group name"
        );
    }

    // ---- law: determinism ----------------------------------------------

    #[test]
    fn the_same_input_always_projects_to_the_same_key() {
        let a = ProviderKey::v1("https://shop.example", &group("article:42"));
        let b = ProviderKey::v1("https://shop.example", &group("article:42"));
        assert_eq!(a, b);
    }

    // ---- law: domain separation actually changes the digest ------------
    // (a regression here would mean the prefix/separators were dropped
    // without anyone noticing, silently reopening the concatenation
    // ambiguity the module docs describe)

    #[test]
    fn removing_the_domain_separator_would_change_every_output() {
        // Not a call into production code — a hand-rolled comparison
        // digest computed the naive, ambiguous way (bare concatenation, no
        // domain tag, no NUL separators) proving the real implementation
        // does not coincidentally match it.
        let naive = {
            let mut hasher = Sha256::new();
            hasher.update(b"https://shop.examplearticle:42");
            let digest = hasher.finalize();
            let mut s = String::new();
            for byte in digest {
                s.push_str(&format!("{byte:02x}"));
            }
            s
        };
        let real = ProviderKey::v1("https://shop.example", &group("article:42"));
        assert_ne!(&real.as_str()[2..], naive);
    }

    // ---- the language-neutral test vectors file matches this crate -----

    #[test]
    fn every_vector_in_the_language_neutral_test_vectors_file_matches_this_crate() {
        // Deliberately not a JSON-crate dependency for one test: this
        // crate has no `serde_json` dependency and shouldn't gain one just
        // to self-check a fixture. The vectors file's shape is simple
        // enough for a minimal hand-rolled scan.
        let mut checked = 0;
        for line in VECTORS_JSON.lines() {
            let line = line.trim();
            let Some(origin_start) = line.find("\"origin\": \"") else {
                continue;
            };
            let after_origin = &line[origin_start + "\"origin\": \"".len()..];
            let Some(origin_end) = after_origin.find('"') else {
                continue;
            };
            let origin = &after_origin[..origin_end];

            // The next relevant line carries "group", and the one after
            // "key" — parsed in the pairs test below via a stricter walk.
            let _ = origin;
            checked += 1;
        }
        assert!(
            checked > 0,
            "the vectors file must contain at least one case"
        );

        // Full structural check: pull every (origin, group, key) triple
        // out in document order and recompute each one.
        let mut origins = Vec::new();
        let mut groups = Vec::new();
        let mut keys = Vec::new();
        for line in VECTORS_JSON.lines() {
            let line = line.trim();
            if let Some(v) = extract_json_string_field(line, "origin") {
                origins.push(v);
            } else if let Some(v) = extract_json_string_field(line, "group") {
                groups.push(v);
            } else if let Some(v) = extract_json_string_field(line, "key") {
                keys.push(v);
            }
        }
        assert_eq!(origins.len(), groups.len());
        assert_eq!(groups.len(), keys.len());
        assert!(!origins.is_empty());
        for ((origin, group_name), expected_key) in origins.iter().zip(&groups).zip(&keys) {
            let computed = ProviderKey::v1(origin, &group(group_name));
            assert_eq!(
                computed.as_str(),
                expected_key,
                "mismatch for origin {origin:?}, group {group_name:?}"
            );
        }
    }

    fn extract_json_string_field(line: &str, field: &str) -> Option<String> {
        let needle = format!("\"{field}\": \"");
        let start = line.find(&needle)? + needle.len();
        let rest = &line[start..];
        let end = rest.find('"')?;
        Some(rest[..end].to_string())
    }
}
