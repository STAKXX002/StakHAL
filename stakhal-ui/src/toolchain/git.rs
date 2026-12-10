use gtk4::glib;
use stakhal_core::source::{list_local_branches, read_git_context_excluding, GitContext};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectGitSnapshot {
    pub context: Option<GitContext>,
    pub branches: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchCheckoutOutcome {
    Switched(GitContext),
    RefusedDirtyTree(String),
    Failed(String),
}

/// Safely switch to `target_branch` without `-f`/`--force` or automatic stashing.
/// Refuses when the working tree has uncommitted changes (ignoring untracked generated
/// `stakhal_build_info.h`). Intended to run off the GTK main thread.
pub fn checkout_branch_safe(project_dir: &Path, target_branch: &str) -> BranchCheckoutOutcome {
    let branch = target_branch.trim();
    if branch.is_empty() {
        return BranchCheckoutOutcome::Failed("No target branch specified.".to_string());
    }

    let Some(ctx) = read_git_context_excluding(project_dir, &["stakhal_build_info.h"]) else {
        return BranchCheckoutOutcome::Failed(
            "Project directory is not inside a valid Git repository.".to_string(),
        );
    };

    if ctx.dirty {
        return BranchCheckoutOutcome::RefusedDirtyTree(format!(
            "Cannot switch to branch '{}': working tree on `{}` has uncommitted changes. Commit or discard changes manually before switching branches.",
            branch,
            ctx.format_summary()
        ));
    }

    let output = match Command::new("git")
        .arg("-C")
        .arg(project_dir)
        .arg("checkout")
        .arg(branch)
        .output()
    {
        Ok(out) => out,
        Err(err) => {
            return BranchCheckoutOutcome::Failed(format!(
                "Failed to execute git checkout '{}': {}",
                branch, err
            ));
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        } else {
            stderr
        };
        return BranchCheckoutOutcome::Failed(format!(
            "git checkout '{}' failed: {}",
            branch, detail
        ));
    }

    match read_git_context_excluding(project_dir, &["stakhal_build_info.h"]) {
        Some(new_ctx) => BranchCheckoutOutcome::Switched(new_ctx),
        None => BranchCheckoutOutcome::Failed(format!(
            "Switched to '{}', but failed to re-read Git context.",
            branch
        )),
    }
}

/// Read the git context (excluding untracked generated `stakhal_build_info.h`) and local
/// branches for `project_dir`. Safe to invoke on background threads.
pub fn read_project_git_snapshot(project_dir: &Path) -> ProjectGitSnapshot {
    let context = read_git_context_excluding(project_dir, &["stakhal_build_info.h"]);
    let branches = if context.is_some() {
        list_local_branches(project_dir)
    } else {
        Vec::new()
    };
    ProjectGitSnapshot { context, branches }
}

/// Run a git CLI operation on a background thread and invoke `on_complete` on the GTK main
/// thread once it finishes, preventing main-thread UI stalls.
pub fn spawn_git_task<T, F, C>(work: F, on_complete: C)
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    C: FnOnce(T) + 'static,
{
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = work();
        let _ = tx.send(result);
    });

    let mut callback = Some(on_complete);
    glib::timeout_add_local(Duration::from_millis(15), move || match rx.try_recv() {
        Ok(res) => {
            if let Some(cb) = callback.take() {
                cb(res);
            }
            glib::ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn test_read_project_git_snapshot_non_repo_and_temp_repo() {
        let base = std::env::temp_dir().join(format!("stakhal_git_snap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let non_repo = read_project_git_snapshot(&base);
        assert!(non_repo.context.is_none());
        assert!(non_repo.branches.is_empty());

        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::process::Command::new("git")
            .args(["-C", &repo.to_string_lossy(), "init", "-b", "main"])
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["-C", &repo.to_string_lossy(), "config", "user.name", "Test"])
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args([
                "-C",
                &repo.to_string_lossy(),
                "config",
                "user.email",
                "t@example.com",
            ])
            .output()
            .unwrap();
        std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
        std::process::Command::new("git")
            .args(["-C", &repo.to_string_lossy(), "add", "."])
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["-C", &repo.to_string_lossy(), "commit", "-m", "init"])
            .output()
            .unwrap();

        let snap = read_project_git_snapshot(&repo);
        let ctx = snap.context.expect("git context expected");
        assert_eq!(ctx.branch.as_deref(), Some("main"));
        assert_eq!(snap.branches, vec!["main".to_string()]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_spawn_git_task_executes_off_main_thread() {
        let done = Rc::new(Cell::new(false));
        let done_cb = Rc::clone(&done);
        let worker_tid = Rc::new(Cell::new(None));
        let worker_tid_cb = Rc::clone(&worker_tid);
        let main_tid = std::thread::current().id();

        spawn_git_task(
            move || std::thread::current().id(),
            move |tid| {
                worker_tid_cb.set(Some(tid));
                done_cb.set(true);
            },
        );

        let start = std::time::Instant::now();
        while !done.get() && start.elapsed() < Duration::from_secs(2) {
            while glib::MainContext::default().iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(done.get(), "spawn_git_task callback must complete");
        assert_ne!(
            worker_tid.get(),
            Some(main_tid),
            "git task must run on worker thread"
        );
    }

    #[test]
    fn test_checkout_branch_safe_refuses_dirty_and_switches_clean() {
        let base = std::env::temp_dir().join(format!("stakhal_git_chk_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&base)
                .args(args)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "-b", "main"]).status.success());
        assert!(git(&["config", "user.name", "Test"]).status.success());
        assert!(git(&["config", "user.email", "t@example.com"])
            .status
            .success());
        std::fs::write(base.join("main.c"), "int v = 1;\n").unwrap();
        assert!(git(&["add", "."]).status.success());
        assert!(git(&["commit", "-m", "main"]).status.success());
        assert!(git(&["branch", "feat/serial-link"]).status.success());

        // Dirty tree -> RefusedDirtyTree without switching
        std::fs::write(base.join("main.c"), "int v = 2;\n").unwrap();
        let refused = checkout_branch_safe(&base, "feat/serial-link");
        assert!(matches!(
            refused,
            BranchCheckoutOutcome::RefusedDirtyTree(_)
        ));
        assert_eq!(
            read_git_context_excluding(&base, &[])
                .unwrap()
                .branch
                .as_deref(),
            Some("main")
        );

        // Clean tree -> Switches cleanly
        assert!(git(&["checkout", "--", "main.c"]).status.success());
        let switched = checkout_branch_safe(&base, "feat/serial-link");
        match switched {
            BranchCheckoutOutcome::Switched(ctx) => {
                assert_eq!(ctx.branch.as_deref(), Some("feat/serial-link"));
            }
            other => panic!("Expected Switched, got {:?}", other),
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
