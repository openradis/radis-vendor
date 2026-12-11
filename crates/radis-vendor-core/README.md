# radis-vendor-core

The `VendorAdapter` trait: the seam between RADIS's delivery profile and a
vendor CDN's control-plane API. See the workspace root `README.md` for what
`radis-vendor` is and why it exists as a deliberately non-conformant tool.

Third parties implement `VendorAdapter` (and, only when their provider can
synchronously confirm a purge, `ConfirmingVendorAdapter`) in their own crate
— no pull request against this repository required, the same ethos as
delivery-profile §8.6.

Also carries `ProviderKey::v1`, a deterministic projection of a RADIS
group identity into a vendor-tag-safe string, for adapters whose provider's
tag namespace is case-insensitive or forbids spaces (Cloudflare,
CloudFront) — see `src/provider_key.rs` for the exact definition, and
`test-vectors/provider-key-v1.json` for language-neutral test vectors any
bridge implementation can verify itself against.
