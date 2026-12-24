//! Build a pinned release or an explicitly selected immutable source revision.
use super::{
    cache_base, lock_cache, resolved_from_dist, resolved_static_from_dist, Failure, Resolved,
    FORK_REPO, RELEASE_TAG, SOURCE_REV,
};
use std::env;
use std::path::Path;
use std::process::Command;

struct NativeTarget {
    platform: &'static str,
    arch: &'static str,
    toolchain: Option<&'static str>,
}

fn native_target(target: &str) -> Option<NativeTarget> {
    let arch = target.split('-').next()?;
    let (platform, arch, toolchain) = if target.ends_with("windows-msvc") {
        (
            "windows",
            match arch {
                "x86_64" => "x64",
                "i686" => "x86",
                "aarch64" => "arm64",
                _ => return None,
            },
            Some("msvc"),
        )
    } else if target.ends_with("windows-gnu") {
        (
            "mingw",
            match arch {
                "x86_64" => "x86_64",
                "i686" => "i386",
                _ => return None,
            },
            Some("mingw"),
        )
    } else if target.ends_with("apple-darwin") {
        (
            "macosx",
            match arch {
                "x86_64" => "x86_64",
                "aarch64" => "arm64",
                _ => return None,
            },
            Some("xcode"),
        )
    } else if target.contains("-linux-") || target.ends_with("-freebsd") {
        let platform = if target.ends_with("-freebsd") {
            "bsd"
        } else {
            "linux"
        };
        (
            platform,
            match arch {
                "x86_64" => "x86_64",
                "i686" => "i386",
                "aarch64" => "arm64",
                "armv7" => "armv7",
                "riscv64gc" => "riscv64",
                _ => return None,
            },
            None,
        )
    } else {
        return None;
    };
    Some(NativeTarget {
        platform,
        arch,
        toolchain,
    })
}

pub(super) fn run(command: &mut Command, stage: &str) -> Result<(), Failure> {
    let status = command.status().map_err(|error| {
        Failure::fatal(format!(
            "{stage}: cannot start {:?}: {error}",
            command.get_program()
        ))
    })?;
    if !status.success() {
        return Err(Failure::fatal(format!("{stage}: {status}")));
    }
    Ok(())
}

