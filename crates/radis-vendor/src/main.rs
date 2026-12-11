//! `radis-vendor` binary entry point: parse `--config`, validate it, wire
//! up every configured target, and serve until interrupted.
//!
//! ```sh
//! cargo run -p radis-vendor --features cloudflare -- --config vendor.toml
//! ```
//!
//! See the crate docs (`radis_vendor`) for the two HTTP contracts this
//! process exposes, `config::Config` for the file's shape (a list of
//! `[[targets]]`, one per CDN this process fans a purge out to), and
//! `docs/PROVIDER-TRUTH.md` for what each adapter may honestly claim.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use radis_vendor::config::Config;
use radis_vendor::{AdapterHandle, AppState, HEALTHZ_PATH, TargetHandle, VENDOR_INVALIDATE_PATH};

/// Translate RADIS out-of-band invalidation into vendor CDN purge calls,
/// fanned out to every configured target. Not a conformant RADIS
/// implementation — see README.md.
#[derive(Parser, Debug)]
#[command(
    name = "radis-vendor",
    version,
    about = "Translate RADIS out-of-band invalidation into vendor CDN purge calls, fanned out \
to every configured target. Not a conformant RADIS implementation — see README.md."
)]
struct Cli {
    /// Path to the static TOML configuration file. See `config::Config`
    /// for its shape. Restart to pick up any change — there is no
    /// live-reload.
    #[arg(long)]
    config: PathBuf,
}

/// Build the [`AdapterHandle`] for one `[[targets]]` entry, dispatching to
/// whichever concrete adapter module is compiled in for `kind`.
///
/// Kept in `main.rs` rather than the library because it is the one place
/// that legitimately needs to know about every adapter module at once —
/// `radis-vendor`'s library code otherwise only ever depends on the
/// `AdapterHandle`/`VendorAdapter` seam, never a concrete adapter type
/// directly.
///
/// # Errors
///
/// A message naming the unknown/not-compiled-in adapter kind, a malformed
/// `[targets.<kind>]` table, or whatever the chosen adapter's own
/// constructor returned.
fn build_adapter(
    kind: &str,
    settings: &HashMap<String, toml::Value>,
    client: reqwest::Client,
) -> Result<AdapterHandle, String> {
    let table = |kind: &str| -> Result<toml::Value, String> {
        settings
            .get(kind)
            .cloned()
            .ok_or_else(|| format!("[targets.{kind}] is required when kind = {kind:?}"))
    };

    match kind {
        #[cfg(feature = "custom")]
        "custom" => {
            use radis_vendor::adapters::custom::{CustomAdapter, CustomConfig};
            let settings: CustomConfig = table("custom")?
                .try_into()
                .map_err(|e| format!("[targets.custom]: {e}"))?;
            // `operator_declares_synchronous` changes what this adapter's
            // own `purge` reports (`PurgeOutcome::AcceptedOperatorClaimedSynchronous`
            // vs plain `Accepted`) — it no longer changes which
            // `AdapterHandle` variant wraps it. See `radis_vendor`'s crate
            // root docs, "Why there is no `§5` endpoint here anymore."
            let adapter = CustomAdapter::new(&settings, client)?;
            Ok(AdapterHandle::Plain(Box::new(adapter)))
        }
        #[cfg(feature = "cloudflare")]
        "cloudflare" => {
            use radis_vendor::adapters::cloudflare::{CloudflareAdapter, CloudflareConfig};
            let settings: CloudflareConfig = table("cloudflare")?
                .try_into()
                .map_err(|e| format!("[targets.cloudflare]: {e}"))?;
            let adapter = CloudflareAdapter::new(&settings, client)?;
            Ok(AdapterHandle::Plain(Box::new(adapter)))
        }
        #[cfg(feature = "fastly")]
        "fastly" => {
            use radis_vendor::adapters::fastly::{FastlyAdapter, FastlyConfig};
            let settings: FastlyConfig = table("fastly")?
                .try_into()
                .map_err(|e| format!("[targets.fastly]: {e}"))?;
            let adapter = FastlyAdapter::new(&settings, client)?;
            Ok(AdapterHandle::Plain(Box::new(adapter)))
        }
        #[cfg(feature = "cloudfront")]
        "cloudfront" => {
            use radis_vendor::adapters::cloudfront::{CloudFrontAdapter, CloudFrontConfig};
            let settings: CloudFrontConfig = table("cloudfront")?
                .try_into()
                .map_err(|e| format!("[targets.cloudfront]: {e}"))?;
            let completion_await = CloudFrontAdapter::completion_await(&settings);
            let adapter = CloudFrontAdapter::new(&settings, client)?;
            Ok(match completion_await {
                Some(completion_await) => AdapterHandle::Confirming {
                    adapter: Box::new(adapter),
                    completion_await,
                },
                None => AdapterHandle::Plain(Box::new(adapter)),
            })
        }
        #[cfg(feature = "akamai")]
        "akamai" => {
            use radis_vendor::adapters::akamai::{AkamaiAdapter, AkamaiConfig};
            let settings: AkamaiConfig = table("akamai")?
                .try_into()
                .map_err(|e| format!("[targets.akamai]: {e}"))?;
            let adapter = AkamaiAdapter::new(&settings, client)?;
            Ok(AdapterHandle::Plain(Box::new(adapter)))
        }
        #[cfg(feature = "bunny")]
        "bunny" => {
            use radis_vendor::adapters::bunny::{BunnyAdapter, BunnyConfig};
            let settings: BunnyConfig = table("bunny")?
                .try_into()
                .map_err(|e| format!("[targets.bunny]: {e}"))?;
            Ok(AdapterHandle::Plain(Box::new(BunnyAdapter::new(
                &settings, client,
            )?)))
        }
        #[cfg(feature = "myra")]
        "myra" => {
            use radis_vendor::adapters::myra::{MyraAdapter, MyraConfig};
            let settings: MyraConfig = table("myra")?
                .try_into()
                .map_err(|e| format!("[targets.myra]: {e}"))?;
            Ok(AdapterHandle::Plain(Box::new(MyraAdapter::new(
                &settings, client,
            )?)))
        }
        other => Err(format!(
            "kind = {other:?} is not a known adapter, or this binary was not built with the \
             matching feature (compiled features: {})",
            compiled_adapter_features().join(", ")
        )),
    }
}

