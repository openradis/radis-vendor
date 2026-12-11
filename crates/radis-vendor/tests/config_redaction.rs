//! Configuration diagnostics must not expose secrets in raw adapter settings.
use radis_vendor::config::Config;

#[test]
fn root_and_target_debug_hide_custom_endpoint_secrets() {
    let config: Config = toml::from_str(
        r#"
[listen]
address = "127.0.0.1:8091"
[auth]
token_env = "RADIS_VENDOR_TOKEN"
invalidate_origins = ["https://example.test"]
[[targets]]
name = "test-target"
kind = "custom"
[targets.custom]
url = "https://custom.example/purge?api_key=SYNTHETIC-CONFIG-SECRET"
"#,
    )
    .unwrap();
    for diagnostic in [format!("{config:?}"), format!("{:?}", config.targets[0])] {
        assert!(diagnostic.contains("test-target"));
        assert!(diagnostic.contains("custom"));
        assert!(
            !diagnostic.contains("SYNTHETIC-CONFIG-SECRET"),
            "raw provider settings leaked through a configuration wrapper"
        );
    }
}
