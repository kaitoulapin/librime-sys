#[path = "../build_support/source_ref.rs"]
mod source_ref;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch {
    path: PathBuf,
    base: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(&base).unwrap();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = base.join(format!("rime-source-ref-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self { path, base }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Only remove the uniquely created test directory, never a caller path.
        if self.path.parent() == Some(&self.base) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Source Ref Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

#[test]
fn resolves_branch_tag_and_sha_without_building_a_moving_checkout() {
    let scratch = Scratch::new();
    let repo = scratch.path.join("repository");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "rabbit"]);
    git(&repo, &["commit", "--allow-empty", "-m", "baseline"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["branch", "upstream-sync"]);
    git(&repo, &["tag", "-a", "v1", "-m", "annotated"]);
    git(&repo, &["commit", "--allow-empty", "-m", "rabbit change"]);
    let first = git(&repo, &["rev-parse", "HEAD"]);
    let url = repo.to_str().unwrap();
    assert_eq!(source_ref::resolve(url, "upstream-sync").unwrap(), base);
    assert_eq!(source_ref::resolve(url, "rabbit").unwrap(), first);
    assert_eq!(source_ref::resolve(url, "v1").unwrap(), base);
    assert_eq!(source_ref::resolve(url, "refs/tags/v1").unwrap(), base);
    assert_eq!(
        source_ref::resolve(url, "refs/heads/rabbit").unwrap(),
        first
    );
    assert_eq!(
        source_ref::resolve("unused", &first.to_ascii_uppercase()).unwrap(),
        first
    );
    assert!(source_ref::resolve(url, "missing").is_err());
    assert!(source_ref::resolve(url, "rabbit\nwrong").is_err());
    git(&repo, &["tag", "rabbit"]);
    assert!(source_ref::resolve(url, "rabbit")
        .unwrap_err()
        .contains("ambiguous"));
    git(&repo, &["tag", "-d", "rabbit"]);

    // Resolve, then let the branch advance before fetching the old SHA.
    git(&repo, &["commit", "--allow-empty", "-m", "branch advances"]);
    let second = git(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(first, second);
    assert_eq!(source_ref::resolve(url, "rabbit").unwrap(), second);
    let checkout = scratch.path.join("exact");
    source_ref::checkout_exact(url, &first, &checkout).unwrap();
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), first);
    source_ref::checkout_exact(url, &first, &checkout).unwrap();
    assert!(source_ref::checkout_exact(url, &second, &checkout).is_err());
}
