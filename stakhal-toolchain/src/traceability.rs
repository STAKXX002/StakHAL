use stakhal_core::adapter::{
    apply_manifest_to_banner_spec, classify_banner_with_prefixes, BannerKind, BannerSpec,
    ProjectAdapter, ProjectManifest, Stm32CubeAdapter,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Check if a directory is inside a Git repository.
pub fn is_git_repository(project_dir: &Path) -> bool {
    let output = Command::new("git")
        .arg("-C")
        .arg(project_dir)
        .arg("rev-parse")
        .arg("--is-inside-work-tree")
        .output();

    match output {
        Ok(out) => out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true",
        Err(_) => false,
    }
}

/// Retrieve the current short commit hash for the target, appending "-dirty" if the working
/// tree has changes. Ignores untracked generated build-info header files to avoid self-dirtying.
pub fn get_git_build_hash_for_target(
    project_dir: &Path,
    target: &stakhal_core::target::TargetDefinition,
) -> Option<String> {
    if !is_git_repository(project_dir) {
        return None;
    }

    let rev_output = Command::new("git")
        .arg("-C")
        .arg(project_dir)
        .arg("rev-parse")
        .arg("--short")
        .arg("HEAD")
        .output()
        .ok()?;

    if !rev_output.status.success() {
        return None;
    }

    let hash = String::from_utf8_lossy(&rev_output.stdout)
        .trim()
        .to_string();
    if hash.is_empty() {
        return None;
    }

    let status_output = Command::new("git")
        .arg("-C")
        .arg(project_dir)
        .arg("status")
        .arg("--porcelain")
        .output()
        .ok()?;

    let status_str = String::from_utf8_lossy(&status_output.stdout);
    // Filter out the target's generated build-info header itself if untracked to avoid self-dirtying
    let is_dirty = status_str.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.contains(&target.header_filename)
    });

    if is_dirty {
        Some(format!("{}-dirty", hash))
    } else {
        Some(hash)
    }
}

/// Retrieve the current short commit hash, appending "-dirty" if the working tree has changes.
/// Returns None if the directory is not inside a git repository or git fails.
pub fn get_git_build_hash(project_dir: &Path) -> Option<String> {
    let target = resolve_target_for_project(project_dir);
    get_git_build_hash_for_target(project_dir, &target)
}

/// Locate the include directory for the project (e.g. Core/Inc or Inc).
pub fn resolve_include_directory(project_dir: &Path) -> PathBuf {
    if project_dir.join("Core").join("Inc").exists() {
        project_dir.join("Core").join("Inc")
    } else if project_dir.join("Inc").exists() {
        project_dir.join("Inc")
    } else {
        project_dir.join("Core").join("Inc")
    }
}

/// Ensure that `target.gitignore_entry` is present in the project's `.gitignore`.
/// Returns Ok(true) if `.gitignore` was modified, Ok(false) if already present or no `.gitignore`.
pub fn ensure_gitignore_ignores_build_info_for_target(
    project_dir: &Path,
    target: &stakhal_core::target::TargetDefinition,
) -> Result<bool, std::io::Error> {
    let gitignore_path = project_dir.join(".gitignore");
    if !gitignore_path.is_file() {
        return Ok(false);
    }

    let header_glob = format!("**/{}", target.header_filename);
    let content = fs::read_to_string(&gitignore_path)?;
    for line in content.lines() {
        let t = line.trim();
        if t == target.gitignore_entry || t == target.header_filename || t == header_glob {
            return Ok(false);
        }
    }

    let mut new_content = content;
    if !new_content.ends_with('\n') && !new_content.is_empty() {
        new_content.push('\n');
    }
    new_content.push_str(&format!(
        "\n# StakHAL build traceability (generated)\n{}\n",
        target.gitignore_entry
    ));
    fs::write(&gitignore_path, new_content)?;
    Ok(true)
}

/// Ensure that the resolved target's build-info header is present in `.gitignore`.
/// Returns Ok(true) if `.gitignore` was modified, Ok(false) if already present or no `.gitignore`.
pub fn ensure_gitignore_ignores_build_info(project_dir: &Path) -> Result<bool, std::io::Error> {
    let target = resolve_target_for_project(project_dir);
    ensure_gitignore_ignores_build_info_for_target(project_dir, &target)
}

/// Resolve target definition for a given project directory, honoring an explicit CLI override first,
/// then querying the `AdapterRegistry` + optional `stakhal.toml` manifest.
pub fn resolve_target_for_project_with_override(
    project_dir: &Path,
    target_override: Option<&str>,
) -> stakhal_core::target::TargetDefinition {
    if let Some(target_str) = target_override {
        if let Some(target) = stakhal_core::target::TargetDefinition::from_name(target_str) {
            return target;
        }
    }

    let registry = stakhal_core::adapter::AdapterRegistry::with_builtins();
    let manifest = stakhal_core::adapter::load_manifest_from_dir(project_dir)
        .ok()
        .flatten()
        .map(|parsed| parsed.manifest);
    let selection = stakhal_core::adapter::resolve_adapter_with_manifest(
        &registry,
        project_dir,
        manifest.as_ref(),
    );
    if let stakhal_core::adapter::DetectionOutcome::Unique(det) = selection.outcome {
        if let Some(hint) = det.target_hint {
            if let Some(target) = stakhal_core::target::TargetDefinition::from_name(&hint) {
                return target;
            }
        }
    }

    stakhal_core::target::TargetDefinition::legacy()
}

/// Resolve target definition for a given project directory without a CLI override.
pub fn resolve_target_for_project(project_dir: &Path) -> stakhal_core::target::TargetDefinition {
    resolve_target_for_project_with_override(project_dir, None)
}

