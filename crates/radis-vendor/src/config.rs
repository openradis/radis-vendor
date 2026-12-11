//! Static TOML configuration: listen address, `radis-vendor`'s own auth
//! token, the origins it is authorized to invalidate for, and the *fleet*
//! of targets it fans a purge out to.
//!
//! ```toml
//! [listen]
//! address = "0.0.0.0:8091"
//!
//! [auth]
//! token_env = "RADIS_VENDOR_TOKEN"
//! invalidate_origins = ["https://shop.example"]
//!
//! [limits]
//! max_header_bytes = 65536      # optional, defaults to 65536 (64 KiB)
//! max_header_members = 4096     # optional, defaults to 4096
//!
//! [fanout]
//! max_target_concurrency = 8    # optional, defaults to 8
//!
//! [[targets]]
//! name = "cloudflare-main"      # unique, operator-chosen — diagnostics only
//! kind = "cloudflare"            # cloudflare | fastly | cloudfront | akamai | bunny | myra | custom
//!
//! [targets.cloudflare]
//! zone_id = "..."
//! api_token_env = "CLOUDFLARE_TOKEN"
//! project_group_keys = false    # optional, defaults to false — see below
//!
//! # A second target fans the SAME invalidation to a second CDN. This is
//! # the multi-target case; a deployment running exactly one CDN simply
//! # has one [[targets]] table, which stays the common case (see below).
//! # [[targets]]
//! # name = "fastly-main"
//! # kind = "fastly"
//! #
//! # [targets.fastly]
//! # service_id = "..."
//! # api_token_env = "FASTLY_TOKEN"
//!
//! # [mtls]                      # optional, requires the `mtls` feature
//! # client_cert_path = "/etc/radis-vendor/client.crt"
//! # client_key_path = "/etc/radis-vendor/client.key"
//! ```
//!
//! # `[[targets]]`, not `[adapter]`
//!
//! An earlier version of this config had exactly one `[adapter]` table: one
//! process, one CDN. An operator running both Cloudflare and Fastly — a
//! real, ordinary deployment shape — had no way to fan a single
//! invalidation to both from one `radis-vendor` process. `[[targets]]` is a
//! list for exactly that reason: each entry is a full target (an operator
//! chosen `name`, used only for diagnostics and per-target reporting, plus
//! that target's own `kind` and `[targets.<kind>]` settings — the identical
//! shape the old single `[adapter]`/`[adapter.<kind>]` pair had). **A
//! single-target config is still just one `[[targets]]` table** — nothing
//! about the common case got harder; see the example above.
//!
//! `POST /vendor/invalidate` fans a purge out to *every* configured target,
//! concurrently, and answers its own success status (`202`) only when every
//! target accepted — see `crate` root docs and `fanout` for the full
//! all-target acceptance contract and the consequences of retrying it.
//! RADIS invalidation intent is logically idempotent, but that does not
//! prove a proprietary purge retry is side-effect-free: repeated delivery
//! still consumes network, compute, provider quota, and possibly money.
//! `[fanout] max_target_concurrency` bounds how many of one invalidation's
//! target calls run at once — mirrors `radis-sync`'s identical
//! `max_edge_concurrency` knob and its worst-case-latency reasoning (an
//! accepted event can take up to `⌈targets.len() / max_target_concurrency⌉`
//! waves in the worst case, each bounded by however long the slowest
//! target's own HTTP client takes to answer or fail).
//!
//! # There is no `§5` endpoint, and so no flag to ask for one
//!
//! An earlier version of this config had `[targets.cloudfront]
//! fence_await_secs` and `[targets.custom] operator_declares_synchronous`
//! double as the ask for the delivery profile's own `§5` out-of-band
//! endpoint: configure one, and `radis-vendor` would additionally route
//! `POST /.well-known/radis/invalidate` and answer its `204` on the
//! strength of it. That endpoint is gone — see `crate` root docs, "Why
//! there is no `§5` endpoint here anymore," for the full reasoning
//! (`GetInvalidation: Completed` means CloudFront finished processing an
//! invalidation batch, not that the named RADIS group is fenced against
//! being served stale). There is therefore no mixed-capability startup
//! error to worry about either: every target's outcome is reported on
//! `/vendor/invalidate` on its own terms, and there is nothing for a
//! *combination* of targets to get wrong.
//!
//! `[targets.cloudfront] completion_await_secs` still exists and still
//! does something real: when positive, `/vendor/invalidate` calls that
//! target's bounded `GetInvalidation` poll and reports `provider_completed`
//! if it observes `Completed` within the bound — the strongest per-target
//! assurance this crate can report, just no longer presented as spec §5's
//! own endpoint. `[targets.custom] operator_declares_synchronous` still
//! exists too, and still labels a successful purge
//! `PurgeOutcome::AcceptedOperatorClaimedSynchronous` rather than a bare
//! `Accepted` — an operator's claim about their own endpoint is still
//! worth recording distinctly, it simply no longer opens a second HTTP
//! route either. Neither field exists in `cloudflare`'s, `fastly`'s, or
//! `akamai`'s settings structs at all, so setting either on one of those
//! is not a startup error to catch — it is a field name `serde` has never
//! heard of, refused at config-parse time.
//!
//! # `project_group_keys`: opt-in provider-key projection, per target
//!
//! `[targets.cloudflare]` and `[targets.cloudfront]` both accept
//! `project_group_keys` (boolean, **default `false`**). Cloudflare and
//! CloudFront tags are documented as case-insensitive and forbid spaces
//! outright; RADIS group names are case-sensitive and permit them. Sent
//! literally, RADIS's distinct groups `Product:42` and `product:42`
//! collapse to one vendor tag — the vendor's namespace quirk silently
//! redefining application-level identity. With `project_group_keys =
//! true`, that adapter instead sends
//! `radis_vendor_core::ProviderKey::v1(origin, group)` for every group —
//! a deterministic, collision-resistant projection (see that type's own
//! docs for the exact definition) that never collides on case and never
//! contains a space, so the adapter's usual representability refusal
//! (`Rejection::RefusedLocally` for a comma, a space, an uppercase
//! collision) never triggers for a projected batch.
//!
//! **Default `false`, deliberately.** An operator who already has literal
//! RADIS group names as vendor tags in production — dashboards built
//! against them, existing purge history keyed by them — must not have
//! those tags silently start meaning something else the moment this crate
//! is upgraded. Projection is something an operator opts into, target by
//! target, not something that changes underfoot.
//!
//! **This does not fix a provider's per-object declaration limit.**
//! CloudFront's documented 50-tags-per-object cap ("additional tags
//! beyond the limit are not stored") applies when one cached response is
//! tagged. A purge event can legitimately be the union of groups from
//! many different objects, so the adapter does not reuse that declaration
//! cap as a purge-batch cap. Projection changes neither fact.
//!
//! **An operator debugging at the vendor's dashboard will see an opaque
//! `r1…` string, not the RADIS group name.** Projection is one-way
//! (SHA-256): there is no way to recover the group from the tag by
//! inspecting it. An adapter that projects records the mapping in its
//! `purge` outcome's `detail` at purge time (see `adapters::cloudflare`
//! and `adapters::cloudfront`'s own docs), so the correlation is available
//! from this software's own response/logs even though it is not
//! recoverable from the vendor's tag string alone.
//!
//! Tokens are never written inline — only the *name* of the environment
//! variable that holds them, matching `radis-sync`'s config format: a
//! config file is then safe to commit, and secrets stay wherever the
//! deployment already keeps them.
//!
//! Startup fails fast, with a specific message, rather than starting a
//! process that would misbehave once traffic arrives.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;
use tokio::sync::Semaphore;

