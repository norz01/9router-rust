//! Token saver: context compaction, dedup, prompts/RTK engine, caveman,
//! injection, preserve, rea-allow, read-numbered filters.
//! Port of `internal/tokensaver/`.
#![allow(
    dead_code,
    non_upper_case_globals,
    clippy::manual_div_ceil,
    clippy::manual_ignore_case_cmp,
    clippy::manual_contains,
    clippy::unnecessary_map_or,
    clippy::collapsible_if,
    clippy::wildcard_in_or_patterns,
    clippy::question_mark,
    clippy::needless_return,
    clippy::needless_borrows_for_generic_args,
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    clippy::ptr_arg,
    clippy::redundant_clone,
    clippy::clone_on_ref_ptr,
    clippy::map_clone,
    clippy::option_map_unit_fn,
    clippy::result_map_unit_fn,
    clippy::unnecessary_wraps,
    clippy::new_without_default,
    clippy::default_trait_access,
    clippy::match_like_matches_macro,
    clippy::if_same_then_else,
    clippy::collapsible_else_if,
    clippy::manual_inspect,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    clippy::range_plus_one,
    clippy::default_constructed_unit_structs,
    clippy::double_parens,
    clippy::erasing_op,
    clippy::expl_impl_clone_on_copy,
    clippy::manual_filter_map,
    clippy::manual_find_map,
    clippy::identity_op,
    clippy::let_and_return,
    let_underscore_drop,
    clippy::manual_strip,
    clippy::match_same_arms,
    clippy::needless_bool,
    clippy::needless_continue,
    clippy::needless_for_each,
    clippy::needless_pass_by_ref_mut,
    clippy::option_if_let_else,
    clippy::redundant_closure_for_method_calls,
    clippy::single_match_else,
    clippy::str_to_string,
    clippy::implicit_clone,
    clippy::trivially_copy_pass_by_ref,
    clippy::type_complexity,
    clippy::uninlined_format_args,
    clippy::unused_self,
    clippy::useless_conversion,
    clippy::useless_format,
    clippy::while_let_on_iterator,
    clippy::wildcard_enum_match_arm
)]

pub mod base64_blob;
pub mod build_cpp;
pub mod build_go;
pub mod build_ninja;
pub mod caveman;
pub mod compact;
pub mod compress;
pub mod config;
pub mod dedup;
pub mod devserver_requests;
pub mod filters;
pub mod git_diff_lockfile;
pub mod hexdump;
pub mod injection;
pub mod npm_ls;
pub mod preserve;
pub mod prompts;
pub mod prompts_custom;
pub mod prompts_presets;
pub mod rea_allow;
pub mod read_numbered;
pub mod rtk;
pub mod rtk_category_stats;
pub mod safecleanup;
pub mod test_coverage;

pub use base64_blob::collapse_base64_blobs;
pub use build_cpp::compress_go_cpp_output;
pub use build_go::compress_go_build_output;
pub use build_ninja::compress_ninja_output;
pub use caveman::{get_caveman_prompt_with_lang, should_bypass_caveman};
pub use compact::{compact_context_by_budget, estimate_tokens};
pub use compress::{
    build_tool_call_map, command_from_tool_args, compress_messages, compress_messages_with_config,
    compress_text, compress_tool_text, compress_tool_text_detailed, is_error_tool_result,
    is_protected_tool,
};
pub use config::{
    RTKConfig, build_lane_min_save_pct, default_rtk_config, devserver_collapse_run_min,
    devserver_min_stream_lines, filter_enabled_by_id, is_cat_enabled, resolve_limits,
};
pub use dedup::dedup_tool_outputs;
pub use devserver_requests::collapse_devserver_requests;
pub use filters::{
    apply_rtk_filter, command_gated_filter, get_filter_catalog, is_filter_enabled, load_filters,
    match_filter, normalize_command, re_ansi_pub as re_ansi, re_severity,
};
pub use git_diff_lockfile::collapse_git_diff_lockfile;
pub use hexdump::collapse_hexdump_rows;
pub use injection::detect_injection;
pub use npm_ls::collapse_npm_ls;
pub use preserve::{max_preserved_diagnostic_lines, split_for_truncation};
pub use prompts::{caveman_full, inject_system_prompt, inject_system_prompt_claude, ponytail_full};
pub use prompts_custom::{inject_prefix_system_prompt, inject_suffix_system_prompt};
pub use prompts_presets::inject_prompt_pairs;
pub use rea_allow::{apply_rea_allow, strip_system_prompt_segments};
pub use read_numbered::{ReadNumberedMinLines, compress_protected_text, is_line_numbered_dump};
pub use rtk::{
    compress_build_output, compress_container_output, compress_git_status, compress_package_output,
    compress_test_output, compress_text_with_config, deduplicate_lines, detect_category,
    is_git_diff, is_git_log, is_grep_output, is_tree_output, normalize_tool_result,
    smart_truncate_lines,
};
pub use rtk_category_stats::RTKCategoryCounts;
pub use safecleanup::apply_safe_cleanup;
pub use test_coverage::compress_coverage_tables;

#[macro_export]
macro_rules! lazy_re {
    ($($name:ident: &str = $pat:expr),* $(,)?) => {
        $(
            fn $name() -> &'static regex::Regex {
                static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
                RE.get_or_init(|| regex::Regex::new($pat).expect(concat!("regex ", stringify!($name))))
            }
        )*
    };
}

#[cfg(test)]
mod tests;
