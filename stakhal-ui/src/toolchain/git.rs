use gtk4::glib;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub use stakhal_toolchain::git::{
    checkout_branch_safe, read_project_git_snapshot, BranchCheckoutOutcome, ProjectGitSnapshot,
};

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