/// The default value of `[limits] max_header_bytes`.
pub const DEFAULT_MAX_HEADER_BYTES: usize = 65536;
/// The default value of `[limits] max_header_members`.
pub const DEFAULT_MAX_HEADER_MEMBERS: usize = 4096;

/// The default value of `[fanout] max_target_concurrency`.
///
/// Every configured target is *still* contacted for every event — this
/// only bounds how many of those purge calls are in flight *at once* when
/// the target fleet is larger than the cap. 8 mirrors the ceiling this
/// codebase already uses for the identical shape one level down
/// (`adapters::fastly::MAX_CONCURRENT_PURGES`, the per-key burst inside a
/// single Fastly purge call): a real `radis-vendor` deployment fans out to
/// a handful of CDNs at most, not hundreds, so 8 comfortably covers the
/// common case without throttling it while still capping the worst case
/// for an unusually large target list.
pub const DEFAULT_MAX_TARGET_CONCURRENCY: usize = 8;

/// The parsed, environment-resolved configuration for one `radis-vendor`
/// process.
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Where to listen.
    pub listen: ListenConfig,
    /// Authentication for both endpoints this process exposes.
    pub auth: AuthConfig,
    /// Bounds on the inbound `Cache-Group-Invalidation` field (mirrors
    /// delivery-profile §3.3.4's floors; RES-05-shaped).
    #[serde(default)]
    pub limits: LimitsConfig,
    /// Fan-out concurrency bounds. See [`DEFAULT_MAX_TARGET_CONCURRENCY`].
    #[serde(default)]
    pub fanout: FanoutConfig,
    /// Every target this process fans a purge out to. At least one is
    /// required — see [`Config::load`].
    #[serde(default)]
    pub targets: Vec<TargetConfig>,
    /// Client-certificate authentication, usable by any target's outbound
    /// HTTP client. Requires the `mtls` feature to have any effect; present
    /// without it is a startup error (see [`Config::load`]).
    #[serde(default)]
    pub mtls: Option<MtlsConfig>,
}