fn resolve_target_for_source_file(main_c_path: &Path) -> stakhal_core::target::TargetDefinition {
    if let Some(parent) = main_c_path.parent() {
        let project_root = if parent.file_name().is_some_and(|n| n == "Src") {
            parent.parent().and_then(|p| {
                if p.file_name().is_some_and(|n| n == "Core") {
                    p.parent()
                } else {
                    Some(p)
                }
            })
        } else {
            Some(parent)
        };
        if let Some(dir) = project_root {
            return resolve_target_for_project(dir);
        }
    }
    stakhal_core::target::TargetDefinition::legacy()
}

/// Generate header file for a specific target definition, embedding Git branch/commit macros.
pub fn generate_build_info_header_for_target(
    project_dir: &Path,
    target: &stakhal_core::target::TargetDefinition,
) -> Result<String, std::io::Error> {
    let git_ctx =
        stakhal_core::source::read_git_context_excluding(project_dir, &[&target.header_filename]);
    let hash = match git_ctx {
        Some(ref ctx) => {
            if ctx.dirty {
                format!("{}-dirty", ctx.short_hash)
            } else {
                ctx.short_hash.clone()
            }
        }
        None => get_git_build_hash_for_target(project_dir, target)
            .unwrap_or_else(|| "unknown".to_string()),
    };

    let inc_dir = resolve_include_directory(project_dir);
    fs::create_dir_all(&inc_dir)?;

    let header_path = inc_dir.join(&target.header_filename);
    let content = target.render_header_with_git(&hash, git_ctx.as_ref());

    fs::write(&header_path, content)?;

    // Ensure .gitignore ignores the generated header if .gitignore exists
    let _ = ensure_gitignore_ignores_build_info_for_target(project_dir, target);

    Ok(hash)
}

/// Generate the target's build-info header for the project.
/// Overwrites the file if it already exists.
/// Returns the build hash that was written into the header.
pub fn generate_build_info_header(project_dir: &Path) -> Result<String, std::io::Error> {
    let target = resolve_target_for_project(project_dir);
    generate_build_info_header_for_target(project_dir, &target)
}

/// Check if build traceability symbols for `target` are already present in `main_c_path`.
pub fn is_traceability_enabled_in_source_for_target(
    main_c_path: &Path,
    target: &stakhal_core::target::TargetDefinition,
) -> bool {
    if !main_c_path.is_file() {
        return false;
    }
    match fs::read_to_string(main_c_path) {
        Ok(content) => {
            (content.contains(&target.header_filename) && content.contains(&target.hash_macro))
                || (content.contains("aa_build_info.h") && content.contains("AA_BUILD_HASH"))
        }
        Err(_) => false,
    }
}

/// Check if build traceability symbols are already present in main.c.
pub fn is_traceability_enabled_in_source(main_c_path: &Path) -> bool {
    let target = resolve_target_for_source_file(main_c_path);
    is_traceability_enabled_in_source_for_target(main_c_path, &target)
}

/// Generate a diff preview showing what will be inserted into main.c for `target`.
pub fn generate_traceability_diff_preview_for_target(
    main_c_path: &Path,
    target: &stakhal_core::target::TargetDefinition,
) -> String {
    let filename = main_c_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("main.c");

    format!(
        "--- {file}\n\
         +++ {file}\n\n\
         /* USER CODE BEGIN Includes */\n\
         +{include_stmt}\n\
         /* USER CODE END Includes */\n\n\
         /* USER CODE BEGIN 2 */\n\
         +  {printf_stmt}\n\
         /* USER CODE END 2 */\n",
        file = filename,
        include_stmt = target.include_directive(),
        printf_stmt = target.banner_printf_statement(),
    )
}

/// Generate a diff preview showing what will be inserted into main.c.
pub fn generate_traceability_diff_preview(main_c_path: &Path) -> String {
    let target = resolve_target_for_source_file(main_c_path);
    generate_traceability_diff_preview_for_target(main_c_path, &target)
}

fn detect_region_indentation(content: &str) -> &'static str {
    for line in content.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with("/*") && !trimmed.starts_with('*') {
            let leading = line.len() - line.trim_start().len();
            if leading >= 4 {
                return "    ";
            } else if leading >= 2 {
                return "  ";
            }
        }
    }
    "  "
}

