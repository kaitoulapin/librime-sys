use std::env;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const UPSTREAM_REPO: &str = "rime/librime";
const USER_AGENT: &str = concat!("librime-sys/", env!("CARGO_PKG_VERSION"));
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
}

impl Mode {
    fn from_env() -> Result<Self, Failure> {
        match env::var("LIBRIME_SYS_MODE") {
            Ok(value) => match value.to_ascii_lowercase().as_str() {
                "auto" | "" => Ok(Self::Auto),
                "prebuilt" | "download" => Ok(Self::Prebuilt),
                other => Err(Failure::fatal(format!(
                    "unknown LIBRIME_SYS_MODE={other:?} (expected auto or prebuilt)"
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
}

fn main() {
    for name in [
        "LIBRIME_INCLUDE_DIR",
        "RIME_INCLUDE_DIR",
        "LIBRIME_LIB_DIR",
        "RIME_LIB_DIR",
        "LIBRIME_VERSION",
        "LIBRIME_SYS_MODE",
        "LIBRIME_SYS_CACHE_DIR",
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "LIBCLANG_PATH",
        "BINDGEN_EXTRA_CLANG_ARGS",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    for file in ["wrapper.h", "include/keycodes.h", "include/modifiers.h"] {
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
    let version = env::var("LIBRIME_VERSION").unwrap_or_else(|_| upstream_version.clone());

    let resolved = match resolve(
        &manifest_dir,
        &out_dir,
        &target,
        &version,
        &upstream_version,
    ) {
        Ok(resolved) => resolved,
        Err(failure) => panic!("librime-sys: {}", failure.message),
    };

    println!("cargo:librime_origin={}", resolved.origin);
    println!("cargo:librime_upstream_version={upstream_version}");
    println!("cargo:librime_version={version}");
    println!("cargo:rustc-env=LIBRIME_COMPATIBLE_VERSION={upstream_version}");
    println!("cargo:include={}", resolved.include_dir.display());
    println!(
        "cargo:rustc-link-search=native={}",
        resolved.lib_dir.display()
    );
    println!("cargo:rustc-link-lib=rime");
    if env::var("CARGO_FEATURE_SEPARATE_GEARS_LIB").is_ok() {
        println!("cargo:rustc-link-lib=rime-gears");
    }

    if target.contains("windows") {
        if let Some(dll) = find_runtime_dll(&resolved.lib_dir) {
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
    version: &str,
    upstream_version: &str,
) -> Result<Resolved, Failure> {
    // 1. Explicit environment variables always win (system package, custom build, wrapper crate...).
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
        validate_dirs(&include_dir, &lib_dir).map_err(|e| {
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
        });
    }

    let mode = Mode::from_env()?;

    if mode == Mode::Auto {
        // A developer who already ran `cargo make` (or built librime manually) keeps using it.
        let local_dist = manifest_dir.join("librime").join("dist");
        if let Some(resolved) = resolved_from_dist(&local_dist, "local librime/dist") {
            return Ok(resolved);
        }
    }

    // Only the official prebuilt release is used. There is deliberately no
    // automatic build-from-source fallback; set LIBRIME_*_DIR explicitly to use
    // a native librime that you built or installed yourself.
    provision_prebuilt(out_dir, target, version, upstream_version)
}

fn validate_dirs(include_dir: &Path, lib_dir: &Path) -> Result<(), String> {
    let header = include_dir.join("rime_api.h");
    if !header.is_file() {
        return Err(format!("missing header {}", header.display()));
    }
    if !lib_dir.is_dir() {
        return Err(format!("missing library directory {}", lib_dir.display()));
    }
    let has_rime = fs::read_dir(lib_dir)
        .map_err(|e| format!("cannot read {}: {e}", lib_dir.display()))?
        .flatten()
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.contains("rime")
                && (name.ends_with(".lib")
                    || name.ends_with(".dll")
                    || name.ends_with(".a")
                    || name.ends_with(".so")
                    || name.contains(".so.")
                    || name.contains(".dylib"))
        });
    if !has_rime {
        return Err(format!(
            "no rime library file found in {}",
            lib_dir.display()
        ));
    }
    Ok(())
}

fn resolved_from_dist(dist: &Path, origin: &str) -> Option<Resolved> {
    let include_dir = dist.join("include");
    let mut lib_candidates = vec![dist.join("lib")];
    lib_candidates.push(dist.join("lib64"));
    for lib_dir in lib_candidates {
        if validate_dirs(&include_dir, &lib_dir).is_ok() {
            return Some(Resolved {
                include_dir,
                lib_dir,
                origin: origin.to_owned(),
            });
        }
    }
    None
}

#[derive(Clone, Copy)]
enum ArchiveKind {
    SevenZ,
    TarBz2,
}

struct AssetSpec {
    /// Suffix of the release asset name for this Rust target.
    suffix: &'static str,
    kind: ArchiveKind,
}

fn asset_spec_for_target(target: &str) -> Option<AssetSpec> {
    let (suffix, kind) = match target {
        "x86_64-pc-windows-msvc" => ("Windows-msvc-x64.7z", ArchiveKind::SevenZ),
        "i686-pc-windows-msvc" => ("Windows-msvc-x86.7z", ArchiveKind::SevenZ),
        "aarch64-pc-windows-msvc" => ("Windows-msvc-arm64.7z", ArchiveKind::SevenZ),
        "x86_64-pc-windows-gnu" => ("Windows-mingw.tar.bz2", ArchiveKind::TarBz2),
        "x86_64-apple-darwin" | "aarch64-apple-darwin" => {
            ("macOS-universal.tar.bz2", ArchiveKind::TarBz2)
        }
        _ => return None,
    };
    Some(AssetSpec { suffix, kind })
}

struct AssetInfo {
    name: String,
    url: String,
    sha256: Option<String>,
}

/// Release asset names and checksums for the version declared in
/// `[package.metadata.librime] compatible-version`. Keeping them here means the
/// default build never depends on the GitHub API (which is rate limited for
/// unauthenticated callers). Update these digests together with the metadata
/// version; a mismatch is caught by the SHA-256 check.
fn pinned_asset(
    version: &str,
    upstream_version: &str,
    target: &str,
) -> Option<(String, &'static str)> {
    if version != upstream_version {
        return None;
    }
    let (name, sha256) = match target {
        "x86_64-pc-windows-msvc" => (
            format!("rime-{version}-Windows-msvc-x64.7z"),
            "a10f0adabbe4aff889ce9555f9ebea9857d2ce565e25246efe9c9d878d3cbad7",
        ),
        "i686-pc-windows-msvc" => (
            format!("rime-{version}-Windows-msvc-x86.7z"),
            "ca1d010cad49205b31f0c13e0357f458cfd98cca47a65a65345a356c66009e0f",
        ),
        "aarch64-pc-windows-msvc" => (
            format!("rime-{version}-Windows-msvc-arm64.7z"),
            "6a34255ff65493c246d3c92e0c7ca188c63f89f35d54ad11cdd5dc7fd756ef49",
        ),
        "x86_64-pc-windows-gnu" => (
            format!("rime-{version}-Windows-mingw.tar.bz2"),
            "8624962e2e61b8736d8f107970cc416560ebdcd2c0c70b8ed2ff9b11bec176ee",
        ),
        "x86_64-apple-darwin" | "aarch64-apple-darwin" => (
            format!("rime-{version}-macOS-universal.tar.bz2"),
            "e82c4986b4efae96887d25097cbf712b6f47ab1cb27a36d4222dff9ff597568e",
        ),
        _ => return None,
    };
    Some((name, sha256))
}

fn provision_prebuilt(
    out_dir: &Path,
    target: &str,
    version: &str,
    upstream_version: &str,
) -> Result<Resolved, Failure> {
    let spec = asset_spec_for_target(target).ok_or_else(|| {
        Failure::unavailable(format!(
            "upstream librime publishes no prebuilt binary for Rust target {target}"
        ))
    })?;

    let cache_base = env::var_os("LIBRIME_SYS_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| default_cache_dir(out_dir));
    let dest_dir = cache_base
        .join(safe_component(version))
        .join(safe_component(target));

    if let Some(resolved) = resolved_from_root(&dest_dir, "prebuilt cache") {
        return Ok(resolved);
    }

    let asset = resolve_asset(version, target, &spec, upstream_version)?;

    println!(
        "cargo:warning=librime-sys: downloading prebuilt librime {} from {}",
        asset.name, asset.url
    );
    let bytes = http_get(
        &asset.url,
        "application/octet-stream",
        None,
        MAX_DOWNLOAD_BYTES,
    )
    .map_err(|e| {
        Failure::unavailable(format!("downloading {} failed: {}", asset.url, e.message))
    })?;

    let actual = sha256_hex(&bytes);
    match asset.sha256.as_deref() {
        Some(expected) => {
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(Failure::fatal(format!(
                    "checksum mismatch for {}: expected {expected}, got {actual}",
                    asset.name
                )));
            }
        }
        None => {
            println!(
                "cargo:warning=librime-sys: release metadata had no SHA-256 digest for {}; relying on TLS authenticity",
                asset.name
            );
        }
    }

    let parent = dest_dir.parent().expect("cache path has parent");
    fs::create_dir_all(parent).map_err(|e| {
        Failure::fatal(format!(
            "cannot create cache directory {}: {e}",
            parent.display()
        ))
    })?;
    let partial_dir = parent.join(format!(
        ".{}-{}.partial",
        dest_dir.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&partial_dir);
    fs::create_dir_all(&partial_dir).map_err(|e| {
        Failure::fatal(format!(
            "cannot create staging directory {}: {e}",
            partial_dir.display()
        ))
    })?;

    let archive_path = partial_dir.join(&asset.name);
    fs::write(&archive_path, &bytes).map_err(|e| {
        Failure::unavailable(format!(
            "cannot write downloaded archive {}: {e}",
            archive_path.display()
        ))
    })?;
    let extract_dir = partial_dir.join("extracted");
    fs::create_dir_all(&extract_dir).map_err(|e| {
        Failure::unavailable(format!(
            "cannot create extraction directory {}: {e}",
            extract_dir.display()
        ))
    })?;
    if let Err(e) = extract_archive(&archive_path, &extract_dir, spec.kind) {
        let _ = fs::remove_dir_all(&partial_dir);
        return Err(e);
    }
    let _ = fs::remove_file(&archive_path);

    if resolved_from_root(&extract_dir, "prebuilt").is_none() {
        let _ = fs::remove_dir_all(&partial_dir);
        return Err(Failure::unavailable(format!(
            "archive {} did not contain dist/include and dist/lib",
            asset.name
        )));
    }

    if dest_dir.exists() {
        // Another concurrent build finished first.
        if let Some(resolved) = resolved_from_root(&dest_dir, "prebuilt cache") {
            let _ = fs::remove_dir_all(&partial_dir);
            return Ok(resolved);
        }
        let _ = fs::remove_dir_all(&dest_dir);
    }
    fs::rename(&extract_dir, &dest_dir).map_err(|e| {
        Failure::unavailable(format!(
            "cannot move extracted librime into {}: {e}",
            dest_dir.display()
        ))
    })?;
    let _ = fs::remove_dir_all(&partial_dir);

    resolved_from_root(&dest_dir, "prebuilt").ok_or_else(|| {
        Failure::unavailable(format!(
            "extracted librime at {} is missing dist/include or dist/lib",
            dest_dir.display()
        ))
    })
}

fn resolved_from_root(root: &Path, origin: &str) -> Option<Resolved> {
    let mut resolved = resolved_from_dist(&root.join("dist"), origin)?;
    resolved.include_dir = fs::canonicalize(&resolved.include_dir).ok()?;
    resolved.lib_dir = fs::canonicalize(&resolved.lib_dir).ok()?;
    Some(resolved)
}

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

fn resolve_asset(
    version: &str,
    target: &str,
    spec: &AssetSpec,
    upstream_version: &str,
) -> Result<AssetInfo, Failure> {
    if let Some((name, sha256)) = pinned_asset(version, upstream_version, target) {
        return Ok(AssetInfo {
            url: format!("https://github.com/{UPSTREAM_REPO}/releases/download/{version}/{name}"),
            name,
            sha256: Some(sha256.to_owned()),
        });
    }

    let api = if version == "latest" {
        format!("https://api.github.com/repos/{UPSTREAM_REPO}/releases/latest")
    } else {
        format!("https://api.github.com/repos/{UPSTREAM_REPO}/releases/tags/{version}")
    };
    let token = env::var("GITHUB_TOKEN")
        .or_else(|_| env::var("GH_TOKEN"))
        .ok()
        .filter(|t| !t.is_empty());
    let body = http_get(
        &api,
        "application/vnd.github+json",
        token.as_deref(),
        4 * 1024 * 1024,
    )
    .map_err(|e| {
        Failure::unavailable(format!(
            "cannot query librime release metadata at {api}: {} (set GITHUB_TOKEN to avoid unauthenticated rate limits)",
            e.message
        ))
    })?;
    let json: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| Failure::unavailable(format!("invalid release metadata from {api}: {e}")))?;
    let assets = json
        .get("assets")
        .and_then(|a| a.as_array())
        .ok_or_else(|| {
            let api_message = json
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("response contains no assets");
            Failure::unavailable(format!(
                "cannot resolve librime release {version:?}: {api_message}"
            ))
        })?;

    for asset in assets {
        let Some(name) = asset.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        if !name.starts_with("rime-")
            || name.starts_with("rime-deps-")
            || !name.ends_with(spec.suffix)
        {
            continue;
        }
        let Some(url) = asset.get("browser_download_url").and_then(|u| u.as_str()) else {
            continue;
        };
        let sha256 = asset
            .get("digest")
            .and_then(|d| d.as_str())
            .and_then(|d| d.strip_prefix("sha256:"))
            .map(str::to_owned);
        return Ok(AssetInfo {
            name: name.to_owned(),
            url: url.to_owned(),
            sha256,
        });
    }

    Err(Failure::unavailable(format!(
        "librime release {version:?} has no prebuilt asset matching *{}",
        spec.suffix
    )))
}

fn http_get(url: &str, accept: &str, token: Option<&str>, limit: u64) -> Result<Vec<u8>, Failure> {
    #[cfg(not(windows))]
    {
        // ureq is built with rustls-no-provider, so install the ring provider once per process.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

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
    let mut request = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", accept);
    if let Some(token) = token {
        request = request.header("Authorization", &format!("Bearer {token}"));
    }
    let mut response = request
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
        ArchiveKind::TarBz2 => {
            let file = File::open(archive).map_err(|e| {
                Failure::unavailable(format!("cannot open {}: {e}", archive.display()))
            })?;
            let decoder = bzip2::read::BzDecoder::new(file);
            let mut tar = tar::Archive::new(decoder);
            tar.unpack(dest).map_err(|e| {
                Failure::unavailable(format!("cannot extract {}: {e}", archive.display()))
            })
        }
    }
}

fn find_runtime_dll(lib_dir: &Path) -> Option<PathBuf> {
    // MSVC/clang archives ship rime.dll; the MinGW archive ships librime.dll.
    for name in ["rime.dll", "librime.dll"] {
        let direct = lib_dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        let in_bin = lib_dir.join("bin").join(name);
        if in_bin.is_file() {
            return Some(in_bin);
        }
    }
    None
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
    let mut destinations = vec![profile_dir.to_path_buf()];
    for sub in ["deps", "examples"] {
        let dir = profile_dir.join(sub);
        if dir.is_dir() {
            destinations.push(dir);
        }
    }
    let dll_name = dll
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("rime.dll"));
    for dir in destinations {
        let dest = dir.join(dll_name);
        if let Err(e) = copy_if_changed(dll, &dest) {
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
    let bytes = http_get(
        spec.url,
        "application/octet-stream",
        None,
        MAX_DOWNLOAD_BYTES,
    )
    .map_err(|e| format!("downloading libclang failed: {}", e.message))?;
    let actual = sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(spec.sha256) {
        return Err(format!(
            "libclang wheel checksum mismatch: expected {}, got {actual}",
            spec.sha256
        ));
    }

    let parent = dest_dir.parent().expect("libclang cache path has parent");
    fs::create_dir_all(parent)
        .map_err(|e| format!("cannot create cache directory {}: {e}", parent.display()))?;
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

    if dest_dir.exists() {
        let _ = fs::remove_dir_all(&partial_dir);
        if library_path.is_file() {
            return Ok(dest_dir);
        }
        let _ = fs::remove_dir_all(&dest_dir);
    }
    if let Err(e) = fs::rename(&partial_dir, &dest_dir) {
        let _ = fs::remove_dir_all(&partial_dir);
        return Err(format!(
            "cannot move extracted libclang into {}: {e}",
            dest_dir.display()
        ));
    }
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
    }
    let bindings = builder.generate().map_err(|e| format!("{e}"))?;
    let out_path = out_dir.join("bindings.rs");
    bindings
        .write_to_file(&out_path)
        .map_err(|e| format!("{e}"))?;
    Ok(())
}
