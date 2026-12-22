# docs.rs bindings snapshot

This snapshot is for documentation only, on `x86_64-unknown-linux-gnu`.
It represents librime `1.19.0-xbuild.2` at
`8963dc897d5b0398bf2a5979c0f27197df8f5343`, with bindgen 0.73.2 and libclang
18.1.1. Normal builds still generate bindings from the SDK they link.

Regenerate it when updating the pinned native source or the bindgen settings.
On x86_64 Linux, use the matching built SDK and the normal build script:

```sh
# Run from the crate root. Use a fresh Cargo target directory.
out=$(mktemp -d)
env -u DOCS_RS -u BINDGEN_EXTRA_CLANG_ARGS \
    LIBRIME_SYS_SDK_DIR=/absolute/path/to/librime/dist CARGO_TARGET_DIR="$out" \
    cargo check --locked --target x86_64-unknown-linux-gnu
find "$out" -type f -path '*/build/librime-sys-xbuild*/out/bindings.rs' \
    -exec cp {} doc-bindings/x86_64-unknown-linux-gnu.rs \;
```

After fetching Cargo dependencies, verify the docs-only path without a native SDK:

```sh
DOCS_RS=1 CARGO_TARGET_DIR="$(mktemp -d)" \
    cargo doc --locked --offline --no-deps --target x86_64-unknown-linux-gnu
```
