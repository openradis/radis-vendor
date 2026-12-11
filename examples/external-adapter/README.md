# Connect an operator-owned integration

## Receive a group event in your own language

The bundled `custom` target makes an HTTP POST to a configured URL. Its JSON
body contains `{"origin":"https://shop.example","tags":["product:42"]}`.
These are the original RADIS groups. Calculate provider selectors at the
receiver using the same projection and origin used during cache fill. An
authorized staging receiver can be written in PHP, JavaScript or another
language. It needs no OpenRADIS library.

Here is a complete bridge configuration for the Netlify function example.
Substitute the exact origin and receiver URL from the deployment. The two
environment variables hold separate secrets for the incoming application
and the outgoing bridge connection.

```toml
[listen]
address = "127.0.0.1:8090"

[auth]
token_env = "APPLICATION_BRIDGE_TOKEN"
invalidate_origins = ["https://shop.example"]

[[targets]]
name = "staging-worker"
kind = "custom"

[targets.custom]
url = "https://receiver.example/.netlify/functions/purge"
token_env = "BRIDGE_RECEIVER_TOKEN"
operator_declares_synchronous = false
```

Start `radis-vendor --config vendor.toml`. From the authorized mutation
worker send the application credential and group field to the bridge.

```sh
curl --fail-with-body -X POST http://127.0.0.1:8090/vendor/invalidate \
  -H "Authorization: Bearer $APPLICATION_BRIDGE_TOKEN" \
  -H 'Content-Length: 0' \
  -H 'RADIS-Invalidation-Origin: "https://shop.example"' \
  -H 'Cache-Group-Invalidation: "product:42"'
```

Use HTTPS for a connection crossing hosts. Bind the application credential
to the allowed content origin and the receiver credential to its provider
scope. The receiver accepts only after the intended endpoint acknowledges the
scoped operation. Return an error for failure, partial work or an unknown
result. The generic target treats an HTTP success as acceptance and does
not interpret a provider-specific response body. Keep provider request IDs
in the receiver's records. The bridge itself reports HTTP 202 when all
targets accept. The official Netlify endpoint needs its own payload and
provider credential, so configure the **receiver** as the target URL.
[Function implementation and local tests](../../docs/providers/netlify.md)

## Implement the public Rust trait

From this repository, run the example below. Cargo compiles an example as
a separate crate. It imports only public types, enqueues the exact
origin-scoped keys, verifies what the worker received and checks refusal
when the worker disconnects. Its acceptance is local to that demonstration
queue. Embed your own implementation in your own process.
[Rust source](../../crates/radis-vendor-core/examples/operator_queue.rs)

```sh
cargo run --locked -p radis-vendor-core --example operator_queue
```

The release build above requires the shared SDK dependencies on crates.io.
For a pre-registry source rehearsal, place a standalone SDK source checkout
at `../radis` next to the standalone vendor checkout. From the vendor root:

```sh
cargo --config "patch.crates-io.radis-core.path='../radis/crates/radis-core'" \
      --config "patch.crates-io.radis-http.path='../radis/crates/radis-http'" \
      run --locked -p radis-vendor-core --example operator_queue
```

This two-checkout build works from the component source trees. During
publication rehearsal, verify anonymous retrieval of both source trees and
then run the first command with a clean Cargo home against the released
SDK crates. A private-source rehearsal alone cannot establish anonymous
installation. Neither path publishes a crate.
