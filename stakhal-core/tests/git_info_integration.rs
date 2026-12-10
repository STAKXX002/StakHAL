use stakhal_core::source::{list_local_branches, read_git_context, read_git_context_excluding};
use std::fs;
use std::path::Path;
use std::process::Command;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git command should execute");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_test_repo(dir: &Path) {
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.name", "Test User"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
}

#[test]
fn test_git_info_integration_branches_dirty_subdir_detached_worktree_and_nonrepo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // 1. Non-git directory and nonexistent path return None
    let non_git = root.join("not_a_repo");
    fs::create_dir_all(&non_git).unwrap();
    assert_eq!(read_git_context(&non_git), None);
    assert_eq!(read_git_context(&root.join("missing_dir")), None);

    // 2. Unborn repository (no commits yet) cleanly returns None
    let repo = root.join("firmware_repo");
    fs::create_dir_all(repo.join("Core/Src")).unwrap();
    fs::create_dir_all(repo.join("Core/Inc")).unwrap();
    init_test_repo(&repo);
    assert_eq!(read_git_context(&repo), None);

    // 3. Commit initial state on main
    fs::write(
        repo.join("Core/Src/main.c"),
        "int main(void) { return 0; }\n",
    )
    .unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial commit"]);

    let ctx_main = read_git_context(&repo).expect("main git context should succeed");
    assert_eq!(ctx_main.branch.as_deref(), Some("main"));
    assert!(!ctx_main.detached);
    assert!(!ctx_main.dirty);
    assert_eq!(ctx_main.full_hash.len(), 40);
    assert!(!ctx_main.short_hash.is_empty());
    assert!(ctx_main.full_hash.starts_with(&ctx_main.short_hash));
    assert_eq!(
        ctx_main.repo_root.canonicalize().unwrap(),
        repo.canonicalize().unwrap()
    );

    // 4. Subdirectory inside repo resolves same repo_root and branch
    let subdir_ctx =
        read_git_context(&repo.join("Core/Src")).expect("subdirectory git context should succeed");
    assert_eq!(subdir_ctx.branch.as_deref(), Some("main"));
    assert_eq!(subdir_ctx.full_hash, ctx_main.full_hash);
    assert_eq!(
        subdir_ctx.repo_root.canonicalize().unwrap(),
        repo.canonicalize().unwrap()
    );

    // 5. Switch to second branch with a new commit
    run_git(&repo, &["checkout", "-b", "feat/uart5-pi-comm"]);
    fs::write(
        repo.join("Core/Src/main.c"),
        "int main(void) { return 1; }\n",
    )
    .unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "uart5 integration"]);

    let ctx_feat = read_git_context(&repo).expect("feature branch git context");
    assert_eq!(ctx_feat.branch.as_deref(), Some("feat/uart5-pi-comm"));
    assert!(!ctx_feat.detached);
    assert!(!ctx_feat.dirty);
    assert_ne!(ctx_feat.full_hash, ctx_main.full_hash);

    // 6. Untracked generated header exclusion vs genuine dirty change
    fs::write(
        repo.join("Core/Inc/stakhal_build_info.h"),
        "#define STAKHAL_BUILD_HASH \"temp\"\n",
    )
    .unwrap();
    assert!(read_git_context(&repo).unwrap().dirty);
    assert!(
        !read_git_context_excluding(&repo, &["stakhal_build_info.h"])
            .unwrap()
            .dirty
    );

    fs::write(
        repo.join("Core/Src/main.c"),
        "int main(void) { return 2; }\n",
    )
    .unwrap();
    let ctx_dirty = read_git_context(&repo).unwrap();
    assert!(ctx_dirty.dirty);

    // Clean tree before detached / worktree checks
    run_git(&repo, &["checkout", "--", "Core/Src/main.c"]);
    let _ = fs::remove_file(repo.join("Core/Inc/stakhal_build_info.h"));

    // 7. Detached HEAD state
    run_git(&repo, &["checkout", "--detach", "HEAD~1"]);
    let ctx_detached = read_git_context(&repo).expect("detached HEAD context");
    assert!(ctx_detached.detached);
    assert_eq!(ctx_detached.branch, None);
    assert_eq!(ctx_detached.full_hash, ctx_main.full_hash);

    // 8. Linked git worktree
    let wt_dir = root.join("firmware_wt");
    let wt_str = wt_dir.to_string_lossy().into_owned();
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/worktree-branch",
            &wt_str,
            "main",
        ],
    );
    let ctx_wt = read_git_context(&wt_dir).expect("worktree git context should succeed");
    assert_eq!(ctx_wt.branch.as_deref(), Some("feat/worktree-branch"));
    assert!(!ctx_wt.detached);
    assert!(!ctx_wt.dirty);
    assert_eq!(
        ctx_wt.repo_root.canonicalize().unwrap(),
        wt_dir.canonicalize().unwrap()
    );

    // 9. Local branch enumeration handles multi-branch repos and non-repos
    let branches = list_local_branches(&repo);
    assert!(branches.contains(&"main".to_string()));
    assert!(branches.contains(&"feat/uart5-pi-comm".to_string()));
    assert!(branches.contains(&"feat/worktree-branch".to_string()));
    assert!(list_local_branches(&non_git).is_empty());
}
