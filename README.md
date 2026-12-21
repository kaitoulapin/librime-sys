# librime-sys

Rust FFI bindings for [librime](https://github.com/rime/librime). The default SDK is
[kaitoulapin/librime 1.19.0-xbuild.1](https://github.com/kaitoulapin/librime/releases/tag/1.19.0-xbuild.1),
based on upstream 1.19.0.

## Build

`cargo build` selects the SDK for Cargo's **target**:

| Rust target | SDK in auto mode |
|---|---|
| Windows MSVC x64, x86, ARM64 | Matching MSVC release archive |
| Windows GNU x64 | MinGW x64 release archive |
| macOS x64 or ARM64 | Universal release archive |
| Other targets, including Linux | Supply an SDK with LIBRIME_SYS_SDK_DIR |

Downloads are checked against pinned SHA-256 digests. A failed download or checksum
does not trigger a source build. Release archives are unpacked in Rust (7z,
tar.bz2, or tar.zst); no external extractor is needed. The release cache is shared across Cargo profiles.

Targets without a release archive need a supplied SDK.

## Overrides

| Variable | Meaning |
|---|---|
| `LIBRIME_SYS_MODE` | `auto` (default), `prebuilt` (fail if the tag has no archive). |
| `LIBRIME_SYS_SDK_DIR` | Use a preinstalled SDK prefix containing `include`, `lib` (or `lib64`) and, on Windows, `bin`. Takes precedence over automatic selection. |
| `LIBRIME_INCLUDE_DIR`, `LIBRIME_LIB_DIR` | Explicit header and library dirs; the older `RIME_INCLUDE_DIR` / `RIME_LIB_DIR` aliases are also accepted. Set both if not using an SDK prefix. |
| `LIBRIME_SYS_CACHE_DIR` | Override the default cache under Cargo's target directory. |
| `LIBCLANG_PATH` | Explicit host libclang directory; otherwise use the pinned host wheel download where available. |

`LIBRIME_VERSION`, if set, must match the pinned fork tag. To enforce the
selected track, unset any explicit SDK or library directory overrides. The
`separate-gears-lib` feature requires a split SDK; provide such an SDK explicitly.

## Linking and runtime

Bindgen generates bindings for Cargo's target from the selected SDK's public C
headers. libclang itself runs on the **build host**; a pinned 18.1.1 wheel is
downloaded on supported hosts unless `LIBCLANG_PATH` is supplied. The wheel is
only used to extract libclang, without installing Python. Bindgen still needs
the target C headers: for a cross target or a nonstandard MinGW setup, supply
the corresponding sysroot/include flags through BINDGEN_EXTRA_CLANG_ARGS.

Windows links against the import library in `lib` and copies runtime DLLs
from `bin` (or a legacy SDK layout) beside Cargo binaries and test/example
binaries. The MinGW release's bundled runtime DLLs are copied too. Include DLLs
with any distributed executable. For Unix `cargo run` and `cargo test` get a library search path under Cargo’s
build output. If you launch the executable directly, configure the loader path
or bundle the library.

This is a low-level bindings crate, not a Rime data installer. When present,
the SDK's OpenCC dictionary directory is exposed as `DEP_RIME_OPENCC_DATA` to
direct dependents' build scripts, alongside `DEP_RIME_SDK_ROOT` and
`DEP_RIME_INCLUDE`. Applications that need conversion still arrange the
runtime data path. The Rust constant `LIBRIME_COMPATIBLE_VERSION` reports the
upstream API baseline declared in Cargo.toml.
