pub mod console_uart;
pub mod git_info;
pub mod marker_scan;
pub mod pin_modules;
pub mod pv_extract;
pub mod render_model;
pub mod usage_finder;
pub mod writeback;

pub use console_uart::{detect_console_uart, extract_project_command_names, ConsoleUartInfo};
pub use git_info::{
    derive_short_hash, list_local_branches, parse_ahead_behind, parse_branch_name,
    parse_hash_output, parse_local_branches, parse_porcelain_dirty,
    parse_porcelain_dirty_excluding, read_git_context, read_git_context_excluding, GitContext,
};
pub use marker_scan::{
    find_loop_body_gap, is_byte_in_user_region, scan_file, scan_source, ScanError, UserRegion,
};
pub use pin_modules::{discover_module_files, is_infra_file, scan_pin_modules};
pub use pv_extract::{extract_pv_declarations, PvDeclaration, PvExtractError};
pub use render_model::{build_source_render_model, LineTier, RenderedLine};
pub use usage_finder::{find_variable_usages, UsageSite};
pub use writeback::{write_region, write_regions, WritebackError};
