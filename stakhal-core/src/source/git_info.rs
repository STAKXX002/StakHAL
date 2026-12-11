use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Git repository identity and working tree status for an STM32 project directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitContext {
    pub repo_root: PathBuf,
    pub branch: Option<String>,
    pub detached: bool,
    pub short_hash: String,
    pub full_hash: String,
    pub dirty: bool,
    pub ahead: Option<usize>,
    pub behind: Option<usize>,
}

impl GitContext {
    /// Human-readable branch or detached-HEAD label.
    pub fn branch_or_detached_label(&self) -> &str {
        if self.detached {
            "DETACHED HEAD"
        } else {
            self.branch.as_deref().unwrap_or("unknown")
        }
    }

    /// Concise `branch @ hash[*]` summary suitable for badges and build logs.
    pub fn format_summary(&self) -> String {
        let dirty_suffix = if self.dirty { "-dirty" } else { "" };
        format!(
            "{} @ {}{}",
            self.branch_or_detached_label(),
            self.short_hash,
            dirty_suffix
        )
    }
}

/// Parse the output of `git rev-parse --abbrev-ref HEAD`.
/// Returns `(Some(branch_name), false)` on a branch, `(None, true)` for detached `HEAD`,
/// or `(None, false)` when stdout is empty.
pub fn parse_branch_name(abbrev_ref_stdout: &str) -> (Option<String>, bool) {
    let trimmed = abbrev_ref_stdout.trim();
    if trimmed.is_empty() {
        (None, false)
    } else if trimmed == "HEAD" {
        (None, true)
    } else {
        (Some(trimmed.to_string()), false)
    }
}