pub(super) fn provision_source(
    out_dir: &Path,
    target: &str,
    static_link: bool,
    source_ref: Option<&str>,
) -> Result<Resolved, Failure> {
    let host = env::var("HOST").unwrap_or_default();
    let native = native_target(target).ok_or_else(|| {
        Failure::fatal(format!(
            "no source-build mapping for {target}; provide a target SDK with LIBRIME_SYS_SDK_DIR"
        ))
    })?;
    let toolchain_override = env::var("LIBRIME_SYS_XMAKE_TOOLCHAIN")
        .ok()
        .filter(|s| !s.is_empty());
    let apple_cross = host.ends_with("apple-darwin") && target.ends_with("apple-darwin");
    if (!apple_cross && host != target || target.contains("linux-musl"))
        && toolchain_override.is_none()
    {
        return Err(Failure::fatal(format!(
            "source build for {target} on {host} needs a matching Xmake toolchain; set LIBRIME_SYS_XMAKE_TOOLCHAIN or provide an SDK"
        )));
    }
    let toolchain = toolchain_override.as_deref().or(native.toolchain);
    let separate = env::var_os("CARGO_FEATURE_SEPARATE_GEARS_LIB").is_some();
    let layout = if static_link {
        "static"
    } else if separate {
        "split"
    } else {
        "shared"
    };
    let url = format!("https://github.com/{FORK_REPO}.git");
    let revision = match source_ref {
        Some(reference) => super::source_ref::resolve(&url, reference).map_err(Failure::fatal)?,
        None => SOURCE_REV.to_owned(),
    };
    let identity = if source_ref.is_some() {
        format!("source-ref-v1\n{FORK_REPO}\n{revision}")
    } else {
        // Preserve all existing caches for the default pinned release.
        format!("{RELEASE_TAG}\n{SOURCE_REV}")
    };
    let key = super::sha256_hex(
        format!("{identity}\n{host}\n{target}\n{toolchain:?}\n{layout}").as_bytes(),
    );
    // A short directory keeps Windows object and plugin checkout paths manageable.
    let cache = std::path::absolute(cache_base(out_dir).join("source").join(&key[..20]))
        .map_err(|e| Failure::fatal(e.to_string()))?;
    let _lock = lock_cache(&cache)?;
    let dist = cache.join("dist");
    let resolve_sdk = if static_link {
        resolved_static_from_dist
    } else {
        resolved_from_dist
    };
    if let Some(mut resolved) = resolve_sdk(&dist, "fork source cache", target) {
        resolved.source_revision = Some(revision.clone());
        return Ok(resolved);
    }

    let checkout = cache.join("checkout");
    if source_ref.is_some() {
        super::source_ref::checkout_exact(&url, &revision, &checkout).map_err(Failure::fatal)?;
    } else if !checkout.is_dir() {
        run(
            Command::new("git")
                .args(["clone", "--depth", "1", "--branch", RELEASE_TAG, &url])
                .arg(&checkout),
            "clone pinned librime source",
        )?;
    }
    let head = Command::new("git")
        .current_dir(&checkout)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| Failure::fatal(format!("read pinned checkout: {e}")))?;
    if !head.status.success() || String::from_utf8_lossy(&head.stdout).trim() != revision {
        return Err(Failure::fatal(format!(
            "librime checkout does not match pinned revision {revision}: {}",
            checkout.display()
        )));
    }

    // Keep Xmake's global state and package locks in a writable build cache,
    // unless the caller explicitly configured a global Xmake directory.
    let xmake_home = std::path::absolute(cache_base(out_dir).join("xmake"))
        .map_err(|e| Failure::fatal(e.to_string()))?;
    let scratch = cache.join("tmp");
    std::fs::create_dir_all(&scratch).map_err(|e| Failure::fatal(e.to_string()))?;
    let jobs = env::var("NUM_JOBS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(4)
        .clamp(1, 8)
        .to_string();
    let exe = super::xmake::resolve(out_dir, &host, &jobs)?;
    let xmake = || {
        let mut command = Command::new(&exe);
        command.current_dir(&checkout);
        if env::var_os("XMAKE_GLOBALDIR").is_none() {
            command.env("XMAKE_GLOBALDIR", &xmake_home);
        }
        if env::var_os("XMAKE_TMPDIR").is_none() {
            command.env("XMAKE_TMPDIR", &scratch);
        }
        if cfg!(windows) {
            command.env("TEMP", &scratch).env("TMP", &scratch);
            // Git is also called by the fork when fetching its pinned plugins.
            let index = env::var("GIT_CONFIG_COUNT")
                .ok()
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(0);
            command
                .env("GIT_CONFIG_COUNT", (index + 1).to_string())
                .env(format!("GIT_CONFIG_KEY_{index}"), "core.longpaths")
                .env(format!("GIT_CONFIG_VALUE_{index}"), "true");
        }
        command
    };
    let mut config = xmake();
    config.current_dir(&checkout).args([
        "f",
        "-c",
        "-y",
        "-p",
        native.platform,
        "-a",
        native.arch,
        "-m",
        "release",
        "--deps=managed",
        if static_link {
            "--library=static"
        } else {
            "--library=shared"
        },
        "--tests=n",
        "--tools=n",
        "--merged_plugins=y",
    ]);
    if let Some(toolchain) = toolchain {
        config.arg(format!("--toolchain={toolchain}"));
    }
    if separate {
        config.arg("--separate_libs=y");
    }
    let label = source_ref.unwrap_or(RELEASE_TAG);
    println!("cargo:warning=librime-sys: building {label} ({revision}) for {target} with Xmake");
    run(
        &mut config,
        "configure librime (install Xmake 3.1+ and a native C++ toolchain)",
    )?;
    run(xmake().args(["build", "-y", "-j", &jobs]), "build librime")?;
    // Install into staging: an interrupted install must never look like a cache hit.
    let staging = cache.join("sdk-staging");
    run(
        xmake().args(["install", "-y", "-o"]).arg(&staging),
        "install librime SDK",
    )?;
    if resolve_sdk(&staging, "fork source", target).is_none() {
        return Err(Failure::fatal(
            "Xmake did not install the expected librime SDK",
        ));
    }
    std::fs::rename(&staging, &dist)
        .map_err(|e| Failure::fatal(format!("cannot publish {}: {e}", dist.display())))?;
    let mut resolved = resolve_sdk(&dist, "fork source", target)
        .ok_or_else(|| Failure::fatal("could not resolve locally built librime SDK"))?;
    resolved.source_revision = Some(revision);
    Ok(resolved)
}
