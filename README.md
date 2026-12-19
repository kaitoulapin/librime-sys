# librime-sys

Rust FFI bindings for [librime](https://github.com/rime/librime).

Adding this crate as a dependency is enough to build it. On every clean build `build.rs`:

1. resolves librime headers and library: explicit `LIBRIME_INCLUDE_DIR`/`LIBRIME_LIB_DIR` win, then a local `librime/dist` in `auto` mode, otherwise downloads the official prebuilt release for the Rust target into a cache;
2. makes libclang available: uses `LIBCLANG_PATH` if set, otherwise downloads a pinned prebuilt libclang 18.1.1 for the build host into the cache on first use;
3. runs bindgen at package compile time against the selected librime headers and writes `OUT_DIR/bindings.rs`.

There is **no automatic build-from-source fallback** for librime. If upstream has no asset for the target, or the download/extraction fails, the build fails with an actionable error; provide your own librime via the environment variables if needed.

The normal path needs no CMake, Boost, git, C++ toolchain, or pre-installed LLVM. libclang and the native librime archives are downloaded once into `<target-dir>/librime-sys-cache/`, verified by SHA-256, extracted with pure Rust crates, and reused by later builds. Bindings are never checked in: if libclang cannot be obtained or bindgen fails, the build fails with an error. On hosts where automatic libclang provisioning is unavailable, set `LIBCLANG_PATH` to an existing LLVM installation.

## Upstream compatibility

The upstream librime release this crate targets is declared in `Cargo.toml` metadata and is the single source of truth for the default download:

```toml
[package.metadata.librime]
compatible-version = "1.18.0"
```

`build.rs` reads this value (and reruns when `Cargo.toml` changes); it is also exposed to Rust code as `librime_sys::LIBRIME_COMPATIBLE_VERSION`. Cargo tooling and downstream `build.rs` scripts can read the same value from Cargo metadata. Setting `LIBRIME_VERSION` overrides which release is used for a particular build without changing the declared compatible version.

## Prebuilt librime

The pinned default is librime **1.18.0** (the declared `compatible-version`). Its asset names are derived from that version and their SHA-256 digests are embedded in `build.rs`, so the default path does not call the GitHub API and is not affected by its unauthenticated rate limit. When bumping `compatible-version`, update the pinned digest table in `build.rs` as well; a stale digest is rejected by the checksum verification.

| Rust target | Upstream asset |
|---|---|
| `x86_64-pc-windows-msvc` | `rime-1.18.0-Windows-msvc-x64.7z` |
| `i686-pc-windows-msvc` | `rime-1.18.0-Windows-msvc-x86.7z` |
| `aarch64-pc-windows-msvc` | `rime-1.18.0-Windows-msvc-arm64.7z` |
| `x86_64-pc-windows-gnu` | `rime-1.18.0-Windows-mingw.tar.bz2` |
| `x86_64-apple-darwin`, `aarch64-apple-darwin` | `rime-1.18.0-macOS-universal.tar.bz2` |

Other targets, including Linux, have no upstream release asset and fail unless `LIBRIME_INCLUDE_DIR`/`LIBRIME_LIB_DIR` point to a librime you built or installed yourself.

Downloaded archives are verified against their SHA-256 digest **before** extraction. A checksum mismatch is a hard error. 7z and tar.bz2 files are extracted with pure Rust crates, so no external `7z` or `tar` tool is required. The cache lives in `<target-dir>/librime-sys-cache/<version>/<target>/` and is shared by debug/release and build-script reruns. Override its base with `LIBRIME_SYS_CACHE_DIR`.

The official archives contain a shared librime (`rime.dll`/`rime.lib`, `librime.dll`/`librime.dll.a` on MinGW, or `librime.dylib`) together with the public headers. They do not contain a static archive.

### Windows runtime DLL

On Windows, Cargo links against the import library but does not copy the DLL. After obtaining librime, `build.rs` copies `rime.dll` (or `librime.dll` for MinGW) into the target profile directory (`target/debug`, `target/release`, ...) and its `deps/` and `examples/` directories when present. That makes a plain `cargo run` or `cargo test` in a downstream crate work without editing `PATH`. When distributing a final executable, ship that DLL next to it (or make it discoverable another way).

Automatic runtime deployment for macOS dylibs is not implemented yet; running a binary may require adding the library directory to `DYLD_FALLBACK_LIBRARY_PATH` or bundling the dylib.

## Prebuilt libclang

libclang 18.1.1 comes from the [`libclang` PyPI wheels](https://pypi.org/project/libclang/) (Apache-2.0, built from LLVM). Wheel URLs and SHA-256 digests are pinned in `build.rs`. Only `clang/native/libclang.{dll,so,dylib}` is extracted into `<cache>/libclang/18.1.1/<build-host>/`; the Python bindings in the wheel are not used.

Configured build hosts:

- Windows x86_64 (MSVC/GNU), Windows arm64
- macOS x86_64, macOS arm64
- Linux x86_64 glibc, Linux x86_64 musl, Linux aarch64 glibc, Linux armv7 glibc

On other build hosts, automatic provisioning of libclang is unavailable; set `LIBCLANG_PATH` to an existing LLVM installation.

## Environment variables

| Variable | Meaning |
|---|---|
| `LIBRIME_INCLUDE_DIR` or `RIME_INCLUDE_DIR` | Use these headers instead of automatic provisioning. Bindings are generated from them at compile time. |
| `LIBRIME_LIB_DIR` or `RIME_LIB_DIR` | Use this library directory instead of automatic provisioning. |
| `LIBRIME_SYS_MODE` | `auto` (default: explicit env, then local `librime/dist`, then download) or `prebuilt` (skip local `librime/dist`, download only). |
| `LIBRIME_VERSION` | Defaults to `[package.metadata.librime] compatible-version` (currently `1.18.0`). Any other release tag, or `latest`, is resolved through the GitHub Releases API. |
| `LIBRIME_SYS_CACHE_DIR` | Base directory for downloaded librime archives and libclang. |
| `GITHUB_TOKEN` or `GH_TOKEN` | Optional token used when querying the GitHub API for non-default versions. |
| `LIBCLANG_PATH` | Existing directory containing libclang. When set, it is used as-is and nothing is downloaded for libclang; unset it to use automatic provisioning. |

Every selected version requires bindgen and a usable libclang (auto-downloaded or from `LIBCLANG_PATH`).

## How bindings are produced

`build.rs` sets `LIBCLANG_PATH` for its own process to the cache directory, then invokes bindgen 0.73 on `wrapper.h` with `-I<headers of the selected librime>` and an allowlist that keeps only `Rime*`/`rime_*` API items (plus `True`/`False`), so the output stays portable. The generated file is written to `OUT_DIR/bindings.rs` and included by `src/lib.rs`; nothing is stored in the source tree. Cargo metadata reports `cargo:librime_bindings=generated` on success, `cargo:librime_libclang` records where libclang came from, and `cargo:librime_upstream_version` reports the declared compatible version. Build output with `-vv` shows these `cargo:` lines.

## Development with `cargo-make`

The repository keeps its original local-build workflow:

```sh
cargo make
```

`Makefile.toml` configures `LIBRIME_INCLUDE_DIR`/`LIBRIME_LIB_DIR` to `./librime/dist/{include,lib}`, builds librime into that directory when needed, and puts it on `PATH` for `cargo make test`. Plain `cargo build` does not read `Makefile.toml`; it uses the automatic upstream-release download route instead.