fn compiled_adapter_features() -> Vec<&'static str> {
    [
        ("custom", cfg!(feature = "custom")),
        ("bunny", cfg!(feature = "bunny")),
        ("myra", cfg!(feature = "myra")),
        ("cloudflare", cfg!(feature = "cloudflare")),
        ("fastly", cfg!(feature = "fastly")),
        ("cloudfront", cfg!(feature = "cloudfront")),
        ("akamai", cfg!(feature = "akamai")),
    ]
    .into_iter()
    .filter_map(|(feature, compiled)| compiled.then_some(feature))
    .collect()
}

/// Build every configured target's [`AdapterHandle`], in configuration
/// order, stopping at the first one that fails to build.
///
/// # Errors
///
/// Whatever [`build_adapter`] returned, prefixed with the failing target's
/// name.
fn build_targets(config: &Config, client: &reqwest::Client) -> Result<Vec<TargetHandle>, String> {
    let mut targets = Vec::with_capacity(config.targets.len());
    for target in &config.targets {
        let adapter = build_adapter(&target.kind, &target.settings, client.clone())
            .map_err(|message| format!("target {:?}: {message}", target.name))?;
        targets.push(TargetHandle {
            name: target.name.clone(),
            adapter: Arc::new(adapter),
        });
    }
    Ok(targets)
}