/// `[listen]`.
#[derive(Debug, Clone, Deserialize)]
pub struct ListenConfig {
    /// The socket address to bind, e.g. `"0.0.0.0:8091"`.
    pub address: std::net::SocketAddr,
}

/// `[auth]`.
#[derive(Debug, Clone, Deserialize)]
pub struct AuthConfig {
    /// Name of the environment variable holding the bearer token producers
    /// must present.
    pub token_env: String,
    /// Origins this process is authorized to invalidate for. Spellings are
    /// validated here and normalized again at the shared
    /// [`crate::AppState`] construction boundary, so direct library callers
    /// and file-loaded configuration use the same fail-closed comparison.
    /// Spec §5.2.2: authorization is per named origin, not implied by
    /// authentication alone.
    pub invalidate_origins: Vec<String>,
}

/// `[limits]`.
#[derive(Debug, Clone, Deserialize)]
pub struct LimitsConfig {
    /// Maximum combined byte length of `Cache-Group-Invalidation`.
    #[serde(default = "default_max_header_bytes")]
    pub max_header_bytes: usize,
    /// Maximum number of group members in `Cache-Group-Invalidation`.
    #[serde(default = "default_max_header_members")]
    pub max_header_members: usize,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_header_bytes: DEFAULT_MAX_HEADER_BYTES,
            max_header_members: DEFAULT_MAX_HEADER_MEMBERS,
        }
    }
}

fn default_max_header_bytes() -> usize {
    DEFAULT_MAX_HEADER_BYTES
}

fn default_max_header_members() -> usize {
    DEFAULT_MAX_HEADER_MEMBERS
}

/// `[fanout]`: concurrency bounds for fanning one purge out to every
/// configured target.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct FanoutConfig {
    /// Per-event cap on simultaneous target calls. See
    /// [`DEFAULT_MAX_TARGET_CONCURRENCY`].
    pub max_target_concurrency: Option<usize>,
}