/// Parse a non-empty trimmed hash string from `git rev-parse HEAD` / `--short HEAD`.
pub fn parse_hash_output(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Derive a fallback short hash prefix when `--short` output is unavailable.
pub fn derive_short_hash(full_hash: &str) -> String {
    full_hash.trim().chars().take(7).collect()
}

/// Parse `git status --porcelain` output and return true if any entry indicates a dirty tree.
pub fn parse_porcelain_dirty(status_stdout: &str) -> bool {
    parse_porcelain_dirty_excluding(status_stdout, &[])
}

/// Parse `git status --porcelain` output, optionally ignoring untracked (`??`) generated files
/// matching any basename or relative suffix in `ignored_files` (such as `stakhal_build_info.h`).
pub fn parse_porcelain_dirty_excluding(status_stdout: &str, ignored_files: &[&str]) -> bool {
    status_stdout.lines().any(|line| {
        let trimmed_end = line.trim_end_matches(['\r', '\n']);
        if trimmed_end.trim().is_empty() {
            return false;
        }
        if !ignored_files.is_empty() {
            if let Some(rest) = trimmed_end.strip_prefix("?? ") {
                let unquoted = rest.trim().trim_matches('"');
                if ignored_files.iter().any(|ign| {
                    !ign.is_empty() && (unquoted == *ign || unquoted.ends_with(&format!("/{ign}")))
                }) {
                    return false;
                }
            }
        }
        true
    })
}

/// Parse `git rev-list --left-right --count HEAD...@{upstream}` output (`"<ahead>\t<behind>"`).
pub fn parse_ahead_behind(rev_list_stdout: &str) -> Option<(usize, usize)> {
    let mut parts = rev_list_stdout.split_whitespace();
    let ahead = parts.next()?.parse::<usize>().ok()?;
    let behind = parts.next()?.parse::<usize>().ok()?;
    Some((ahead, behind))
}

fn run_git_stdout(project_dir: &Path, args: &[&str]) -> Option<String> {
    if !project_dir.exists() {
        return None;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(project_dir)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Inspect Git repository context for `project_dir` by invoking the `git` CLI.
/// Returns `None` if `project_dir` does not exist, is not inside a git work tree,
/// has no commits (unborn HEAD), or `git` is unavailable.
pub fn read_git_context(project_dir: &Path) -> Option<GitContext> {
    read_git_context_excluding(project_dir, &[])
}

/// Inspect Git repository context while optionally ignoring untracked generated files
/// (such as `stakhal_build_info.h`) when computing `dirty`.
pub fn read_git_context_excluding(
    project_dir: &Path,
    ignored_untracked: &[&str],
) -> Option<GitContext> {
    let top_level = run_git_stdout(project_dir, &["rev-parse", "--show-toplevel"])?;
    let top_trimmed = top_level.trim();
    if top_trimmed.is_empty() {
        return None;
    }
    let repo_root = PathBuf::from(top_trimmed);

    let full_raw = run_git_stdout(project_dir, &["rev-parse", "HEAD"])?;
    let full_hash = parse_hash_output(&full_raw)?;

    let short_hash = run_git_stdout(project_dir, &["rev-parse", "--short", "HEAD"])
        .and_then(|s| parse_hash_output(&s))
        .unwrap_or_else(|| derive_short_hash(&full_hash));

    let abbrev_raw = run_git_stdout(project_dir, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let (branch, detached) = parse_branch_name(&abbrev_raw);

    let status_raw = run_git_stdout(project_dir, &["status", "--porcelain", "-uall"])?;
    let dirty = parse_porcelain_dirty_excluding(&status_raw, ignored_untracked);

    let (ahead, behind) = run_git_stdout(
        project_dir,
        &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    )
    .and_then(|s| parse_ahead_behind(&s))
    .map(|(a, b)| (Some(a), Some(b)))
    .unwrap_or((None, None));

    Some(GitContext {
        repo_root,
        branch,
        detached,
        short_hash,
        full_hash,
        dirty,
        ahead,
        behind,
    })
}

/// Parse sorted local branch names from `git for-each-ref --format=%(refname:short) refs/heads/`.
pub fn parse_local_branches(for_each_ref_stdout: &str) -> Vec<String> {
    for_each_ref_stdout
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// List local branches (`refs/heads/*`) for the repository containing `project_dir`.
/// Returns an empty `Vec` if `project_dir` is not in a git repository or git fails.
pub fn list_local_branches(project_dir: &Path) -> Vec<String> {
    let Some(stdout) = run_git_stdout(
        project_dir,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname:short)",
            "refs/heads/",
        ],
    ) else {
        return Vec::new();
    };
    parse_local_branches(&stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_branch_name_variants() {
        assert_eq!(
            parse_branch_name("main\n"),
            (Some("main".to_string()), false)
        );
        assert_eq!(
            parse_branch_name("  feat/uart5-pi-comm \r\n"),
            (Some("feat/uart5-pi-comm".to_string()), false)
        );
        assert_eq!(parse_branch_name("HEAD\n"), (None, true));
        assert_eq!(parse_branch_name("   \n"), (None, false));
    }

    #[test]
    fn test_parse_hash_and_short_fallback() {
        assert_eq!(
            parse_hash_output("abcdef1234567890\n"),
            Some("abcdef1234567890".to_string())
        );
        assert_eq!(parse_hash_output(" \n "), None);
        assert_eq!(derive_short_hash("abcdef1234567890"), "abcdef1");
        assert_eq!(derive_short_hash("abc"), "abc");
    }

    #[test]
    fn test_parse_porcelain_dirty_and_exclusions() {
        assert!(!parse_porcelain_dirty(""));
        assert!(!parse_porcelain_dirty("   \n\n"));
        assert!(parse_porcelain_dirty(" M Core/Src/main.c\n"));
        assert!(parse_porcelain_dirty("?? new_file.txt\n"));

        // Excluding untracked generated header avoids self-dirtying
        assert!(!parse_porcelain_dirty_excluding(
            "?? Core/Inc/stakhal_build_info.h\n",
            &["stakhal_build_info.h"]
        ));
        assert!(parse_porcelain_dirty_excluding(
            "?? Core/Inc/stakhal_build_info.h\n M Core/Src/main.c\n",
            &["stakhal_build_info.h"]
        ));
        // Staged or modified tracked header still marks dirty
        assert!(parse_porcelain_dirty_excluding(
            " M Core/Inc/stakhal_build_info.h\n",
            &["stakhal_build_info.h"]
        ));
    }

    #[test]
    fn test_parse_ahead_behind() {
        assert_eq!(parse_ahead_behind("0\t0\n"), Some((0, 0)));
        assert_eq!(parse_ahead_behind("3 2\n"), Some((3, 2)));
        assert_eq!(parse_ahead_behind("12\t0"), Some((12, 0)));
        assert_eq!(parse_ahead_behind(""), None);
        assert_eq!(parse_ahead_behind("fatal: no upstream"), None);
    }

    #[test]
    fn test_git_context_formatting() {
        let ctx = GitContext {
            repo_root: PathBuf::from("/tmp/repo"),
            branch: Some("feat/serial-link".to_string()),
            detached: false,
            short_hash: "a1b2c3d".to_string(),
            full_hash: "a1b2c3d4e5f6".to_string(),
            dirty: true,
            ahead: Some(1),
            behind: Some(0),
        };
        assert_eq!(ctx.branch_or_detached_label(), "feat/serial-link");
        assert_eq!(ctx.format_summary(), "feat/serial-link @ a1b2c3d-dirty");

        let detached = GitContext {
            repo_root: PathBuf::from("/tmp/repo"),
            branch: None,
            detached: true,
            short_hash: "a1b2c3d".to_string(),
            full_hash: "a1b2c3d4e5f6".to_string(),
            dirty: false,
            ahead: None,
            behind: None,
        };
        assert_eq!(detached.branch_or_detached_label(), "DETACHED HEAD");
        assert_eq!(detached.format_summary(), "DETACHED HEAD @ a1b2c3d");
    }

    #[test]
    fn test_parse_local_branches() {
        let out = "feat/serial-link\nfeat/uart5-pi-comm\n  main  \n\npcb-f446ret6\n";
        assert_eq!(
            parse_local_branches(out),
            vec![
                "feat/serial-link".to_string(),
                "feat/uart5-pi-comm".to_string(),
                "main".to_string(),
                "pcb-f446ret6".to_string(),
            ]
        );
        assert!(parse_local_branches("  \n\n").is_empty());
    }
}