/// Startup banner: every configured target, its adapter kind, and —
/// the one thing this project insists an operator cannot miss — whether
/// each has been verified against a real account, plus which targets (if
/// any) are configured to block `/vendor/invalidate` on a bounded
/// completion poll. Printed on every start, not just logged once, so an
/// operator running an unverified adapter is told every time the process
/// comes up, not just in a changelog nobody reads.
fn banner(config: &Config, state: &AppState) {
    eprintln!("radis-vendor {}", env!("CARGO_PKG_VERSION"));
    for target in state.targets() {
        eprintln!(
            "  target {:?}: adapter {} (verified against a real account: {})",
            target.name,
            target.adapter.name(),
            target.adapter.verified_against_real_account()
        );
        if !target.adapter.verified_against_real_account() {
            eprintln!(
                "    WARNING: this adapter has not been verified against a real vendor account \
                 — see docs/PROVIDER-TRUTH.md. Documentation-derived is not verified."
            );
        }
        if matches!(target.adapter.as_ref(), AdapterHandle::Confirming { .. }) {
            eprintln!(
                "    this target blocks /vendor/invalidate up to its configured \
                 completion_await_secs, reporting provider_completed when it observes the \
                 vendor's own completion signal in time"
            );
        }
    }
    eprintln!("  listening: {}", config.listen.address);
    eprintln!(
        "    {VENDOR_INVALIDATE_PATH}  (this project's own contract — 202-shaped, never a claim of application; succeeds only when every target above accepts)"
    );
    eprintln!(
        "    this process does not route the delivery profile's own §5 out-of-band endpoint — see docs/PROVIDER-TRUTH.md"
    );
    eprintln!("    {HEALTHZ_PATH}  (liveness only)");
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();

    let config = match Config::load(&cli.config) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("radis-vendor: {message}");
            return ExitCode::FAILURE;
        }
    };

    let listener = match tokio::net::TcpListener::bind(config.listen.address).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!(
                "radis-vendor: could not bind {}: {e}",
                config.listen.address
            );
            return ExitCode::FAILURE;
        }
    };

    let client = match radis_vendor::adapters::build_http_client(config.mtls.as_ref()) {
        Ok(client) => client,
        Err(message) => {
            eprintln!("radis-vendor: {message}");
            return ExitCode::FAILURE;
        }
    };

    let auth_token = match std::env::var(&config.auth.token_env) {
        Ok(token) => token,
        Err(_) => {
            // Config::load already validated this is set and non-empty;
            // reaching here would mean the environment changed between
            // load and now.
            eprintln!(
                "radis-vendor: [auth] token_env names {:?}, which became unreadable after \
                 config validation",
                config.auth.token_env
            );
            return ExitCode::FAILURE;
        }
    };

    let targets = match build_targets(&config, &client) {
        Ok(targets) => targets,
        Err(message) => {
            eprintln!("radis-vendor: {message}");
            return ExitCode::FAILURE;
        }
    };

    let max_target_concurrency = config
        .fanout
        .max_target_concurrency
        .unwrap_or(radis_vendor::config::DEFAULT_MAX_TARGET_CONCURRENCY);

    let state = match AppState::try_new(
        auth_token,
        config.auth.invalidate_origins.clone(),
        targets,
        max_target_concurrency,
        config.limits.max_header_bytes,
        config.limits.max_header_members,
    ) {
        Ok(state) => state,
        Err(message) => {
            eprintln!("radis-vendor: {message}");
            return ExitCode::FAILURE;
        }
    };

    banner(&config, &state);

    let app = radis_vendor::build_router(state);
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    if let Err(e) = result {
        eprintln!("radis-vendor: server error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// SIGINT and SIGTERM both mean the same thing here: stop accepting new
/// connections and let in-flight purges finish. Mirrors
/// `radis-sync`'s identical shutdown handling for the identical reason:
/// this process holds no state of its own to flush.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("installing a SIGTERM handler should not fail");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .expect("installing a Ctrl-C handler should not fail");
    }
}

#[cfg(test)]
mod adapter_feature_tests {
    use super::*;
    #[test]
    fn compiled_features_match_adapter_gates() {
        let features = compiled_adapter_features();
        assert_eq!(features.contains(&"bunny"), cfg!(feature = "bunny"));
        assert_eq!(features.contains(&"myra"), cfg!(feature = "myra"));
    }
    #[test]
    fn configured_new_targets_build_as_nonconfirming_adapters() {
        let client = radis_vendor::adapters::build_http_client(None).unwrap();
        for (kind, enabled, settings) in [
            (
                "bunny",
                cfg!(feature = "bunny"),
                "pull_zone_id=123\napi_token_env='PATH'\norigin='https://docs.example'\nperma_cache_disabled=true",
            ),
            (
                "myra",
                cfg!(feature = "myra"),
                "domain_id=123\napi_token_env='PATH'\norigin='https://docs.example'\n[resources]\n'article:42'=['/article/42']",
            ),
        ] {
            if !enabled {
                continue;
            }
            let tables = HashMap::from([(kind.to_string(), toml::from_str(settings).unwrap())]);
            let handle = build_adapter(kind, &tables, client.clone()).unwrap();
            assert_eq!(handle.name(), kind);
            assert!(!handle.verified_against_real_account());
            assert!(matches!(handle, AdapterHandle::Plain(_)));
        }
    }
    #[test]
    fn new_target_kinds_require_their_settings_tables() {
        let client = radis_vendor::adapters::build_http_client(None).unwrap();
        for kind in ["bunny", "myra"] {
            assert!(build_adapter(kind, &HashMap::new(), client.clone()).is_err());
        }
    }
}