/// `[mtls]`: client-certificate material for the adapter's outbound HTTP
/// client. Cross-cutting — any adapter, including `custom`, can present a
/// client certificate.
#[derive(Debug, Clone, Deserialize)]
pub struct MtlsConfig {
    /// Path to a PEM-encoded client certificate (chain).
    pub client_cert_path: std::path::PathBuf,
    /// Path to the PEM-encoded private key for `client_cert_path`.
    pub client_key_path: std::path::PathBuf,
}

/// One `[[targets]]` table: an operator-chosen name plus that target's
/// adapter kind and settings.
///
/// Deserializes `name` and `kind` and then keeps every remaining key
/// (`[targets.<kind>]`, or flat kind-specific fields) as raw TOML, exactly
/// as the old single `[adapter]` table did — so this crate can compile
/// with only a subset of adapters enabled: an adapter's own
/// `Cargo.toml`-feature-gated module owns deserializing its own settings,
/// and a settings table for a not-compiled-in adapter is simply never
/// looked at.
#[derive(Clone, Deserialize)]
pub struct TargetConfig {
    /// Operator-chosen name, unique among the configured targets. Used
    /// only for diagnostics: the startup banner and per-target entries in
    /// `/vendor/invalidate`'s response body.
    pub name: String,
    /// Which adapter this target uses: `"cloudflare"`, `"fastly"`,
    /// `"cloudfront"`, `"akamai"`, `"bunny"`, `"myra"`, or `"custom"`.
    pub kind: String,
    /// `[targets.cloudflare]`, `[targets.fastly]`, etc., as raw TOML
    /// tables keyed by kind name, deserialized lazily by whichever
    /// adapter module is compiled in.
    /// Debug output omits these values: custom endpoint URLs can contain secrets.
    #[serde(flatten)]
    pub settings: HashMap<String, toml::Value>,
}

