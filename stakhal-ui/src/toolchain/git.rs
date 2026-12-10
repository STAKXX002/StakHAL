use gtk4::glib;
use stakhal_core::source::{list_local_branches, read_git_context_excluding, GitContext};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectGitSnapshot {
    pub context: Option<GitContext>,
    pub branches: Vec<String>,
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
}