/// Insert build traceability #include and boot banner printf into main.c for `target`.
pub fn insert_traceability_into_source_for_target(
    main_c_path: &Path,
    project_dir: &Path,
    target: &stakhal_core::target::TargetDefinition,
) -> Result<(), String> {
    if !main_c_path.is_file() {
        return Err(format!("Source file not found: {}", main_c_path.display()));
    }

    if is_traceability_enabled_in_source_for_target(main_c_path, target) {
        let _ = generate_build_info_header_for_target(project_dir, target);
        return Ok(());
    }

    // Verify required USER CODE regions exist before making any edits
    let initial_regions =
        stakhal_core::source::marker_scan::scan_file(main_c_path).map_err(|e| {
            format!(
                "Failed to parse USER CODE markers in {}: {}",
                main_c_path.display(),
                e
            )
        })?;

    let has_includes = initial_regions.iter().any(|r| r.tag == "Includes");
    let has_post_init = initial_regions.iter().any(|r| r.tag == "2");

    if !has_includes {
        return Err("USER CODE region 'Includes' not found in main.c".to_string());
    }
    if !has_post_init {
        return Err("USER CODE region '2' not found in main.c".to_string());
    }

    // Step 1: Collect edits for both USER CODE regions from a single consistent scan
    let content = fs::read_to_string(main_c_path)
        .map_err(|e| format!("Failed to read {}: {}", main_c_path.display(), e))?;

    let inc_region = initial_regions
        .iter()
        .find(|r| r.tag == "Includes")
        .expect("Includes region verified above");

    let post_init_region = initial_regions
        .iter()
        .find(|r| r.tag == "2")
        .expect("USER CODE 2 region verified above");

    let inc_content = &content[inc_region.byte_range.0..inc_region.byte_range.1];
    let pending_inc = if !inc_content.contains(&target.header_filename) {
        let mut new_inc = inc_content.to_string();
        if new_inc.is_empty() || !new_inc.ends_with('\n') {
            new_inc.push('\n');
        }
        new_inc.push_str(&format!("{}\n", target.include_directive()));
        Some(new_inc)
    } else {
        None
    };

    let post_init_content = &content[post_init_region.byte_range.0..post_init_region.byte_range.1];
    let pending_post_init = if !post_init_content.contains(&target.hash_macro) {
        let indent = detect_region_indentation(post_init_content);
        let trailing_ws = post_init_content
            .chars()
            .rev()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect::<String>();

        let trimmed_content = &post_init_content[..post_init_content.len() - trailing_ws.len()];
        let mut new_post_init = trimmed_content.to_string();
        if new_post_init.is_empty() || !new_post_init.ends_with('\n') {
            new_post_init.push('\n');
        }
        new_post_init.push_str(&format!(
            "{}{}\n{}",
            indent,
            target.banner_printf_statement(),
            trailing_ws
        ));
        Some(new_post_init)
    } else {
        None
    };

    // Step 2: Apply all pending region edits in one atomic writeback
    let mut edits: Vec<(&stakhal_core::source::marker_scan::UserRegion, &str)> = Vec::new();
    if let Some(ref new_inc) = pending_inc {
        edits.push((inc_region, new_inc.as_str()));
    }
    if let Some(ref new_post_init) = pending_post_init {
        edits.push((post_init_region, new_post_init.as_str()));
    }
    if !edits.is_empty() {
        stakhal_core::source::writeback::write_regions(main_c_path, &edits)
            .map_err(|e| format!("Failed to write traceability regions: {}", e))?;
    }

    // Step 3: Ensure build info header and .gitignore entry exist
    let _ = generate_build_info_header_for_target(project_dir, target);

    Ok(())
}

/// Insert build traceability #include and boot banner printf into main.c.
pub fn insert_traceability_into_source(
    main_c_path: &Path,
    project_dir: &Path,
) -> Result<(), String> {
    let target = resolve_target_for_project(project_dir);
    insert_traceability_into_source_for_target(main_c_path, project_dir, &target)
}

/// Structured boot banner metadata parsed via an adapter [`BannerSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBuildBanner {
    pub hash_token: String,
    pub clean_hash: String,
    pub is_dirty: bool,
    pub branch: Option<String>,
    pub kind: BannerKind,
}

/// Comparison result between a received serial boot banner and the project's Git context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SerialGitMatchStatus {
    NoBannerYet,
    UnknownBuild,
    MatchesBuild { summary: String, is_dirty: bool },
    Mismatch { running: String, expected: String },
}

/// Resolve the effective [`BannerSpec`] for the active adapter and optional manifest.
pub fn resolve_active_banner_spec(
    adapter: Option<&dyn ProjectAdapter>,
    manifest: Option<&ProjectManifest>,
) -> BannerSpec {
    let base = adapter
        .map(|a| a.banner_spec())
        .unwrap_or_else(|| Stm32CubeAdapter.banner_spec());
    apply_manifest_to_banner_spec(base, manifest)
}

fn default_serial_banner_prefixes() -> Vec<String> {
    let mut prefixes: Vec<String> = stakhal_core::target::TargetDefinition::all()
        .iter()
        .map(|t| t.serial_prefix.clone())
        .collect();
    for p in Stm32CubeAdapter.banner_spec().prefixes {
        if !prefixes.contains(&p) {
            prefixes.push(p);
        }
    }
    prefixes
}

/// Parse an incoming serial line using an optional adapter [`BannerSpec`], routing
/// classification through [`classify_banner_with_prefixes`] while preserving trailing
/// `branch=<name>` / `(branch)` / `[branch]` metadata and bare-hash compatibility.
pub fn parse_extended_build_banner_with_spec(
    line: &str,
    spec: Option<&BannerSpec>,
) -> Option<ParsedBuildBanner> {
    let prefixes: Vec<String> = match spec {
        Some(s) if !s.prefixes.is_empty() => s.prefixes.clone(),
        _ => default_serial_banner_prefixes(),
    };
    let prefix_refs: Vec<&str> = prefixes.iter().map(String::as_str).collect();

    for subline in line.split('\n') {
        for tag in &prefixes {
            if tag.is_empty() {
                continue;
            }
            if let Some(idx) = subline.find(tag.as_str()) {
                let after = subline[idx + tag.len()..]
                    .trim_matches(|c: char| c == '\r' || c == '\n')
                    .trim();
                let mut parts = after.split_whitespace();
                let hash_token = parts.next()?.to_string();
                if hash_token.is_empty() {
                    continue;
                }
                let is_dirty = hash_token.ends_with("-dirty");
                let clean_hash = hash_token
                    .strip_suffix("-dirty")
                    .unwrap_or(&hash_token)
                    .to_string();

                let mut branch = None;
                for tok in parts {
                    if let Some(val) = tok.strip_prefix("branch=") {
                        let b = val.trim_matches('"').trim();
                        if !b.is_empty() {
                            branch = Some(b.to_string());
                        }
                    } else if (tok.starts_with('[') && tok.ends_with(']'))
                        || (tok.starts_with('(') && tok.ends_with(')'))
                    {
                        let inner = tok[1..tok.len() - 1].trim();
                        if !inner.is_empty() {
                            branch = Some(inner.to_string());
                        }
                    }
                }

                let kind = classify_banner_with_prefixes(subline, &prefix_refs);

                return Some(ParsedBuildBanner {
                    hash_token,
                    clean_hash,
                    is_dirty,
                    branch,
                    kind,
                });
            }
        }
    }
    None
}