impl std::fmt::Debug for TargetConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TargetConfig")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Config {
    /// Load and validate a configuration file at `path`.
    ///
    /// Resolves every `*_env` field against the process environment
    /// immediately (returning the resolved secret is the caller's job —
    /// this only validates presence and non-emptiness) and validates every
    /// configured origin. The shared [`crate::AppState`] boundary performs
    /// canonical normalization for both this path and direct library use.
    ///
    /// # Errors
    ///
    /// A specific message naming the missing file, the malformed TOML, an
    /// empty `invalidate_origins`, an origin that does not parse as a bare
    /// URI origin, a named environment variable that is missing or empty,
    /// an `[mtls]` table present without the `mtls` feature compiled in, no
    /// `[[targets]]` table at all, two `[[targets]]` tables sharing a
    /// `name`, a `max_header_bytes`/`max_header_members` of `0`, or a
    /// `[fanout] max_target_concurrency` of `0` or above
    /// [`Semaphore::MAX_PERMITS`].
    ///
    /// This does **not** build any adapter — that happens in
    /// `radis-vendor`'s `main.rs`, from per-adapter, feature-gated code
    /// this crate does not itself depend on — so a malformed
    /// `[targets.<kind>]` table (an unknown field, a missing required one)
    /// surfaces there, not here.
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let mut config: Config =
            toml::from_str(&raw).map_err(|e| format!("could not parse {}: {e}", path.display()))?;
        config.validate()?;
        config.auth.invalidate_origins = crate::normalize_origins(&config.auth.invalidate_origins)?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        if std::env::var(&self.auth.token_env)
            .map(|v| v.is_empty())
            .unwrap_or(true)
        {
            return Err(format!(
                "[auth] token_env names {:?}, which is unset or empty in this process's \
                 environment",
                self.auth.token_env
            ));
        }
        if self.auth.invalidate_origins.is_empty() {
            return Err(
                "[auth] invalidate_origins must name at least one origin — an empty allowlist \
                 authorizes nothing, which is almost certainly not what was intended"
                    .to_string(),
            );
        }
        for origin in &self.auth.invalidate_origins {
            if radis_http::UriOrigin::parse(origin).is_err() {
                return Err(format!(
                    "[auth] invalidate_origins entry {origin:?} is not a valid URI origin \
                     (scheme://host[:port], no path/query/fragment)"
                ));
            }
        }
        if self.limits.max_header_bytes == 0 {
            return Err("[limits] max_header_bytes must be at least 1".to_string());
        }
        if self.limits.max_header_members == 0 {
            return Err("[limits] max_header_members must be at least 1".to_string());
        }
        if self.mtls.is_some() && !cfg!(feature = "mtls") {
            return Err(
                "[mtls] is configured but this binary was not built with the `mtls` feature"
                    .to_string(),
            );
        }

        if self.targets.is_empty() {
            return Err(
                "no targets configured: add at least one [[targets]] table (name + kind, e.g. \
                 name = \"main\", kind = \"custom\") — a purge fans out to every configured \
                 target and requires every one of them to accept, so there must be at least one"
                    .to_string(),
            );
        }
        let mut seen_names = std::collections::HashSet::with_capacity(self.targets.len());
        for target in &self.targets {
            if !seen_names.insert(target.name.as_str()) {
                return Err(format!(
                    "duplicate target name {:?}: every [[targets]].name must be unique",
                    target.name
                ));
            }
        }

        if let Some(max_target_concurrency) = self.fanout.max_target_concurrency {
            if max_target_concurrency == 0 {
                return Err("[fanout] max_target_concurrency must be at least 1".to_string());
            }
            if max_target_concurrency > Semaphore::MAX_PERMITS {
                return Err(format!(
                    "[fanout] max_target_concurrency {max_target_concurrency} exceeds Tokio's \
                     maximum semaphore capacity of {}",
                    Semaphore::MAX_PERMITS
                ));
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_temp(contents: &str) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "radis-vendor-config-test-{}-{:?}.toml",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::write(&path, contents).unwrap();
        path
    }

    // These tests never call `std::env::set_var`/`remove_var` — both are
    // `unsafe fn` as of the 2024 edition (they are not thread-safe against
    // a concurrent read), and this crate's `#![forbid(unsafe_code)]` means
    // no local `#[allow]` could get one past that even in a test. Instead:
    // `PATH` stands in for "a variable that is certainly set and
    // non-empty" (true in any environment capable of running `cargo
    // test`), and a name nobody would plausibly export
    // (`RADIS_VENDOR_CONFIG_TEST_TOKEN_DEFINITELY_UNSET`) stands in for
    // "certainly unset" — both without this process mutating its own
    // environment, which would race every other test in this binary
    // regardless of the `unsafe` question.
    const MINIMAL: &str = r#"
[listen]
address = "127.0.0.1:0"

[auth]
token_env = "PATH"
invalidate_origins = ["https://shop.example"]

[[targets]]
name = "main"
kind = "custom"

[targets.custom]
url = "https://internal-cache.example/purge"
"#;

    #[test]
    fn a_minimal_config_loads_when_its_token_env_is_set() {
        let path = write_temp(MINIMAL);
        let config = Config::load(&path);
        std::fs::remove_file(&path).ok();
        assert!(config.is_ok(), "{config:?}");
        let config = config.unwrap();
        assert_eq!(config.targets.len(), 1);
        assert_eq!(config.targets[0].name, "main");
        assert_eq!(config.targets[0].kind, "custom");
    }

    /// A single-target config — still expressible as exactly one
    /// `[[targets]]` table, and still the common case this crate expects
    /// most deployments to use.
    #[test]
    fn a_single_target_config_is_the_common_case_and_still_loads() {
        let path = write_temp(MINIMAL);
        let config = Config::load(&path);
        std::fs::remove_file(&path).ok();
        assert!(config.is_ok(), "{config:?}");
    }

    #[test]
    fn a_multi_target_config_loads_with_every_target_kept_distinct() {
        let contents = format!(
            "{MINIMAL}\n\
             [[targets]]\n\
             name = \"second\"\n\
             kind = \"custom\"\n\
             \n\
             [targets.custom]\n\
             url = \"https://second-cache.example/purge\"\n"
        );
        let path = write_temp(&contents);
        let config = Config::load(&path).expect("valid multi-target config");
        std::fs::remove_file(&path).ok();
        assert_eq!(config.targets.len(), 2);
        assert_eq!(config.targets[0].name, "main");
        assert_eq!(config.targets[1].name, "second");
    }

    #[test]
    fn missing_token_env_is_a_load_error_naming_the_variable() {
        let contents = MINIMAL.replace(
            "token_env = \"PATH\"",
            "token_env = \"RADIS_VENDOR_CONFIG_TEST_TOKEN_DEFINITELY_UNSET\"",
        );
        let path = write_temp(&contents);
        let err = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(
            err.contains("RADIS_VENDOR_CONFIG_TEST_TOKEN_DEFINITELY_UNSET"),
            "{err}"
        );
    }

    #[test]
    fn empty_invalidate_origins_is_a_load_error() {
        let contents = MINIMAL.replace(
            r#"invalidate_origins = ["https://shop.example"]"#,
            "invalidate_origins = []",
        );
        let path = write_temp(&contents);
        let err = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(err.contains("invalidate_origins"), "{err}");
    }

    #[test]
    fn a_malformed_origin_is_a_load_error() {
        let contents = MINIMAL.replace(
            r#"invalidate_origins = ["https://shop.example"]"#,
            r#"invalidate_origins = ["shop.example/path"]"#,
        );
        let path = write_temp(&contents);
        let err = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(err.contains("shop.example/path"), "{err}");
    }

    #[test]
    fn zero_targets_is_a_specific_startup_error() {
        let no_targets = r#"
            [listen]
            address = "127.0.0.1:0"
            [auth]
            token_env = "PATH"
            invalidate_origins = ["https://shop.example"]
        "#;
        let path = write_temp(no_targets);
        let err = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(err.contains("no targets configured"), "{err}");
    }

    /// Duplicate target names are a startup error: `radis-vendor` reports
    /// per-target outcomes by name in `/vendor/invalidate`'s response body,
    /// and two targets sharing a name would make those reports ambiguous.
    #[test]
    fn duplicate_target_names_are_a_specific_startup_error() {
        let dup = format!(
            "{MINIMAL}\n\
             [[targets]]\n\
             name = \"main\"\n\
             kind = \"custom\"\n\
             \n\
             [targets.custom]\n\
             url = \"https://second-cache.example/purge\"\n"
        );
        let path = write_temp(&dup);
        let err = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(err.contains("duplicate"), "{err}");
        assert!(err.contains("main"), "{err}");
    }

    #[test]
    fn zero_max_target_concurrency_is_a_specific_startup_error() {
        let bad = format!("{MINIMAL}\n[fanout]\nmax_target_concurrency = 0\n");
        let path = write_temp(&bad);
        let err = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(err.contains("max_target_concurrency"), "{err}");
    }

    #[test]
    fn max_target_concurrency_above_semaphore_capacity_is_a_startup_error() {
        let too_many = Semaphore::MAX_PERMITS + 1;
        let bad = format!("{MINIMAL}\n[fanout]\nmax_target_concurrency = {too_many}\n");
        let path = write_temp(&bad);
        let err = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(err.contains("max_target_concurrency"), "{err}");
        assert!(err.contains("semaphore capacity"), "{err}");
    }

    #[test]
    fn max_target_concurrency_can_be_overridden() {
        let with_override = format!("{MINIMAL}\n[fanout]\nmax_target_concurrency = 3\n");
        let path = write_temp(&with_override);
        let config = Config::load(&path).expect("valid config");
        std::fs::remove_file(&path).ok();
        assert_eq!(config.fanout.max_target_concurrency, Some(3));
    }
}
