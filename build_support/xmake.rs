use super::{cache_base, http_get, lock_cache, sha256_hex, Failure, MAX_DOWNLOAD_BYTES};
use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = "3.1.3";
const MINIMUM: (u32, u32, u32) = (3, 1, 0);
const SOURCE_HASH: &str = "b995cc16378bc826661537e1caed2d5b9c25d10581370e80086670b85d6b71ed";

fn version(exe: &Path) -> Option<(u32, u32, u32)> {
    let output = Command::new(exe).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let start = text.split_once("xmake v")?.1;
    let mut nums = start.split(|c: char| !c.is_ascii_digit()).take(3);
    Some((
        nums.next()?.parse().ok()?,
        nums.next()?.parse().ok()?,
        nums.next()?.parse().ok()?,
    ))
}

fn official_binary(host: &str) -> Option<(&'static str, &'static str)> {
    Some(match host {
        "x86_64-pc-windows-msvc" | "x86_64-pc-windows-gnu" => (
            "win64.exe",
            "f8171a7132e9a7f6bf00e587fc6709266b179d3ada80a5c23a6731eee1af6974",
        ),
        "i686-pc-windows-msvc" | "i686-pc-windows-gnu" => (
            "win32.exe",
            "e1d23781352e9718b2d99df7a3bc56611eb98e7662f54883aacb4a3842d18782",
        ),
        "aarch64-pc-windows-msvc" | "aarch64-pc-windows-gnullvm" => (
            "arm64.exe",
            "fef3512cc9eafa68f243f9173d8dae6928a783a3f539a1754c8e37a973b7008c",
        ),
        "x86_64-unknown-linux-gnu" => (
            "linux.x86_64",
            "7bafe5bfde5cd57bc961c4fd6fe1b8bc20b349ee02cdbc9b45d63f44daa621af",
        ),
        "x86_64-apple-darwin" => (
            "macos.x86_64",
            "87683694c27528a203d8a1a1d621cb54e4e3a87e3e0973024d2d427a04a1c542",
        ),
        "aarch64-apple-darwin" => (
            "macos.arm64",
            "6d32c0c94b2c4dcc3a6bad691f7cad84de4d3868a42682c70ad307b5ed34e3b8",
        ),
        _ => return None,
    })
}

fn download(name: &str, hash: &str, path: &Path) -> Result<(), Failure> {
    let url = format!("https://github.com/xmake-io/xmake/releases/download/v{VERSION}/{name}");
    println!("cargo:warning=librime-sys: fetching official Xmake {VERSION} ({name})");
    let bytes = http_get(&url, "application/octet-stream", MAX_DOWNLOAD_BYTES)
        .map_err(|e| Failure::fatal(format!("cannot download {name}: {}", e.message)))?;
    if sha256_hex(&bytes) != hash {
        return Err(Failure::fatal(format!("checksum mismatch for {name}")));
    }
    fs::write(path, bytes)
        .map_err(|e| Failure::fatal(format!("cannot write {}: {e}", path.display())))
}

fn make_xmake(cache: &Path, exe: &Path, jobs: &str, host: &str) -> Result<(), Failure> {
    let name = format!("xmake-v{VERSION}.tar.gz");
    let archive = cache.join(&name);
    download(&name, SOURCE_HASH, &archive)?;
    let build = cache.join("src");
    fs::create_dir_all(&build).map_err(|e| Failure::fatal(e.to_string()))?;
    let file = File::open(&archive).map_err(|e| Failure::fatal(e.to_string()))?;
    tar::Archive::new(flate2::read::MultiGzDecoder::new(file))
        .unpack(&build)
        .map_err(|e| Failure::fatal(format!("cannot unpack Xmake source: {e}")))?;
    let _ = fs::remove_file(&archive);
    let configure = fs::read_dir(&build)
        .map_err(|e| Failure::fatal(e.to_string()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.join("configure").is_file())
        .ok_or_else(|| Failure::fatal("official Xmake source archive has no configure script"))?;
    let prefix = exe.parent().and_then(Path::parent).expect("Xmake prefix");
    let freebsd = host.ends_with("-freebsd");
    let make = if freebsd { "gmake" } else { "make" };
    let command = |program: &str| {
        let mut cmd = Command::new(program);
        cmd.current_dir(&configure);
        if freebsd {
            // Same bootstrap flags as the fork's FreeBSD CI.
            let mut ldflags = env::var_os("LDFLAGS").unwrap_or_default();
            ldflags.push(" -lexecinfo");
            cmd.env("LDFLAGS", ldflags);
        }
        cmd
    };
    super::source::run(
        command("sh")
            .arg("./configure")
            .arg(format!("--prefix={}", prefix.display())),
        "configure official Xmake (needs a host C compiler)",
    )?;
    super::source::run(
        command(make).args(["-j", jobs]),
        "compile official Xmake (needs GNU Make)",
    )?;
    super::source::run(command(make).arg("install"), "install official Xmake")?;
    Ok(())
}

pub(super) fn resolve(out_dir: &Path, host: &str, jobs: &str) -> Result<PathBuf, Failure> {
    if let Some(path) = env::var_os("LIBRIME_SYS_XMAKE") {
        let exe = PathBuf::from(path);
        let exe = if exe.is_relative() && exe.components().count() > 1 {
            std::path::absolute(exe).map_err(|e| Failure::fatal(e.to_string()))?
        } else {
            exe
        };
        if version(&exe).is_some_and(|v| v >= MINIMUM) {
            return Ok(exe);
        }
        return Err(Failure::fatal(format!(
            "LIBRIME_SYS_XMAKE={} must point to runnable Xmake 3.1.0+",
            exe.display()
        )));
    }

    let system = PathBuf::from("xmake");
    if version(&system).is_some_and(|v| v >= MINIMUM) {
        return Ok(system);
    }

    let cache = std::path::absolute(
        cache_base(out_dir)
            .join("host-tools")
            .join(VERSION)
            .join(host),
    )
    .map_err(|e| Failure::fatal(e.to_string()))?;
    let _lock = lock_cache(&cache)?;
    let exe =
        cache
            .join("install")
            .join("bin")
            .join(if cfg!(windows) { "xmake.exe" } else { "xmake" });
    if version(&exe).is_some_and(|v| v >= MINIMUM) {
        return Ok(exe);
    }

    if let Some((suffix, hash)) = official_binary(host) {
        fs::create_dir_all(exe.parent().unwrap()).map_err(|e| Failure::fatal(e.to_string()))?;
        download(&format!("xmake-bundle-v{VERSION}.{suffix}"), hash, &exe)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))
                .map_err(|e| Failure::fatal(e.to_string()))?;
        }
        if version(&exe).is_some_and(|v| v >= MINIMUM) {
            return Ok(exe);
        }
        println!("cargo:warning=librime-sys: official Xmake binary could not run on {host}");
    }
    if cfg!(unix) {
        println!("cargo:warning=librime-sys: building official Xmake from source for {host}");
        make_xmake(&cache, &exe, jobs, host)?;
    } else {
        return Err(Failure::fatal(format!(
            "no runnable official Xmake bundle for {host}; set LIBRIME_SYS_XMAKE to Xmake 3.1.0+"
        )));
    }

    if version(&exe).is_some_and(|v| v >= MINIMUM) {
        Ok(exe)
    } else {
        Err(Failure::fatal("the bootstrapped Xmake cannot run on this host; set LIBRIME_SYS_XMAKE to a compatible installation"))
    }
}