/// Parse an incoming serial line for a registered target build banner prefix, including
/// optional trailing `branch=<name>` / `(branch)` / `[branch]` metadata while remaining
/// compatible with bare-hash firmware banners.
pub fn parse_extended_build_banner(line: &str) -> Option<ParsedBuildBanner> {
    parse_extended_build_banner_with_spec(line, None)
}

/// Parse an incoming serial line for a registered target build banner prefix.
/// Returns `Some((hash, is_dirty))` if matched.
pub fn parse_build_banner_line(line: &str) -> Option<(String, bool)> {
    parse_extended_build_banner(line).map(|b| (b.hash_token, b.is_dirty))
}

fn hashes_match_prefix(banner_clean: &str, ctx: &stakhal_core::source::GitContext) -> bool {
    if banner_clean.len() < 4 {
        return false;
    }
    ctx.short_hash.eq_ignore_ascii_case(banner_clean)
        || ctx
            .full_hash
            .to_ascii_lowercase()
            .starts_with(&banner_clean.to_ascii_lowercase())
        || banner_clean
            .to_ascii_lowercase()
            .starts_with(&ctx.short_hash.to_ascii_lowercase())
}

fn resolve_tag_commit_hash(repo_root: &Path, tag: &str) -> Option<String> {
    if tag.is_empty() || tag.starts_with('-') || tag.contains("..") {
        return None;
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("rev-parse")
        .arg("--verify")
        .arg("--quiet")
        .arg(format!("refs/tags/{tag}^{{commit}}"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if commit.is_empty() {
        None
    } else {
        Some(commit)
    }
}

fn banner_matches_git_context(
    banner: &ParsedBuildBanner,
    ctx: &stakhal_core::source::GitContext,
) -> bool {
    let clean = banner.clean_hash.as_str();
    match &banner.kind {
        BannerKind::Release(tag) => {
            if let Some(tag_commit) = resolve_tag_commit_hash(&ctx.repo_root, tag) {
                return hashes_match_prefix(&tag_commit, ctx);
            }
            ctx.branch.as_deref() == Some(tag.as_str())
        }
        BannerKind::Dev(token) => {
            if let Some((_, hash)) = token.rsplit_once("-g") {
                hashes_match_prefix(hash, ctx)
            } else {
                hashes_match_prefix(token, ctx)
            }
        }
        BannerKind::Dirty => {
            if let Some((_, hash)) = clean.rsplit_once("-g") {
                hashes_match_prefix(hash, ctx)
            } else if hashes_match_prefix(clean, ctx) {
                true
            } else if clean.starts_with('v') && clean.contains('.') {
                resolve_tag_commit_hash(&ctx.repo_root, clean)
                    .is_some_and(|c| hashes_match_prefix(&c, ctx))
                    || ctx.branch.as_deref() == Some(clean)
            } else {
                false
            }
        }
        BannerKind::Unknown => hashes_match_prefix(clean, ctx),
    }
}

fn normalize_branch_cmp(name: &str) -> &str {
    if name.eq_ignore_ascii_case("DETACHED HEAD") || name.eq_ignore_ascii_case("DETACHED") {
        "DETACHED"
    } else {
        name.trim()
    }
}

/// Compare a received serial boot banner against `last_build_git` and `loaded_git`.
pub fn compare_serial_banner_to_git(
    banner: Option<&ParsedBuildBanner>,
    last_build_git: Option<&stakhal_core::source::GitContext>,
    loaded_git: Option<&stakhal_core::source::GitContext>,
) -> SerialGitMatchStatus {
    let Some(banner) = banner else {
        return SerialGitMatchStatus::NoBannerYet;
    };
    if banner.clean_hash.is_empty() || banner.clean_hash == "unknown" {
        return SerialGitMatchStatus::UnknownBuild;
    }

    let expected_opt = loaded_git.or(last_build_git);
    let Some(expected) = expected_opt else {
        return SerialGitMatchStatus::UnknownBuild;
    };

    let running_desc = if let Some(ref br) = banner.branch {
        format!("{} @ {}", br, banner.hash_token)
    } else {
        banner.hash_token.clone()
    };
    let expected_desc = expected.format_summary();

    if let Some(ref banner_branch) = banner.branch {
        if normalize_branch_cmp(banner_branch)
            != normalize_branch_cmp(expected.branch_or_detached_label())
        {
            return SerialGitMatchStatus::Mismatch {
                running: running_desc,
                expected: expected_desc,
            };
        }
    }

    let matches_expected = banner_matches_git_context(banner, expected);
    let last_build_conflicts =
        last_build_git.is_some_and(|lb| !banner_matches_git_context(banner, lb));

    if matches_expected && !last_build_conflicts {
        SerialGitMatchStatus::MatchesBuild {
            summary: expected_desc,
            is_dirty: banner.is_dirty || matches!(banner.kind, BannerKind::Dirty),
        }
    } else {
        SerialGitMatchStatus::Mismatch {
            running: running_desc,
            expected: expected_desc,
        }
    }
}

/// Parse an incoming serial stream line for exact state-name transitions.
/// Matches trimmed line content against known state machine node names.
pub fn parse_state_transition_line(line: &str, known_nodes: &[String]) -> Option<String> {
    for subline in line.split('\n') {
        let trimmed = subline
            .trim()
            .trim_matches(|c: char| c == '\r' || c == '\n');
        if trimmed.is_empty() {
            continue;
        }
        if let Some(matched) = known_nodes.iter().find(|n| n.as_str() == trimmed) {
            return Some(matched.clone());
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceabilityStatus {
    /// No captured hash yet (or not connected / not a git repo)
    Unknown,
    /// Flashed from uncommitted working tree near base_hash
    Dirty { base_hash: String },
    /// Matches current HEAD (0 commits behind)
    MatchesWorkingTree { hash: String },
    /// Behind HEAD by count commits
    BehindWorkingTree { hash: String, count: usize },
    /// Captured hash is not an ancestor of current HEAD (different branch or history)
    Diverged { hash: String },
}

/// Compare a captured build hash against project Git repository's HEAD.
pub fn compare_build_hash_to_head(project_dir: &Path, captured_hash: &str) -> TraceabilityStatus {
    let trimmed = captured_hash.trim();
    if trimmed.is_empty() || trimmed == "unknown" {
        return TraceabilityStatus::Unknown;
    }

    if let Some(base) = trimmed.strip_suffix("-dirty") {
        return TraceabilityStatus::Dirty {
            base_hash: base.to_string(),
        };
    }

    if !is_git_repository(project_dir) {
        return TraceabilityStatus::Unknown;
    }

    // Run `git rev-list --count <captured_hash>..HEAD`
    let range = format!("{}..HEAD", trimmed);
    let output = Command::new("git")
        .arg("-C")
        .arg(project_dir)
        .arg("rev-list")
        .arg("--count")
        .arg(&range)
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let count_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if let Ok(count) = count_str.parse::<usize>() {
                if count == 0 {
                    TraceabilityStatus::MatchesWorkingTree {
                        hash: trimmed.to_string(),
                    }
                } else {
                    TraceabilityStatus::BehindWorkingTree {
                        hash: trimmed.to_string(),
                        count,
                    }
                }
            } else {
                TraceabilityStatus::Diverged {
                    hash: trimmed.to_string(),
                }
            }
        }
        _ => TraceabilityStatus::Diverged {
            hash: trimmed.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    #[test]
    fn test_non_git_directory_returns_unknown() {
        let temp_dir =
            std::env::temp_dir().join(format!("stakhal_test_nongit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        assert!(!is_git_repository(&temp_dir));
        assert_eq!(get_git_build_hash(&temp_dir), None);

        let hash = generate_build_info_header(&temp_dir).unwrap();
        assert_eq!(hash, "unknown");

        let header_path = temp_dir.join("Core/Inc/stakhal_build_info.h");
        assert!(header_path.is_file());
        let content = fs::read_to_string(&header_path).unwrap();
        assert!(content.contains("#define STAKHAL_BUILD_HASH \"unknown\""));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_git_repo_clean_and_dirty_hashes() {
        let temp_dir =
            std::env::temp_dir().join(format!("stakhal_test_git_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        // Initialize a git repo
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("init")
            .output()
            .unwrap();

        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("config")
            .arg("user.name")
            .arg("TestUser")
            .output()
            .unwrap();

        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("config")
            .arg("user.email")
            .arg("test@example.com")
            .output()
            .unwrap();

        // Create an initial file and commit
        let dummy_file = temp_dir.join("dummy.txt");
        let mut f = File::create(&dummy_file).unwrap();
        writeln!(f, "initial content").unwrap();

        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("add")
            .arg("dummy.txt")
            .output()
            .unwrap();

        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("commit")
            .arg("-m")
            .arg("initial commit")
            .output()
            .unwrap();

        assert!(is_git_repository(&temp_dir));

        // Test clean state
        let clean_hash = get_git_build_hash(&temp_dir).unwrap();
        assert!(!clean_hash.ends_with("-dirty"));
        assert!(!clean_hash.is_empty());

        let gen_clean = generate_build_info_header(&temp_dir).unwrap();
        assert_eq!(gen_clean, clean_hash);

        // Make working tree dirty
        let mut f2 = std::fs::OpenOptions::new()
            .append(true)
            .open(&dummy_file)
            .unwrap();
        writeln!(f2, "dirty change").unwrap();

        let dirty_hash = get_git_build_hash(&temp_dir).unwrap();
        assert!(dirty_hash.ends_with("-dirty"));
        assert_eq!(dirty_hash, format!("{}-dirty", clean_hash));

        let gen_dirty = generate_build_info_header(&temp_dir).unwrap();
        assert_eq!(gen_dirty, dirty_hash);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_gitignore_append() {
        let temp_dir =
            std::env::temp_dir().join(format!("stakhal_test_gitignore_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let gitignore = temp_dir.join(".gitignore");
        fs::write(&gitignore, "build/\n").unwrap();

        let added = ensure_gitignore_ignores_build_info(&temp_dir).unwrap();
        assert!(added);

        let content = fs::read_to_string(&gitignore).unwrap();
        assert!(content.contains("Core/Inc/stakhal_build_info.h"));

        // Running again should not duplicate
        let added_again = ensure_gitignore_ignores_build_info(&temp_dir).unwrap();
        assert!(!added_again);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_insert_traceability_into_source_lifecycle() {
        let temp_dir =
            std::env::temp_dir().join(format!("stakhal_test_trace_src_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(temp_dir.join("Core/Src")).unwrap();
        fs::create_dir_all(temp_dir.join("Core/Inc")).unwrap();

        let main_c_path = temp_dir.join("Core/Src/main.c");
        let initial_main_c = r#"/* USER CODE BEGIN Header */
/* USER CODE END Header */

/* USER CODE BEGIN Includes */
#include <stdio.h>
#include "commands.h"
/* USER CODE END Includes */

int main(void)
{
  HAL_Init();

  /* USER CODE BEGIN 2 */
  commands_init();
  printf("BOOTING\r\n");
  /* USER CODE END 2 */

  while (1)
  {
  }
}
"#;
        fs::write(&main_c_path, initial_main_c).unwrap();

        assert!(!is_traceability_enabled_in_source(&main_c_path));

        let diff_preview = generate_traceability_diff_preview(&main_c_path);
        assert!(diff_preview.contains("#include \"stakhal_build_info.h\""));
        assert!(diff_preview.contains("printf(\"STAKHAL_BUILD: %s\\r\\n\", STAKHAL_BUILD_HASH);"));

        let res = insert_traceability_into_source(&main_c_path, &temp_dir);
        assert!(res.is_ok(), "Insertion failed: {:?}", res);

        assert!(is_traceability_enabled_in_source(&main_c_path));

        let modified_c = fs::read_to_string(&main_c_path).unwrap();
        assert!(modified_c.contains("#include \"stakhal_build_info.h\""));
        assert!(modified_c.contains("printf(\"STAKHAL_BUILD: %s\\r\\n\", STAKHAL_BUILD_HASH);"));

        // Verify generated header
        let header_path = temp_dir.join("Core/Inc/stakhal_build_info.h");
        assert!(header_path.is_file());

        // Test idempotency: calling again should succeed without duplicating lines
        let res2 = insert_traceability_into_source(&main_c_path, &temp_dir);
        assert!(res2.is_ok());

        let modified_again = fs::read_to_string(&main_c_path).unwrap();
        assert_eq!(modified_c, modified_again);

        // Verify counts of inserted lines
        let inc_count = modified_again
            .matches("#include \"stakhal_build_info.h\"")
            .count();
        let print_count = modified_again
            .matches("printf(\"STAKHAL_BUILD: %s\\r\\n\", STAKHAL_BUILD_HASH);")
            .count();
        assert_eq!(inc_count, 1);
        assert_eq!(print_count, 1);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_insert_traceability_missing_regions() {
        let temp_dir =
            std::env::temp_dir().join(format!("stakhal_test_missing_reg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(temp_dir.join("Core/Src")).unwrap();

        let main_c_path = temp_dir.join("Core/Src/main.c");
        // Missing "Includes" region
        let no_includes = r#"/* USER CODE BEGIN 2 */
printf("BOOT\r\n");
/* USER CODE END 2 */
"#;
        fs::write(&main_c_path, no_includes).unwrap();

        let res = insert_traceability_into_source(&main_c_path, &temp_dir);
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("Includes"));

        // Missing "2" region
        let no_post_init = r#"/* USER CODE BEGIN Includes */
#include <stdio.h>
/* USER CODE END Includes */
"#;
        fs::write(&main_c_path, no_post_init).unwrap();

        let res2 = insert_traceability_into_source(&main_c_path, &temp_dir);
        assert!(res2.is_err());
        assert!(res2.unwrap_err().contains("2"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_parse_build_banner_line() {
        assert_eq!(
            parse_build_banner_line("STAKHAL_BUILD: a41f5f7\r\n"),
            Some(("a41f5f7".to_string(), false))
        );
        assert_eq!(
            parse_build_banner_line("AA_BUILD: 2bb23940\r\n"),
            Some(("2bb23940".to_string(), false))
        );
        assert_eq!(
            parse_build_banner_line("AA_BUILD: 2bb23940-dirty\r\n"),
            Some(("2bb23940-dirty".to_string(), true))
        );
        assert_eq!(
            parse_build_banner_line("STAKHAL_BUILD: a41f5f7-dirty\r\n"),
            Some(("a41f5f7-dirty".to_string(), true))
        );
        assert_eq!(
            parse_build_banner_line("STAKHAL_BUILD: unknown\n"),
            Some(("unknown".to_string(), false))
        );
        assert_eq!(
            parse_build_banner_line("[BOOT] STAKHAL_BUILD: b65ad0d\r\n"),
            Some(("b65ad0d".to_string(), false))
        );
        assert_eq!(parse_build_banner_line("READY\r\nCAL REQUIRED\r\n"), None);
        assert_eq!(parse_build_banner_line("STAKHAL_BUILD: \r\n"), None);
        assert_eq!(parse_build_banner_line(""), None);

        let ext = parse_extended_build_banner("AA_BUILD: a41f5f7 branch=feat/uart5-pi-comm\r\n")
            .expect("extended banner parses");
        assert_eq!(ext.hash_token, "a41f5f7");
        assert_eq!(ext.clean_hash, "a41f5f7");
        assert!(!ext.is_dirty);
        assert_eq!(ext.branch.as_deref(), Some("feat/uart5-pi-comm"));
    }

    #[test]
    fn test_compare_serial_banner_to_git() {
        let ctx_main = stakhal_core::source::GitContext {
            repo_root: PathBuf::from("/tmp/repo"),
            branch: Some("main".to_string()),
            detached: false,
            short_hash: "a41f5f7".to_string(),
            full_hash: "a41f5f7011223344".to_string(),
            dirty: false,
            ahead: None,
            behind: None,
        };

        assert_eq!(
            compare_serial_banner_to_git(None, Some(&ctx_main), Some(&ctx_main)),
            SerialGitMatchStatus::NoBannerYet
        );

        let bare_banner = parse_extended_build_banner("AA_BUILD: a41f5f7\r\n").unwrap();
        assert_eq!(
            compare_serial_banner_to_git(Some(&bare_banner), Some(&ctx_main), Some(&ctx_main)),
            SerialGitMatchStatus::MatchesBuild {
                summary: "main @ a41f5f7".to_string(),
                is_dirty: false,
            }
        );

        let dirty_banner = parse_extended_build_banner("AA_BUILD: a41f5f7-dirty\r\n").unwrap();
        assert_eq!(
            compare_serial_banner_to_git(Some(&dirty_banner), Some(&ctx_main), Some(&ctx_main)),
            SerialGitMatchStatus::MatchesBuild {
                summary: "main @ a41f5f7".to_string(),
                is_dirty: true,
            }
        );

        let other_hash = parse_extended_build_banner("STAKHAL_BUILD: deadbee\r\n").unwrap();
        assert!(matches!(
            compare_serial_banner_to_git(Some(&other_hash), Some(&ctx_main), Some(&ctx_main)),
            SerialGitMatchStatus::Mismatch { .. }
        ));

        let wrong_branch =
            parse_extended_build_banner("AA_BUILD: a41f5f7 branch=feat/other\r\n").unwrap();
        assert!(matches!(
            compare_serial_banner_to_git(Some(&wrong_branch), Some(&ctx_main), Some(&ctx_main)),
            SerialGitMatchStatus::Mismatch { .. }
        ));

        // Release tag and git describe strings classify cleanly through BannerSpec
        let tmp = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let st = Command::new("git")
                .arg("-C")
                .arg(tmp.path())
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?}");
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "test@stakhal.invalid"]);
        run(&["config", "user.name", "StakHAL Test"]);
        fs::write(tmp.path().join("f.txt"), "one\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "v0.6.0"]);
        run(&["tag", "v0.6.0"]);
        let head1_out = Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let head1 = String::from_utf8_lossy(&head1_out.stdout)
            .trim()
            .to_string();
        let ctx_tag = stakhal_core::source::GitContext {
            repo_root: tmp.path().to_path_buf(),
            branch: Some("main".to_string()),
            detached: false,
            short_hash: head1[..7].to_string(),
            full_hash: head1.clone(),
            dirty: false,
            ahead: None,
            behind: None,
        };
        let release_banner = parse_extended_build_banner("AA_BUILD: v0.6.0\r\n").unwrap();
        assert_eq!(
            release_banner.kind,
            BannerKind::Release("v0.6.0".to_string())
        );
        assert_eq!(
            compare_serial_banner_to_git(Some(&release_banner), Some(&ctx_tag), Some(&ctx_tag)),
            SerialGitMatchStatus::MatchesBuild {
                summary: ctx_tag.format_summary(),
                is_dirty: false,
            }
        );

        // Next commit -> git describe `v0.6.0-1-g<hash>` matches new HEAD and mismatches old tag
        fs::write(tmp.path().join("f.txt"), "two\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "dev"]);
        let head2_out = Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let head2 = String::from_utf8_lossy(&head2_out.stdout)
            .trim()
            .to_string();
        let ctx_dev = stakhal_core::source::GitContext {
            repo_root: tmp.path().to_path_buf(),
            branch: Some("main".to_string()),
            detached: false,
            short_hash: head2[..7].to_string(),
            full_hash: head2.clone(),
            dirty: false,
            ahead: None,
            behind: None,
        };
        let describe_str = format!("v0.6.0-1-g{}", &head2[..7]);
        let describe_banner =
            parse_extended_build_banner(&format!("AA_BUILD: {describe_str}\r\n")).unwrap();
        assert_eq!(describe_banner.kind, BannerKind::Dev(describe_str.clone()));
        assert_eq!(
            compare_serial_banner_to_git(Some(&describe_banner), Some(&ctx_dev), Some(&ctx_dev)),
            SerialGitMatchStatus::MatchesBuild {
                summary: ctx_dev.format_summary(),
                is_dirty: false,
            }
        );
        assert!(matches!(
            compare_serial_banner_to_git(Some(&release_banner), Some(&ctx_dev), Some(&ctx_dev)),
            SerialGitMatchStatus::Mismatch { .. }
        ));

        // Custom BannerSpec prefix
        let custom_spec = BannerSpec::new(vec!["CUSTOM_BUILD:".to_string()], ".*", 3000);
        let custom_banner = parse_extended_build_banner_with_spec(
            "CUSTOM_BUILD: v0.6.0-dirty branch=main\r\n",
            Some(&custom_spec),
        )
        .unwrap();
        assert_eq!(custom_banner.kind, BannerKind::Dirty);
        assert!(custom_banner.is_dirty);
        assert_eq!(custom_banner.branch.as_deref(), Some("main"));
    }

    #[test]
    fn test_parse_state_transition_line_exact_matching() {
        let known = vec![
            "IDLE".to_string(),
            "CALIBRATING".to_string(),
            "HOLD".to_string(),
            "RETURNED".to_string(),
            "OPENING".to_string(),
            "CLOSING".to_string(),
            "FAULT".to_string(),
        ];

        // Exact matches with CRLF
        assert_eq!(
            parse_state_transition_line("HOLD\r\n", &known),
            Some("HOLD".to_string())
        );
        assert_eq!(
            parse_state_transition_line("RETURNED\r\n", &known),
            Some("RETURNED".to_string())
        );
        assert_eq!(
            parse_state_transition_line("OPENING\n", &known),
            Some("OPENING".to_string())
        );
        assert_eq!(
            parse_state_transition_line("  CLOSING  \r\n", &known),
            Some("CLOSING".to_string())
        );

        // Multi-line burst where one line is a state
        assert_eq!(
            parse_state_transition_line("REC OK\r\nZERO\r\nRETURNED\r\n", &known),
            Some("RETURNED".to_string())
        );

        // Rejection of substring-only matches
        assert_eq!(
            parse_state_transition_line("FAULT: motor jammed\r\n", &known),
            None
        );
        assert_eq!(parse_state_transition_line("CAL OK\r\n", &known), None);
        assert_eq!(parse_state_transition_line("Z1 HIT\r\n", &known), None);
        assert_eq!(
            parse_state_transition_line("READY\r\nCAL REQUIRED\r\n", &known),
            None
        );
        assert_eq!(parse_state_transition_line("GO\r\n", &known), None);
        assert_eq!(parse_state_transition_line("", &known), None);
    }

    #[test]
    fn test_compare_build_hash_to_head() {
        let temp_dir =
            std::env::temp_dir().join(format!("stakhal_test_cmp_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        // Non-git
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, "unknown"),
            TraceabilityStatus::Unknown
        );
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, "a1b2c3d-dirty"),
            TraceabilityStatus::Dirty {
                base_hash: "a1b2c3d".to_string()
            }
        );
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, "a1b2c3d"),
            TraceabilityStatus::Unknown
        );

        // Init git repo
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("init")
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("config")
            .arg("user.name")
            .arg("Test")
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("config")
            .arg("user.email")
            .arg("t@example.com")
            .output()
            .unwrap();

        // Commit 1
        let f1 = temp_dir.join("f1.txt");
        fs::write(&f1, "1").unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("add")
            .arg("f1.txt")
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("commit")
            .arg("-m")
            .arg("c1")
            .output()
            .unwrap();
        let c1_out = Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("rev-parse")
            .arg("--short")
            .arg("HEAD")
            .output()
            .unwrap();
        let c1 = String::from_utf8_lossy(&c1_out.stdout).trim().to_string();

        // Commit 2
        let f2 = temp_dir.join("f2.txt");
        fs::write(&f2, "2").unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("add")
            .arg("f2.txt")
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("commit")
            .arg("-m")
            .arg("c2")
            .output()
            .unwrap();
        let c2_out = Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("rev-parse")
            .arg("--short")
            .arg("HEAD")
            .output()
            .unwrap();
        let c2 = String::from_utf8_lossy(&c2_out.stdout).trim().to_string();

        // Commit 3 (HEAD)
        let f3 = temp_dir.join("f3.txt");
        fs::write(&f3, "3").unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("add")
            .arg("f3.txt")
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("commit")
            .arg("-m")
            .arg("c3")
            .output()
            .unwrap();
        let c3_out = Command::new("git")
            .arg("-C")
            .arg(&temp_dir)
            .arg("rev-parse")
            .arg("--short")
            .arg("HEAD")
            .output()
            .unwrap();
        let c3 = String::from_utf8_lossy(&c3_out.stdout).trim().to_string();

        // Compare HEAD (c3) -> 0 commits behind
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, &c3),
            TraceabilityStatus::MatchesWorkingTree { hash: c3.clone() }
        );

        // Compare c2 -> 1 commit behind
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, &c2),
            TraceabilityStatus::BehindWorkingTree {
                hash: c2.clone(),
                count: 1
            }
        );

        // Compare c1 -> 2 commits behind
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, &c1),
            TraceabilityStatus::BehindWorkingTree {
                hash: c1.clone(),
                count: 2
            }
        );

        // Dirty hash
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, &format!("{}-dirty", c3)),
            TraceabilityStatus::Dirty {
                base_hash: c3.clone()
            }
        );

        // Non-existent hash
        assert_eq!(
            compare_build_hash_to_head(&temp_dir, "0000000"),
            TraceabilityStatus::Diverged {
                hash: "0000000".to_string()
            }
        );

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_traceability_reads_fields_from_target_definition() {
        let temp_dir = std::env::temp_dir().join(format!(
            "stakhal_test_custom_target_trace_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(temp_dir.join("Core/Src")).unwrap();
        fs::create_dir_all(temp_dir.join("Core/Inc")).unwrap();
        fs::write(temp_dir.join(".gitignore"), "build/\n").unwrap();

        let mut custom_target = stakhal_core::target::TargetDefinition::legacy();
        custom_target.header_filename = "custom_build.h".to_string();
        custom_target.hash_macro = "CUSTOM_GIT_HASH".to_string();
        custom_target.printf_format = "CUSTOM_TAG: %s\\r\\n".to_string();
        custom_target.gitignore_entry = "Core/Inc/custom_build.h".to_string();

        let main_c_path = temp_dir.join("Core/Src/main.c");
        let initial_main_c = r#"/* USER CODE BEGIN Includes */
#include <stdio.h>
/* USER CODE END Includes */
int main(void)
{
  /* USER CODE BEGIN 2 */
  init();
  /* USER CODE END 2 */
}
"#;
        fs::write(&main_c_path, initial_main_c).unwrap();

        let preview = generate_traceability_diff_preview_for_target(&main_c_path, &custom_target);
        assert!(preview.contains("#include \"custom_build.h\""));
        assert!(preview.contains("printf(\"CUSTOM_TAG: %s\\r\\n\", CUSTOM_GIT_HASH);"));

        insert_traceability_into_source_for_target(&main_c_path, &temp_dir, &custom_target)
            .expect("custom target insertion should succeed");

        let updated_c = fs::read_to_string(&main_c_path).unwrap();
        assert!(updated_c.contains("#include \"custom_build.h\""));
        assert!(updated_c.contains("printf(\"CUSTOM_TAG: %s\\r\\n\", CUSTOM_GIT_HASH);"));
        assert!(temp_dir.join("Core/Inc/custom_build.h").is_file());

        let gitignore = fs::read_to_string(temp_dir.join(".gitignore")).unwrap();
        assert!(gitignore.contains("Core/Inc/custom_build.h"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_resolve_target_for_project_with_explicit_override() {
        let temp_dir = std::env::temp_dir().join("stakhal_test_explicit_target_override");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let overridden = resolve_target_for_project_with_override(&temp_dir, Some("AA_NS_STM"));
        assert_eq!(overridden.name, "AA_NS_STM");

        let overridden_stm32 =
            resolve_target_for_project_with_override(&temp_dir, Some("AA_NS_STM32"));
        assert_eq!(overridden_stm32.name, "AA_NS_STM32");

        let default_target = resolve_target_for_project_with_override(&temp_dir, None);
        assert_eq!(
            default_target.name,
            stakhal_core::target::TargetDefinition::legacy().name
        );

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
