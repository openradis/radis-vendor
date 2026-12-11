# radis-vendor

The service crate: config, HTTP surface, and the bundled adapters. See the
workspace root `README.md` for what this project is, why it is
deliberately not a conformant RADIS implementation, and why it exposes
exactly one HTTP contract (`/vendor/invalidate`), not the delivery
profile's own `§5` out-of-band endpoint.
