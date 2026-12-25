use std::env;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FORK_REPO: &str = "kaitoulapin/librime";
const RELEASE_TAG: &str = "1.19.0-xbuild.3";
const SOURCE_REV: &str = "02c84f3f0d7bd51fbb43db8d69944f3fb5e9aea0";
// This release has no universal macOS archive. Auto mode builds the pinned source.
const MACOS_UNIVERSAL_SHA256: Option<&str> = None;
const USER_AGENT: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));
const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug)]
struct Failure {
    message: String,
}

impl Failure {
    fn unavailable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Auto,
    Prebuilt,
    Source,
}

impl Mode {
    fn from_env() -> Result<Self, Failure> {
        match env::var("LIBRIME_SYS_MODE") {
            Ok(value) => match value.to_ascii_lowercase().as_str() {
                "auto" | "" => Ok(Self::Auto),
                "prebuilt" | "download" => Ok(Self::Prebuilt),
                "source" => Ok(Self::Source),
                other => Err(Failure::fatal(format!(
                    "unknown LIBRIME_SYS_MODE={other:?} (expected auto, prebuilt or source)"
                ))),
            },
            Err(_) => Ok(Self::Auto),
        }
    }
}

struct Resolved {
    include_dir: PathBuf,
    lib_dir: PathBuf,
    origin: String,
    source_revision: Option<String>,
}

