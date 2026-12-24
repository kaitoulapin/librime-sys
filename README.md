# librime-sys-xbuild

Rust FFI bindings for [librime](https://github.com/rime/librime). The default SDK is
[kaitoulapin/librime 1.19.0-xbuild.2](https://github.com/kaitoulapin/librime/releases/tag/1.19.0-xbuild.2),
based on upstream 1.19.0.

## Cargo dependency

```toml
[dependencies]
librime-sys = { package = "librime-sys-xbuild", version = "=0.5.0-xbuild.5" }
```

The dependency is still imported as `librime_sys` in Rust.

## Build

`cargo build` selects the SDK for Cargo's **target**:

| Rust target | SDK in auto mode |
|---|---|
| Windows MSVC x64, x86, ARM64 | Matching MSVC release archive |
| Windows GNU x64 | MinGW x64 release archive |
| macOS x64 or ARM64 | Universal release archive |
| Other targets, including Linux | Build the pinned release tag with Xmake, where supported |

Downloads are checked against pinned SHA-256 digests. A failed download or checksum
does not trigger a source build. Release archives are unpacked in Rust (7z,
tar.bz2, or tar.zst); no external extractor is needed. The release and source
caches are separate and are shared across Cargo profiles.

Source mode needs Git and a C/C++ toolchain for the target. The script uses a
system Xmake 3.1.0 or newer when available. Otherwise it caches the official
Xmake 3.1.3 bundle for the build host. On Unix, if no bundle is available or
it cannot run (e.g. newer glibc), it builds the official source archive using
a host C compiler and GNU Make (`gmake` on FreeBSD). The librime build clones
the pinned tag, confirms the exact Git commit, and installs a shared Release SDK
with Lua, Octagram and Predict merged. The native profile is independent of
Cargo's Debug/Release selection. By default Xmake's files stay in the Cargo cache;
explicit XMAKE_GLOBALDIR and XMAKE_TMPDIR settings are honored. Non-native targets and Linux musl builds need
a matching Xmake toolchain or a supplied SDK; Apple-to-Apple cross builds use
Xcode. Source cache entries distinguish host, target, toolchain name and library
layout. When replacing a toolchain under the same name, use a fresh cache.

## Overrides

| Variable | Meaning |
|---|---|
| `LIBRIME_SYS_MODE` | `auto` (default), `prebuilt` (fail if the tag has no archive), or `source` (skip the archive even when available). |
| `LIBRIME_SYS_SOURCE_REF` | Explicit librime fork branch, tag, or full Git commit SHA. Selects source mode and builds the resolved immutable commit. |
| `LIBRIME_SYS_SDK_DIR` | Use a preinstalled SDK prefix containing `include`, `lib` (or `lib64`) and, on Windows, `bin`. Takes precedence over automatic selection. |
| `LIBRIME_INCLUDE_DIR`, `LIBRIME_LIB_DIR` | Explicit header and library dirs; the older `RIME_INCLUDE_DIR` / `RIME_LIB_DIR` aliases are also accepted. Set both if not using an SDK prefix. |
| `LIBRIME_SYS_XMAKE` | Path to the Xmake executable for source builds, default `xmake`. |
| `LIBRIME_SYS_XMAKE_TOOLCHAIN` | Optional toolchain name passed to Xmake, for targets that require a separate toolchain. |
| `LIBRIME_SYS_CACHE_DIR` | Override the default cache under Cargo's target directory. |
| `LIBCLANG_PATH` | Explicit host libclang directory; otherwise use the pinned host wheel download where available. |

`LIBRIME_VERSION`, if set, must match the pinned fork tag. To enforce the
selected track, unset any explicit SDK or library directory overrides. The
`separate-gears-lib` feature requires a split SDK; use source mode on Unix or
provide such an SDK explicitly.

### Build a development source branch

Leave `LIBRIME_SYS_SOURCE_REF` unset for the usual pinned Release workflow.
Setting it selects source mode even if a matching prebuilt release exists.
For example, in PowerShell:

```powershell
$env:LIBRIME_SYS_SOURCE_REF = "rabbit"
cargo build
$env:LIBRIME_SYS_SOURCE_REF = "upstream-sync"
cargo build
```

On Unix:

```sh
LIBRIME_SYS_SOURCE_REF=rabbit cargo build
LIBRIME_SYS_SOURCE_REF=upstream-sync cargo build
```

A tag or full 40-character commit SHA can be used instead. If a name refers
to both a branch and a tag, specify `refs/heads/<name>` or `refs/tags/<name>`.
The selected ref is resolved to a SHA before cloning/fetching, and the
source SDK cache is keyed by that SHA, host, target, toolchain and link
layout. A moving branch may not be resolved again until Cargo reruns the
build script; use `cargo clean -p librime-sys-xbuild` and build again to refresh
the same branch, or use a full SHA for reproducible builds. Native bindings
are generated from the actual selected SDK headers. The build script
reports `DEP_RIME_LIBRIME_SOURCE_REVISION` (and `DEP_RIME_LIBRIME_SOURCE_REF` for
an explicit selection); `LIBRIME_COMPATIBLE_VERSION` remains the declared API
baseline, not the floating branch identity.

Unset `LIBRIME_SYS_SOURCE_REF` to restore the default fixed release mode.
Do not combine it with `LIBRIME_SYS_MODE=prebuilt`, `LIBRIME_SYS_SDK_DIR`,
or explicit include/library directory overrides. Development revisions must
remain compatible with the declared librime ABI.

### Experimental static link (Linux GNU x64 and Windows MSVC x64)

Set `LIBRIME_SYS_LINK=static`. On Windows MSVC, enable Rust's static CRT to match the SDK built with /MT.
The default remains
shared. Static mode builds the pinned Xmake source with the three merged plugins
and does not stage DLLs; the released SDK downloads are shared-only.

```powershell
$env:LIBRIME_SYS_LINK = 'static'
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --target x86_64-pc-windows-msvc
```

On Linux GNU x64, the native Rime archives are static but glibc and libstdc++
remain dynamic. Do not enable `+crt-static` for this mode:

```sh
LIBRIME_SYS_LINK=static cargo build --target x86_64-unknown-linux-gnu
```

The Rust rlib does not bundle another copy of the native archives. Keep the
SDK in place until you finish linking the final application.

To consume an existing SDK instead, set `LIBRIME_SYS_SDK_DIR` to a managed
Xmake static install prefix with the bundled dependency archives and CMake
metadata. Static mode does not support `separate-gears-lib`. Rime schemas and
OpenCC data are still runtime data, not embedded in the executable.

If a clean Windows build hits CMake path-length limits, set
`LIBRIME_SYS_CACHE_DIR` to a shorter absolute path. In this checkout, pointing
it at the existing `target/librime-sys-cache` also lets this explicit-target
build reuse Xmake dependency packages from prior native builds.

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

For fresh Windows builds, the conventional Cargo profile root, `deps/` and
`examples/` are prepared before copying the DLLs; MinGW stages the SDK's
bundled runtime DLLs too. This development staging is not an installer.
For standalone Unix executables, package the runtime libraries yourself and
set a relative executable runpath (e.g. `$ORIGIN` on Linux and FreeBSD
or `@loader_path` on macOS if the libraries are next to the executable).
The sys crate intentionally does not impose a runpath on downstream executables.

## Acknowledgements

This project is derived from [librime-sys](https://github.com/lotem/librime-sys), originally written by [Chen Gong (lotem)](https://github.com/lotem) and developed by the RIME community.
Thanks to the original author and all upstream contributors.
The original BSD-3-Clause license and RIME Developers copyright notice are retained.
