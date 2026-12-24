//! Explicit source references are resolved once, then fetched by immutable SHA.
//! A moving ref must never be used directly as a native SDK cache key.
use std::path::Path;
use std::process::{Command, Output};

fn valid_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn output(command: &mut Command, stage: &str) -> Result<Output, String> {
    let result = command
        .output()
        .map_err(|error| format!("{stage}: {error}"))?;
    if !result.status.success() {
        return Err(format!(
            "{stage}: {}; {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(result)
}

fn text(command: &mut Command, stage: &str) -> Result<String, String> {
    String::from_utf8(output(command, stage)?.stdout)
        .map_err(|error| format!("{stage}: invalid UTF-8: {error}"))
}

pub(crate) fn resolve(url: &str, reference: &str) -> Result<String, String> {
    if valid_sha(reference) {
        return Ok(reference.to_ascii_lowercase());
    }
    let (branch, tag) = if reference.starts_with("refs/heads/") {
        (Some(reference.to_owned()), None)
    } else if reference.starts_with("refs/tags/") {
        (None, Some(reference.to_owned()))
    } else if reference.starts_with("refs/") {
        return Err("SOURCE_REF must be a branch, tag, or full commit SHA".into());
    } else {
        (
            Some(format!("refs/heads/{reference}")),
            Some(format!("refs/tags/{reference}")),
        )
    };
    for name in branch.iter().chain(tag.iter()) {
        output(
            Command::new("git").args(["check-ref-format", name]),
            "invalid LIBRIME_SYS_SOURCE_REF",
        )?;
    }
    let peeled = tag.as_ref().map(|name| format!("{name}^{{}}"));
    let mut query = Command::new("git");
    query.args(["ls-remote", "--exit-code", url]);
    query.args(branch.iter().chain(tag.iter()).chain(peeled.iter()));
    let remote = text(&mut query, "resolve librime source ref")?;

    let mut branch_sha = None;
    let mut tag_sha = None;
    let mut peeled_sha = None;
    for line in remote.lines() {
        let Some((sha, name)) = line.split_once('\t') else {
            return Err("invalid git ls-remote result".into());
        };
        if !valid_sha(sha) {
            return Err("git ls-remote returned an invalid commit SHA".into());
        }
        if branch.as_deref() == Some(name) {
            branch_sha = Some(sha);
        } else if tag.as_deref() == Some(name) {
            tag_sha = Some(sha);
        } else if peeled.as_deref() == Some(name) {
            peeled_sha = Some(sha);
        }
    }
    if branch_sha.is_some() && tag_sha.is_some() {
        return Err(format!(
            "ambiguous source ref {reference:?}; use refs/heads/ or refs/tags/"
        ));
    }
    branch_sha
        .or_else(|| tag_sha.map(|sha| peeled_sha.unwrap_or(sha)))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("source ref {reference:?} not found in {url}"))
}

pub(crate) fn checkout_exact(url: &str, revision: &str, checkout: &Path) -> Result<(), String> {
    if !valid_sha(revision) {
        return Err("expected a full commit SHA".into());
    }
    if checkout.join(".git").is_dir() {
        let existing = Command::new("git")
            .current_dir(checkout)
            .args(["rev-parse", "HEAD"])
            .output()
            .map_err(|error| format!("read cached checkout: {error}"))?;
        if existing.status.success() {
            let head = String::from_utf8_lossy(&existing.stdout);
            return if head.trim() == revision {
                Ok(())
            } else {
                Err(format!(
                    "cached checkout HEAD {} does not match {revision}",
                    head.trim()
                ))
            };
        }
        // A previous fetch may have been interrupted before checkout.
    } else {
        output(
            Command::new("git").args(["init", "--quiet"]).arg(checkout),
            "initialize source checkout",
        )?;
    }
    output(
        Command::new("git").current_dir(checkout).args([
            "fetch",
            "--depth",
            "1",
            "--no-tags",
            url,
            revision,
        ]),
        "fetch exact librime source revision",
    )?;
    output(
        Command::new("git").current_dir(checkout).args([
            "checkout",
            "--quiet",
            "--detach",
            "FETCH_HEAD",
        ]),
        "checkout exact librime source revision",
    )?;
    let head = text(
        Command::new("git")
            .current_dir(checkout)
            .args(["rev-parse", "HEAD"]),
        "verify source checkout",
    )?;
    if head.trim() != revision {
        return Err(format!(
            "fetched checkout {} does not match {revision}",
            head.trim()
        ));
    }
    Ok(())
}