fn main() {
    for name in [
        "DOCS_RS",
        "LIBRIME_INCLUDE_DIR",
        "RIME_INCLUDE_DIR",
        "LIBRIME_LIB_DIR",
        "RIME_LIB_DIR",
        "LIBRIME_VERSION",
        "LIBRIME_SYS_SDK_DIR",
        "LIBRIME_SYS_XMAKE",
        "LIBRIME_SYS_XMAKE_TOOLCHAIN",
        "LIBRIME_SYS_MODE",
        "LIBRIME_SYS_SOURCE_REF",
        "LIBRIME_SYS_LINK",
        "LIBRIME_SYS_CACHE_DIR",
        "LIBCLANG_PATH",
        "BINDGEN_EXTRA_CLANG_ARGS",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    println!("cargo:rerun-if-env-changed=PATH");
    for file in [
        "build.rs",
        "build_support/xmake.rs",
        "build_support/source.rs",
        "build_support/source_ref.rs",
        "wrapper.h",
        "include/keycodes.h",
        "include/modifiers.h",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let manifest_path = env::var_os("CARGO_MANIFEST_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("Cargo.toml"));
    println!("cargo:rerun-if-changed={}", manifest_path.display());
    let upstream_version = declared_upstream_version(&manifest_path);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    println!("cargo:rustc-env=LIBRIME_COMPATIBLE_VERSION={upstream_version}");

    // docs.rs cannot provision a native SDK. Document the pinned ABI for
    // its Linux x86_64 target without downloading anything or linking librime.
    if matches!(env::var("DOCS_RS").as_deref(), Ok("1")) {
        assert_eq!(
            target, "x86_64-unknown-linux-gnu",
            "librime-sys: no docs.rs bindings snapshot for {target}"
        );
        let snapshot = manifest_dir.join("doc-bindings/x86_64-unknown-linux-gnu.rs");
        println!("cargo:rerun-if-changed={}", snapshot.display());
        fs::copy(&snapshot, out_dir.join("bindings.rs"))
            .unwrap_or_else(|e| panic!("librime-sys: cannot stage {}: {e}", snapshot.display()));
        println!("cargo:librime_bindings=docs-snapshot");
        return;
    }

    if let Ok(version) = env::var("LIBRIME_VERSION") {
        assert_eq!(
            version, RELEASE_TAG,
            "librime-sys supports only the pinned fork tag"
        );
    }

    let source_ref = match env::var("LIBRIME_SYS_SOURCE_REF") {
        Ok(value) if !value.is_empty() => Some(value),
        Ok(_) | Err(env::VarError::NotPresent) => None,
        Err(error) => panic!("librime-sys: invalid LIBRIME_SYS_SOURCE_REF: {error}"),
    };
    if source_ref.is_some() {
        assert!(
            Mode::from_env().unwrap_or_else(|error| panic!("librime-sys: {}", error.message))
                != Mode::Prebuilt,
            "librime-sys: LIBRIME_SYS_SOURCE_REF conflicts with prebuilt mode"
        );
        assert!(
            ![
                "LIBRIME_SYS_SDK_DIR",
                "LIBRIME_INCLUDE_DIR",
                "RIME_INCLUDE_DIR",
                "LIBRIME_LIB_DIR",
                "RIME_LIB_DIR"
            ]
            .iter()
            .any(|name| env::var_os(name).is_some()),
            "librime-sys: unset explicit SDK/include/library overrides to select a source ref"
        );
    }
    let static_link = match env::var("LIBRIME_SYS_LINK").as_deref() {
        Ok("static") => true,
        Ok("shared" | "") | Err(env::VarError::NotPresent) => false,
        other => panic!("librime-sys: invalid LIBRIME_SYS_LINK={other:?}; use shared or static"),
    };
    let resolved = match if static_link {
        resolve_static(&out_dir, &target, source_ref.as_deref())
    } else {
        resolve(&manifest_dir, &out_dir, &target, source_ref.as_deref())
    } {
        Ok(resolved) => resolved,
        Err(failure) => panic!("librime-sys: {}", failure.message),
    };

    println!("cargo:librime_origin={}", resolved.origin);
    println!("cargo:librime_upstream_version={upstream_version}");
    if let Some(revision) = &resolved.source_revision {
        println!("cargo:librime_source_revision={revision}");
    }
    if let Some(reference) = &source_ref {
        let revision = resolved
            .source_revision
            .as_deref()
            .expect("resolved source SHA");
        println!("cargo:librime_source_ref={reference}");
        println!("cargo:librime_version=git:{revision}");
    } else {
        println!("cargo:librime_version={RELEASE_TAG}");
    }
    println!("cargo:include={}", resolved.include_dir.display());
    if let Some(root) = resolved.lib_dir.parent() {
        println!("cargo:sdk_root={}", root.display());
        for relative in ["share/rime-data/opencc", "share/opencc"] {
            let data = root.join(relative);
            if data.is_dir() {
                println!("cargo:opencc_data={}", data.display());
                break;
            }
        }
    }
    let link_dir = resolved.lib_dir.clone();
    // Cargo only adds build-output paths to the test/run loader environment.
    // A symlink gives it a stable path under OUT_DIR without copying the SDK.
    #[cfg(unix)]
    let link_dir = if static_link || target.contains("windows") {
        link_dir
    } else {
        unix_link_dir(&link_dir, &out_dir)
            .unwrap_or_else(|e| panic!("librime-sys: cannot stage the Unix runtime path: {e}"))
    };
    println!("cargo:rustc-link-search=native={}", link_dir.display());
    if static_link {
        let dependencies = link_dir.join("rime-deps");
        println!("cargo:rustc-link-search=native={}", dependencies.display());
        println!("cargo:rustc-link-lib=static:-bundle=rime");
        for (archive, name) in
            static_sdk_links(&link_dir, &target).unwrap_or_else(|err| panic!("librime-sys: {err}"))
        {
            if archive {
                println!("cargo:rustc-link-lib=static:-bundle={name}");
            } else {
                println!("cargo:rustc-link-lib=dylib={name}");
            }
        }
        if target == "x86_64-unknown-linux-gnu" {
            println!("cargo:rustc-link-lib=dylib=stdc++");
        }
    } else {
        println!("cargo:rustc-link-lib=rime");
    }
    if env::var("CARGO_FEATURE_SEPARATE_GEARS_LIB").is_ok() {
        println!("cargo:rustc-link-lib=rime-gears");
    }

    if !static_link && target.contains("windows") {
        for dll in runtime_dlls(&resolved.lib_dir, &target)
            .unwrap_or_else(|e| panic!("librime-sys: {}", e.message))
        {
            println!("cargo:rerun-if-changed={}", dll.display());
            deploy_runtime(&dll, &out_dir, &target);
        }
    }

    provide_bindings(&manifest_dir, &out_dir, &resolved.include_dir, &target);
}

/// Read the upstream librime version declared in `Cargo.toml` metadata so the
/// manifest stays the single source of truth for what this crate targets.
fn declared_upstream_version(manifest_path: &Path) -> String {
    let raw = fs::read_to_string(manifest_path)
        .unwrap_or_else(|e| panic!("librime-sys: cannot read {}: {e}", manifest_path.display()));
    let manifest: toml::Value = toml::from_str(&raw)
        .unwrap_or_else(|e| panic!("librime-sys: invalid {}: {e}", manifest_path.display()));
    let version = manifest
        .get("package")
        .and_then(|p| p.get("metadata"))
        .and_then(|m| m.get("librime"))
        .and_then(|l| l.get("compatible-version"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    match version {
        Some(v) => v.to_owned(),
        None => panic!(
            "librime-sys: {} must declare a non-empty [package.metadata.librime] compatible-version",
            manifest_path.display()
        ),
    }
}

fn resolve(
    manifest_dir: &Path,
    out_dir: &Path,
    target: &str,
    source_ref: Option<&str>,
) -> Result<Resolved, Failure> {
    if let Some(root) = env::var_os("LIBRIME_SYS_SDK_DIR") {
        let root = PathBuf::from(root);
        return resolved_from_dist(&root, "explicit SDK", target)
            .ok_or_else(|| Failure::fatal(format!("invalid librime SDK at {}", root.display())));
    }
    // Explicit environment variables always win (system package, custom build, wrapper crate...).
    let inc_env = env::var_os("LIBRIME_INCLUDE_DIR").or_else(|| env::var_os("RIME_INCLUDE_DIR"));
    let lib_env = env::var_os("LIBRIME_LIB_DIR").or_else(|| env::var_os("RIME_LIB_DIR"));
    if inc_env.is_some() || lib_env.is_some() {
        let fallback_dist = manifest_dir.join("librime").join("dist");
        let include_dir = inc_env.map(PathBuf::from).unwrap_or_else(|| {
            let local = fallback_dist.join("include");
            if local.is_dir() {
                local
            } else {
                PathBuf::from("/usr/include")
            }
        });
        let lib_dir = lib_env.map(PathBuf::from).unwrap_or_else(|| {
            let local = fallback_dist.join("lib");
            if local.is_dir() {
                local
            } else {
                PathBuf::from("/usr/lib")
            }
        });
        validate_dirs(&include_dir, &lib_dir, target).map_err(|e| {
            Failure::fatal(format!(
                "invalid librime directories from environment (LIBRIME_INCLUDE_DIR/RIME_INCLUDE_DIR={}, LIBRIME_LIB_DIR/RIME_LIB_DIR={}): {e}",
                include_dir.display(),
                lib_dir.display()
            ))
        })?;
        return Ok(Resolved {
            include_dir,
            lib_dir,
            origin: "environment".to_owned(),
            source_revision: None,
        });
    }

    let mode = Mode::from_env()?;
    if source_ref.is_some() {
        return provision_source(out_dir, target, false, source_ref);
    }

    match (mode, asset_spec_for_target(target)) {
        (Mode::Source, _) | (Mode::Auto, None) => provision_source(out_dir, target, false, None),
        (_, Some(asset)) => provision_prebuilt(out_dir, target, asset),
        (Mode::Prebuilt, None) => Err(Failure::unavailable(format!(
            "{RELEASE_TAG} has no prebuilt asset for {target}; use auto or source mode"
        ))),
    }
}

fn resolve_static(
    out_dir: &Path,
    target: &str,
    source_ref: Option<&str>,
) -> Result<Resolved, Failure> {
    if !matches!(
        target,
        "x86_64-pc-windows-msvc" | "x86_64-unknown-linux-gnu"
    ) {
        return Err(Failure::fatal(
            "experimental static linking supports Windows MSVC x64 or Linux GNU x64",
        ));
    }
    if env::var_os("CARGO_FEATURE_SEPARATE_GEARS_LIB").is_some() {
        return Err(Failure::fatal(
            "static linking cannot be combined with separate-gears-lib",
        ));
    }
    let features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    if target.ends_with("windows-msvc")
        && !features.split(',').any(|feature| feature == "crt-static")
    {
        return Err(Failure::fatal(
            "the static SDK uses /MT; enable Rust -C target-feature=+crt-static",
        ));
    }
    if let Some(root) = env::var_os("LIBRIME_SYS_SDK_DIR") {
        let root = PathBuf::from(root);
        return resolved_static_from_dist(&root, "explicit static SDK", target).ok_or_else(|| {
            Failure::fatal(format!("invalid static librime SDK at {}", root.display()))
        });
    }
    if [
        "LIBRIME_INCLUDE_DIR",
        "RIME_INCLUDE_DIR",
        "LIBRIME_LIB_DIR",
        "RIME_LIB_DIR",
    ]
    .iter()
    .any(|var| env::var_os(var).is_some())
    {
        return Err(Failure::fatal("static linking needs a complete Xmake SDK; set LIBRIME_SYS_SDK_DIR instead of separate paths"));
    }
    if Mode::from_env()? == Mode::Prebuilt {
        return Err(Failure::fatal("the pinned release archives contain shared libraries only; use auto or source for static linking"));
    }
    provision_source(out_dir, target, true, source_ref)
}

fn resolved_static_from_dist(dist: &Path, origin: &str, target: &str) -> Option<Resolved> {
    let config = fs::read_to_string(dist.join("share/cmake/rime/RimeConfig.cmake")).ok()?;
    if !config
        .lines()
        .any(|line| line.trim() == "add_library(Rime::Rime STATIC IMPORTED)")
        || (target.ends_with("windows-msvc") && !config.contains("COMPILE_LANGUAGE:C,CXX>:/MT>"))
    {
        return None;
    }
    let resolved = if target.ends_with("windows-msvc") {
        resolved_from_dist(dist, origin, target)?
    } else {
        let include_dir = dist.join("include");
        if !["rime_api.h", "rime_levers_api.h"]
            .iter()
            .all(|name| include_dir.join(name).is_file())
        {
            return None;
        }
        let lib_dir = [dist.join("lib"), dist.join("lib64")]
            .into_iter()
            .find(|dir| dir.join("librime.a").is_file())?;
        Resolved {
            include_dir: fs::canonicalize(include_dir).ok()?,
            lib_dir: fs::canonicalize(lib_dir).ok()?,
            origin: origin.to_owned(),
            source_revision: None,
        }
    };
    static_sdk_links(&resolved.lib_dir, target).ok()?;
    Some(resolved)
}

// Consume the link interface of the pinned Xmake SDK. Its grammar is a
// semicolon-delimited list of bundled archive names and bare system libraries.
fn static_sdk_links(lib_dir: &Path, target: &str) -> Result<Vec<(bool, String)>, String> {
    let root = lib_dir.parent().ok_or("missing SDK prefix")?;
    let config = fs::read_to_string(root.join("share/cmake/rime/RimeConfig.cmake"))
        .map_err(|err| err.to_string())?;
    let libs = config
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("INTERFACE_LINK_LIBRARIES \"")?
                .strip_suffix('"')
        })
        .ok_or("missing static SDK link interface")?;
    let mut links = Vec::new();
    for entry in libs.split(';') {
        let archive = [
            "${_rime_prefix}/lib/rime-deps/",
            "${_rime_prefix}/lib64/rime-deps/",
        ]
        .iter()
        .find_map(|prefix| entry.strip_prefix(prefix));
        let name = match archive {
            Some(file) => if target.ends_with("windows-msvc") {
                file.strip_suffix(".lib")
            } else {
                file.strip_prefix("lib")
                    .and_then(|name| name.strip_suffix(".a"))
            }
            .ok_or("invalid static archive name")?,
            None => entry.strip_suffix(".lib").unwrap_or(entry),
        };
        if name.is_empty()
            || !name
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"_-.".contains(&ch))
        {
            return Err(format!("unrecognized static SDK link entry: {entry}"));
        }
        if let Some(file) = archive {
            if !lib_dir.join("rime-deps").join(file).is_file() {
                return Err(format!("missing SDK dependency archive: {file}"));
            }
        }
        links.push((archive.is_some(), name.to_owned()));
    }
    if !links.iter().any(|(archive, _)| *archive) {
        return Err("the static SDK must bundle its dependency archives".to_owned());
    }
    Ok(links)
}

fn validate_dirs(include_dir: &Path, lib_dir: &Path, target: &str) -> Result<(), String> {
    for name in ["rime_api.h", "rime_levers_api.h"] {
        let header = include_dir.join(name);
        if !header.is_file() {
            return Err(format!("missing header {}", header.display()));
        }
    }
    let library = if target.ends_with("windows-msvc") {
        "rime.lib"
    } else if target.contains("windows") {
        "librime.dll.a"
    } else if target.ends_with("apple-darwin") {
        "librime.dylib"
    } else {
        "librime.so"
    };
    if !lib_dir.join(library).is_file() {
        return Err(format!(
            "missing link library {}",
            lib_dir.join(library).display()
        ));
    }
    Ok(())
}

fn resolved_from_dist(dist: &Path, origin: &str, target: &str) -> Option<Resolved> {
    let include_dir = dist.join("include");
    for lib_dir in [dist.join("lib"), dist.join("lib64")] {
        if validate_dirs(&include_dir, &lib_dir, target).is_ok() {
            return Some(Resolved {
                include_dir: fs::canonicalize(&include_dir).ok()?,
                lib_dir: fs::canonicalize(&lib_dir).ok()?,
                origin: origin.to_owned(),
                source_revision: None,
            });
        }
    }
    None
}

#[derive(Clone, Copy)]
enum ArchiveKind {
    SevenZ,
    TarBz2,
    TarZst,
}

#[derive(Clone, Copy)]
struct AssetSpec {
    suffix: &'static str,
    kind: ArchiveKind,
    sha256: &'static str,
}

fn asset_spec_for_target(target: &str) -> Option<AssetSpec> {
    use ArchiveKind::*;
    let (suffix, kind, sha256) = match target {
        "x86_64-pc-windows-msvc" => (
            "Windows-msvc-x64.7z",
            SevenZ,
            "2962fb485c52d6bc45483476d2ddf8ee47556b3be73f9ea99df1c57a0e4a81b3",
        ),
        "i686-pc-windows-msvc" => (
            "Windows-msvc-x86.7z",
            SevenZ,
            "dde1b485facc4d5a39083c3b8f37339d84e0b233f7968c058dd0e03f2f6e96fe",
        ),
        "aarch64-pc-windows-msvc" => (
            "Windows-msvc-arm64.7z",
            SevenZ,
            "40ef60ee6c0fa626415f3f61f28b56734d16c5efe3ea54364511fb78d6619ea8",
        ),
        "x86_64-pc-windows-gnu" => (
            "Windows-mingw-x64.tar.bz2",
            TarBz2,
            "21ee1b3b139e0c92abd6a82b11c4583673594ca75b019132d7092bec7ccf2ea2",
        ),
        "x86_64-apple-darwin" | "aarch64-apple-darwin" => {
            ("macOS-universal.tar.zst", TarZst, MACOS_UNIVERSAL_SHA256?)
        }
        _ => return None,
    };
    Some(AssetSpec {
        suffix,
        kind,
        sha256,
    })
}

fn cache_base(out_dir: &Path) -> PathBuf {
    env::var_os("LIBRIME_SYS_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| default_cache_dir(out_dir))
}

// Keep extraction/build and publication serial for a shared cache entry.
fn lock_cache(dir: &Path) -> Result<File, Failure> {
    fs::create_dir_all(dir).map_err(|e| {
        Failure::fatal(format!(
            "cannot create cache directory {}: {e}",
            dir.display()
        ))
    })?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".lock"))
        .map_err(|e| Failure::fatal(format!("cannot open cache lock in {}: {e}", dir.display())))?;
    lock.lock().map_err(|e| {
        Failure::fatal(format!(
            "cannot lock cache directory {}: {e}",
            dir.display()
        ))
    })?;
    Ok(lock)
}

fn provision_prebuilt(out_dir: &Path, target: &str, spec: AssetSpec) -> Result<Resolved, Failure> {
    let cache = cache_base(out_dir)
        .join("prebuilt")
        .join(RELEASE_TAG)
        .join(safe_component(target));
    let _lock = lock_cache(&cache)?;
    let dist = cache.join("dist");
    if let Some(resolved) = resolved_from_dist(&dist, "fork release cache", target) {
        return Ok(resolved);
    }

    let name = format!("rime-{RELEASE_TAG}-{}", spec.suffix);
    let url = format!("https://github.com/{FORK_REPO}/releases/download/{RELEASE_TAG}/{name}");
    println!("cargo:warning=librime-sys: downloading {name}");
    let bytes = http_get(&url, "application/octet-stream", MAX_DOWNLOAD_BYTES)?;
    let actual = sha256_hex(&bytes);
    if actual != spec.sha256 {
        return Err(Failure::fatal(format!(
            "checksum mismatch for {name}: expected {}, got {actual}",
            spec.sha256
        )));
    }
    let stage = cache.join("staging");
    let result = (|| {
        fs::create_dir_all(&stage).map_err(|e| Failure::fatal(e.to_string()))?;
        let archive = stage.join(&name);
        fs::write(&archive, &bytes).map_err(|e| Failure::fatal(e.to_string()))?;
        let extracted = stage.join("extracted");
        fs::create_dir_all(&extracted).map_err(|e| Failure::fatal(e.to_string()))?;
        extract_archive(&archive, &extracted, spec.kind)?;
        let candidate = extracted.join("dist");
        if resolved_from_dist(&candidate, "fork release", target).is_none() {
            return Err(Failure::fatal(format!(
                "{name} is missing the expected dist SDK"
            )));
        }
        fs::rename(&candidate, &dist)
            .map_err(|e| Failure::fatal(format!("cannot publish {}: {e}", dist.display())))?;
        resolved_from_dist(&dist, "fork release", target)
            .ok_or_else(|| Failure::fatal("could not resolve published SDK"))
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

#[path = "build_support/source.rs"]
mod source;
#[path = "build_support/source_ref.rs"]
mod source_ref;
#[path = "build_support/xmake.rs"]
mod xmake;
use source::provision_source;

fn safe_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('.') {
        format!("_{cleaned}")
    } else {
        cleaned.replace("..", "__")
    }
}

fn http_get(url: &str, accept: &str, limit: u64) -> Result<Vec<u8>, Failure> {
    let primary = match http_get_ureq(url, accept, limit) {
        Ok(bytes) => return Ok(bytes),
        Err(error) => error,
    };
    // Some networks configure protocol-specific proxies as well as ALL_PROXY.
    // Optional curl honors that environment without altering proxy settings.
    let output = std::process::Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "10",
            "--max-time",
            "180",
            "--max-filesize",
            &limit.to_string(),
            "-H",
            &format!("Accept: {accept}"),
            "-A",
            USER_AGENT,
            url,
        ])
        .output();
    match output {
        Ok(output) if output.status.success() && output.stdout.len() as u64 <= limit => {
            Ok(output.stdout)
        }
        Ok(output) => Err(Failure::unavailable(format!(
            "{}; curl fallback failed: {}",
            primary.message,
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
        Err(_) => Err(primary),
    }
}

fn http_get_ureq(url: &str, accept: &str, limit: u64) -> Result<Vec<u8>, Failure> {
    #[cfg(not(windows))]
    {
        // ureq is built with rustls-no-provider, so install the ring provider once per process.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    #[allow(unused_mut)]
    let mut builder = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(180)))
        .max_redirects(10);
    #[cfg(windows)]
    {
        // ureq defaults to Rustls even when only native-tls is compiled in.
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .build();
        builder = builder.tls_config(tls);
    }
    let config = builder.build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", accept)
        .call()
        .map_err(|e| Failure::unavailable(e.to_string()))?;
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| Failure::unavailable(e.to_string()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn extract_archive(archive: &Path, dest: &Path, kind: ArchiveKind) -> Result<(), Failure> {
    match kind {
        ArchiveKind::SevenZ => sevenz_rust2::decompress_file(archive, dest).map_err(|e| {
            Failure::unavailable(format!("cannot extract {}: {e}", archive.display()))
        }),
        ArchiveKind::TarBz2 | ArchiveKind::TarZst => {
            let file = File::open(archive).map_err(|e| {
                Failure::unavailable(format!("cannot open {}: {e}", archive.display()))
            })?;
            let unpack = match kind {
                ArchiveKind::TarBz2 => {
                    tar::Archive::new(bzip2::read::BzDecoder::new(file)).unpack(dest)
                }
                ArchiveKind::TarZst => {
                    let decoder = ruzstd::decoding::StreamingDecoder::new(file).map_err(|e| {
                        Failure::unavailable(format!("cannot decode {}: {e}", archive.display()))
                    })?;
                    tar::Archive::new(decoder).unpack(dest)
                }
                ArchiveKind::SevenZ => unreachable!(),
            };
            unpack.map_err(|e| {
                Failure::unavailable(format!("cannot extract {}: {e}", archive.display()))
            })
        }
    }
}

fn runtime_dlls(lib_dir: &Path, target: &str) -> Result<Vec<PathBuf>, Failure> {
    let primary = if target.ends_with("windows-msvc") {
        "rime.dll"
    } else {
        "librime.dll"
    };
    let sibling_bin = lib_dir.parent().unwrap_or(lib_dir).join("bin");
    let dirs = [sibling_bin, lib_dir.to_owned(), lib_dir.join("bin")];
    let runtime_dir = dirs
        .iter()
        .find(|dir| dir.join(primary).is_file())
        .ok_or_else(|| {
            Failure::fatal(format!(
                "missing {primary} beside or under {}",
                lib_dir.display()
            ))
        })?;
    let files = fs::read_dir(runtime_dir).map_err(|e| Failure::fatal(e.to_string()))?;
    let mut dlls = vec![runtime_dir.join(primary)];
    // The MinGW release also bundles compiler and dependency runtime DLLs.
    if !target.ends_with("windows-msvc") {
        for file in files {
            let file = file.map_err(|e| Failure::fatal(e.to_string()))?.path();
            if file.is_file()
                && file
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
                && file.file_name() != Some(std::ffi::OsStr::new(primary))
            {
                dlls.push(file);
            }
        }
    }
    Ok(dlls)
}

#[cfg(unix)]
fn unix_link_dir(lib_dir: &Path, out_dir: &Path) -> io::Result<PathBuf> {
    let source = fs::canonicalize(lib_dir)?;
    let link = out_dir.join("rime-sdk-lib");
    match fs::read_link(&link) {
        Ok(current) if current == source => return Ok(link),
        Ok(_) => fs::remove_file(&link)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    std::os::unix::fs::symlink(source, &link)?;
    Ok(link)
}

/// Locate `<target-dir>/<profile>` from `OUT_DIR`, tolerating both Cargo's
/// older `<target>/<profile>/build/<pkg>-<hash>/out` and newer
/// `<target>/<profile>/build/<pkg>/<hash>/out` layouts.
fn profile_dir_from_out(out_dir: &Path) -> Option<&Path> {
    out_dir
        .ancestors()
        .find(|dir| dir.file_name().and_then(|n| n.to_str()) == Some("build"))
        .and_then(Path::parent)
}

/// Share downloaded binaries across build-script hashes and across debug/release
/// profiles: `<target-dir>/librime-sys-cache/<version>/<target>/dist/...`.
fn default_cache_dir(out_dir: &Path) -> PathBuf {
    profile_dir_from_out(out_dir)
        .and_then(Path::parent)
        .map(|target_dir| target_dir.join("librime-sys-cache"))
        .unwrap_or_else(|| out_dir.join("librime-sys-cache"))
}

/// Windows resolves DLL dependencies relative to the executable. Cargo does not
/// copy native DLLs next to binaries it links, so place rime.dll beside the
/// profile's executables and test binaries. This is what makes a plain
/// `cargo build` + `cargo run`/`cargo test` work for downstream crates too.
fn deploy_runtime(dll: &Path, out_dir: &Path, target: &str) {
    let Some(profile_dir) = profile_dir_from_out(out_dir) else {
        return;
    };
    // Cargo may create these directories only after dependency build scripts
    // have run. Stage into them even on the first build of an example or test.
    let destinations = [
        profile_dir.to_path_buf(),
        profile_dir.join("deps"),
        profile_dir.join("examples"),
    ];
    let dll_name = dll
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("rime.dll"));
    for dir in destinations {
        let dest = dir.join(dll_name);
        if let Err(e) = fs::create_dir_all(&dir).and_then(|()| copy_if_changed(dll, &dest)) {
            println!(
                "cargo:warning=librime-sys: could not place {} next to target binaries in {} ({e}); make sure the librime DLL is discoverable at runtime for {target}",
                dll_name.to_string_lossy(),
                dir.display()
            );
        }
    }
}

fn copy_if_changed(src: &Path, dest: &Path) -> io::Result<()> {
    if let (Ok(a), Ok(b)) = (fs::read(src), fs::read(dest)) {
        if a == b {
            return Ok(());
        }
    }
    let tmp = dest.with_extension(format!("dll.tmp-{}", std::process::id()));
    fs::copy(src, &tmp)?;
    if dest.exists() {
        // A running executable may hold the old DLL open; retry replacing it.
        if let Err(first) = fs::remove_file(dest) {
            // If the existing file is already the same, treat it as success.
            if fs::read(dest).ok().as_deref() == fs::read(src).ok().as_deref() {
                let _ = fs::remove_file(&tmp);
                return Ok(());
            }
            let _ = fs::remove_file(&tmp);
            return Err(first);
        }
    }
    fs::rename(&tmp, dest)?;
    Ok(())
}

fn provide_bindings(manifest_dir: &Path, out_dir: &Path, include_dir: &Path, target: &str) {
    println!(
        "cargo:rerun-if-changed={}",
        include_dir.join("rime_api.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        include_dir.join("rime_levers_api.h").display()
    );

    // Bindings are always generated from the selected librime headers at
    // package compile time. A user-provided LIBCLANG_PATH is honored; otherwise
    // a prebuilt libclang is downloaded into the Cargo cache on first use.
    let host = env::var("HOST").unwrap_or_default();
    let failure_reason: String;
    match ensure_libclang(out_dir, &host) {
        Ok(libclang_dir) => {
            env::set_var("LIBCLANG_PATH", &libclang_dir);
            // clang-sys panics (rather than returning Err) when libclang cannot
            // be loaded; catch that so the build fails with our own message.
            let previous_hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let generated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                generate_bindings(manifest_dir, out_dir, include_dir, target)
            }));
            std::panic::set_hook(previous_hook);
            match generated {
                Ok(Ok(())) => {
                    println!("cargo:librime_bindings=generated");
                    return;
                }
                Ok(Err(reason)) => failure_reason = reason,
                Err(payload) => {
                    failure_reason = payload
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                        .unwrap_or_else(|| "bindgen panicked".to_owned())
                }
            }
        }
        Err(reason) => failure_reason = reason,
    }
    panic!(
        "librime-sys: could not generate bindings at compile time ({failure_reason}). libclang is downloaded automatically on supported hosts; check network access or set LIBCLANG_PATH to a working LLVM installation."
    );
}
const LIBCLANG_VERSION: &str = "18.1.1";

struct LibclangWheel {
    url: &'static str,
    sha256: &'static str,
    library_file: &'static str,
}

/// Prebuilt libclang binaries from the `libclang` PyPI project
/// (https://pypi.org/project/libclang/, Apache-2.0, built from LLVM).
/// Versions, URLs and SHA-256 digests are pinned here.
fn libclang_wheel_for_host(host: &str) -> Option<LibclangWheel> {
    let (url, sha256, library_file) = match host {
        "x86_64-pc-windows-msvc" | "x86_64-pc-windows-gnu" => (
            "https://files.pythonhosted.org/packages/0b/2d/3f480b1e1d31eb3d6de5e3ef641954e5c67430d5ac93b7fa7e07589576c7/libclang-18.1.1-py2.py3-none-win_amd64.whl",
            "4dd2d3b82fab35e2bf9ca717d7b63ac990a3519c7e312f19fa8e86dcc712f7fb",
            "libclang.dll",
        ),
        "aarch64-pc-windows-msvc" | "aarch64-pc-windows-gnullvm" => (
            "https://files.pythonhosted.org/packages/71/cf/e01dc4cc79779cd82d77888a88ae2fa424d93b445ad4f6c02bfc18335b70/libclang-18.1.1-py2.py3-none-win_arm64.whl",
            "3f0e1f49f04d3cd198985fea0511576b0aee16f9ff0e0f0cad7f9c57ec3c20e8",
            "libclang.dll",
        ),
        "x86_64-apple-darwin" => (
            "https://files.pythonhosted.org/packages/e2/e5/fc61bbded91a8830ccce94c5294ecd6e88e496cc85f6704bf350c0634b70/libclang-18.1.1-py2.py3-none-macosx_10_9_x86_64.whl",
            "6f14c3f194704e5d09769108f03185fce7acaf1d1ae4bbb2f30a72c2400cb7c5",
            "libclang.dylib",
        ),
        "aarch64-apple-darwin" => (
            "https://files.pythonhosted.org/packages/4b/49/f5e3e7e1419872b69f6f5e82ba56e33955a74bd537d8a1f5f1eff2f3668a/libclang-18.1.1-1-py2.py3-none-macosx_11_0_arm64.whl",
            "0b2e143f0fac830156feb56f9231ff8338c20aecfe72b4ffe96f19e5a1dbb69a",
            "libclang.dylib",
        ),
        _ if host.starts_with("x86_64") && host.contains("linux") && host.contains("musl") => (
            "https://files.pythonhosted.org/packages/2d/c2/de1db8c6d413597076a4259cea409b83459b2db997c003578affdd32bf66/libclang-18.1.1-py2.py3-none-musllinux_1_2_x86_64.whl",
            "69f8eb8f65c279e765ffd28aaa7e9e364c776c17618af8bff22a8df58677ff4f",
            "libclang.so",
        ),
        _ if host.starts_with("x86_64") && host.contains("linux") => (
            "https://files.pythonhosted.org/packages/1d/fc/716c1e62e512ef1c160e7984a73a5fc7df45166f2ff3f254e71c58076f7c/libclang-18.1.1-py2.py3-none-manylinux2010_x86_64.whl",
            "c533091d8a3bbf7460a00cb6c1a71da93bffe148f172c7d03b1c31fbf8aa2a0b",
            "libclang.so",
        ),
        _ if host.starts_with("aarch64") && host.contains("linux") => (
            "https://files.pythonhosted.org/packages/3c/3d/f0ac1150280d8d20d059608cf2d5ff61b7c3b7f7bcf9c0f425ab92df769a/libclang-18.1.1-py2.py3-none-manylinux2014_aarch64.whl",
            "54dda940a4a0491a9d1532bf071ea3ef26e6dbaf03b5000ed94dd7174e8f9592",
            "libclang.so",
        ),
        _ if host.starts_with("armv7") && host.contains("linux") => (
            "https://files.pythonhosted.org/packages/fe/2f/d920822c2b1ce9326a4c78c0c2b4aa3fde610c7ee9f631b600acb5376c26/libclang-18.1.1-py2.py3-none-manylinux2014_armv7l.whl",
            "cf4a99b05376513717ab5d82a0db832c56ccea4fd61a69dbb7bccf2dfb207dbe",
            "libclang.so",
        ),
        _ => return None,
    };
    Some(LibclangWheel {
        url,
        sha256,
        library_file,
    })
}

fn dir_contains_libclang(dir: &Path) -> bool {
    ["libclang.dll", "clang.dll", "libclang.so", "libclang.dylib"]
        .iter()
        .any(|name| dir.join(name).is_file())
}

/// Returns a directory containing libclang usable by bindgen. An explicit
/// LIBCLANG_PATH wins; otherwise libclang is downloaded/extracted into
/// `<cache>/libclang/<version>/<host>/` and reused.
fn ensure_libclang(out_dir: &Path, host: &str) -> Result<PathBuf, String> {
    if let Some(existing) = env::var_os("LIBCLANG_PATH") {
        let dir = PathBuf::from(existing);
        if dir_contains_libclang(&dir) {
            println!("cargo:librime_libclang=environment");
            return Ok(dir);
        }
        return Err(format!(
            "LIBCLANG_PATH={} does not contain libclang; unset it to let librime-sys download libclang automatically",
            dir.display()
        ));
    }

    let spec = libclang_wheel_for_host(host)
        .ok_or_else(|| format!("no prebuilt libclang is configured for build host {host}"))?;
    let cache_base = env::var_os("LIBRIME_SYS_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| default_cache_dir(out_dir));
    let dest_dir = cache_base
        .join("libclang")
        .join(LIBCLANG_VERSION)
        .join(safe_component(host));
    let parent = dest_dir.parent().expect("libclang cache path has parent");
    let _lock = lock_cache(parent).map_err(|e| e.message)?;
    let library_path = dest_dir.join(spec.library_file);
    if library_path
        .metadata()
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
    {
        println!("cargo:librime_libclang=prebuilt cache");
        return Ok(dest_dir);
    }

    println!(
        "cargo:warning=librime-sys: downloading prebuilt libclang {LIBCLANG_VERSION} for build host {host}"
    );
    let bytes = http_get(spec.url, "application/octet-stream", MAX_DOWNLOAD_BYTES)
        .map_err(|e| format!("downloading libclang failed: {}", e.message))?;
    let actual = sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(spec.sha256) {
        return Err(format!(
            "libclang wheel checksum mismatch: expected {}, got {actual}",
            spec.sha256
        ));
    }

    let partial_dir = parent.join(format!(
        ".{}-{}.partial",
        dest_dir.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&partial_dir);
    fs::create_dir_all(&partial_dir).map_err(|e| {
        format!(
            "cannot create staging directory {}: {e}",
            partial_dir.display()
        )
    })?;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice()))
        .map_err(|e| format!("invalid libclang wheel: {e}"))?;
    let entry_suffix = format!("/{}", spec.library_file);
    let mut extracted = false;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("cannot read libclang wheel entry: {e}"))?;
        let name = entry
            .name()
            .map_err(|e| format!("cannot read libclang wheel entry name: {e}"))?
            .into_owned();
        if name == spec.library_file || name.ends_with(&entry_suffix) {
            let out_path = partial_dir.join(spec.library_file);
            let mut out_file = File::create(&out_path)
                .map_err(|e| format!("cannot create {}: {e}", out_path.display()))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("cannot extract {}: {e}", out_path.display()))?;
            extracted = true;
            break;
        }
    }
    drop(archive);
    if !extracted {
        let _ = fs::remove_dir_all(&partial_dir);
        return Err(format!(
            "libclang wheel did not contain {}",
            spec.library_file
        ));
    }

    let publish = fs::create_dir_all(&dest_dir)
        .and_then(|_| fs::rename(partial_dir.join(spec.library_file), &library_path));
    let _ = fs::remove_dir_all(&partial_dir);
    publish.map_err(|e| format!("cannot install libclang into {}: {e}", dest_dir.display()))?;
    Ok(dest_dir)
}
fn generate_bindings(
    manifest_dir: &Path,
    out_dir: &Path,
    include_dir: &Path,
    target: &str,
) -> Result<(), String> {
    // Only emit librime's own API. Without this, bindgen also dumps hundreds of
    // CRT/Win32 types pulled in by <stdint.h>, which are neither needed nor
    // portable between targets.
    const RIME_TYPE_ALLOWLIST: &str = "Rime.*|rime_.*";
    const RIME_VAR_ALLOWLIST: &str = "Rime.*|rime_.*|False|True";
    let mut builder = bindgen::Builder::default()
        .header(manifest_dir.join("wrapper.h").to_string_lossy())
        .clang_arg(format!("-I{}", include_dir.display()))
        .allowlist_type(RIME_TYPE_ALLOWLIST)
        .allowlist_var(RIME_VAR_ALLOWLIST)
        .allowlist_function(RIME_TYPE_ALLOWLIST)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));
    if target != env::var("HOST").unwrap_or_default() {
        builder = builder.clang_arg(format!("--target={target}"));
    } else if target.contains("-linux-") {
        // The libclang wheel contains the shared library, not Clang's
        // resource headers. On a minimal native Linux setup use the C
        // compiler's headers only as a fallback after Clang's own search.
        println!("cargo:rerun-if-env-changed=CC");
        let cc = env::var_os("CC").unwrap_or_else(|| "cc".into());
        if let Ok(output) = std::process::Command::new(cc)
            .arg("-print-file-name=include")
            .output()
        {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout);
                let path = Path::new(path.trim());
                if path.is_absolute() && path.join("stddef.h").is_file() {
                    builder = builder
                        .clang_arg("-idirafter")
                        .clang_arg(path.to_string_lossy());
                }
            }
        }
    }
    let bindings = builder.generate().map_err(|e| format!("{e}"))?;
    let out_path = out_dir.join("bindings.rs");
    bindings
        .write_to_file(&out_path)
        .map_err(|e| format!("{e}"))?;
    Ok(())
}
