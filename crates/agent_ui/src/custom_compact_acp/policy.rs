use std::path::{Path, PathBuf};

use acp_thread::{ToolCall, ToolCallContent};
use agent_client_protocol::v2::schema as acp_v2;
use agent_settings::AgentSettings;
use gpui::App;

const MAX_COMPACT_HEADER_CHARS: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolCategory {
    Edit,
    Command,
    Read,
    Search,
    Fetch,
    Other,
}

impl ToolCategory {
    pub fn count_label(self, count: usize) -> String {
        let noun = match (self, count == 1) {
            (Self::Edit, true) => "edit",
            (Self::Edit, false) => "edits",
            (Self::Command, true) => "command",
            (Self::Command, false) => "commands",
            (Self::Read, true) => "read",
            (Self::Read, false) => "reads",
            (Self::Search, true) => "search",
            (Self::Search, false) => "searches",
            (Self::Fetch, true) => "fetch",
            (Self::Fetch, false) => "fetches",
            (Self::Other, true) => "tool",
            (Self::Other, false) => "tools",
        };
        format!("{count} {noun}")
    }
}

pub fn initial_expanded_state(settings: &AgentSettings, default_expanded: bool) -> bool {
    initial_expanded_state_for_flag(settings.compact_acp_steps, default_expanded)
}

fn initial_expanded_state_for_flag(compact_acp_steps: bool, default_expanded: bool) -> bool {
    if compact_acp_steps {
        false
    } else {
        default_expanded
    }
}

pub fn classify_tool_call(tool_call: &ToolCall, cx: &App) -> ToolCategory {
    let has_terminal = tool_call.terminals().next().is_some();
    let has_diff = tool_call.diffs().next().is_some()
        || tool_call
            .content()
            .iter()
            .any(|content| matches!(content, ToolCallContent::DiffPatch { .. }));
    let tool_name = tool_call.tool_name.as_deref().or(tool_call.name.as_deref());
    let label_source = tool_call.label.read(cx).source();

    classify_tool(
        Some(tool_call.kind()),
        has_terminal,
        has_diff,
        tool_name,
        Some(label_source.as_ref()),
    )
}

pub fn classify_tool(
    kind: Option<&acp_v2::ToolKind>,
    has_terminal: bool,
    has_diff: bool,
    tool_name: Option<&str>,
    label_text: Option<&str>,
) -> ToolCategory {
    if has_terminal || matches!(kind, Some(acp_v2::ToolKind::Execute)) {
        return ToolCategory::Command;
    }
    if has_diff
        || matches!(
            kind,
            Some(acp_v2::ToolKind::Edit | acp_v2::ToolKind::Delete | acp_v2::ToolKind::Move)
        )
    {
        return ToolCategory::Edit;
    }
    match kind {
        Some(acp_v2::ToolKind::Read) => return ToolCategory::Read,
        Some(acp_v2::ToolKind::Search) => return ToolCategory::Search,
        Some(acp_v2::ToolKind::Fetch) => return ToolCategory::Fetch,
        _ => {}
    }

    let combined_lower = tool_name
        .or(label_text)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if combined_lower.contains("edit")
        || combined_lower.contains("create_file")
        || combined_lower.contains("write_file")
        || combined_lower.contains("delete_file")
        || combined_lower.contains("patch")
        || combined_lower.contains("replace")
    {
        ToolCategory::Edit
    } else if combined_lower.contains("command")
        || combined_lower.contains("terminal")
        || combined_lower.contains("shell")
        || combined_lower.contains("bash")
        || combined_lower.contains("exec")
    {
        ToolCategory::Command
    } else if combined_lower.contains("view_file")
        || combined_lower.contains("read_file")
        || combined_lower.contains("list_dir")
        || combined_lower.contains("read_")
    {
        ToolCategory::Read
    } else if combined_lower.contains("search")
        || combined_lower.contains("grep")
        || combined_lower.contains("find_by_name")
        || combined_lower.contains("glob")
    {
        ToolCategory::Search
    } else if combined_lower.contains("fetch")
        || combined_lower.contains("url")
        || combined_lower.contains("browser")
    {
        ToolCategory::Fetch
    } else {
        ToolCategory::Other
    }
}

pub fn compact_tool_header(tool_name: &str, raw_input: Option<&str>) -> String {
    let cleaned_name = collapse_to_single_line(tool_name);
    let Some(raw) = raw_input else {
        return if cleaned_name.is_empty() {
            "Tool call".to_string()
        } else {
            truncate_word_boundary(&cleaned_name, MAX_COMPACT_HEADER_CHARS)
        };
    };

    if let Ok(json_value) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(human_summary) = extract_human_summary_from_json(&json_value) {
            return truncate_word_boundary(&human_summary, MAX_COMPACT_HEADER_CHARS);
        }
        if let Some(summary) = extract_summary_from_json(&json_value) {
            return format_tool_and_detail(&cleaned_name, &summary);
        }
    }

    let cleaned_input = collapse_to_single_line(raw);
    if cleaned_input.is_empty() {
        return truncate_word_boundary(&cleaned_name, MAX_COMPACT_HEADER_CHARS);
    }

    format_tool_and_detail(&cleaned_name, &cleaned_input)
}

pub fn compact_tool_header_for_call(
    tool_call: &ToolCall,
    workspace_roots: &[PathBuf],
    cx: &App,
) -> String {
    if let Some(raw_input) = tool_call.raw_input.as_ref()
        && let Some(human_summary) = extract_human_summary_from_json(raw_input)
    {
        return truncate_word_boundary(&human_summary, MAX_COMPACT_HEADER_CHARS);
    }

    let label_source = tool_call.label.read(cx).source().to_string();
    let cleaned_label = collapse_to_single_line(&label_source);
    let tool_name = tool_call
        .tool_name
        .as_deref()
        .or(tool_call.name.as_deref())
        .unwrap_or("");
    let location_display = tool_call
        .locations
        .first()
        .map(|location| compact_path_display(&location.path));

    if !cleaned_label.is_empty() && !looks_like_raw_json(&cleaned_label) {
        if matches!(tool_call.kind(), acp_v2::ToolKind::Execute) {
            return clean_command_preview(&label_source, workspace_roots);
        }
        if let Some(ref path_label) = location_display {
            if cleaned_label.eq_ignore_ascii_case(tool_name) {
                return format_tool_and_detail(tool_name, path_label);
            }
        }
        return truncate_word_boundary(&cleaned_label, MAX_COMPACT_HEADER_CHARS);
    }

    if let Some(ref path_label) = location_display {
        return format_tool_and_detail(tool_name, path_label);
    }

    if let Some(raw_input) = tool_call.raw_input.as_ref() {
        if matches!(tool_call.kind(), acp_v2::ToolKind::Execute)
            && let Some(command) = extract_command_from_json(raw_input)
        {
            return clean_command_preview(&command, workspace_roots);
        }
        if let Some(summary) = extract_summary_from_json(raw_input) {
            return format_tool_and_detail(tool_name, &summary);
        }
        let serialized = raw_input.to_string();
        return compact_tool_header(tool_name, Some(&serialized));
    }

    compact_tool_header(tool_name, None)
}

pub fn clean_command_preview(command: &str, workspace_roots: &[PathBuf]) -> String {
    let unfenced = strip_outer_inline_code(strip_code_fences(command));
    let mut non_empty_lines = unfenced
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());

    let Some(first_line) = non_empty_lines.next() else {
        return String::new();
    };
    let has_more_lines = non_empty_lines.next().is_some();

    let stripped = strip_leading_env_assignments(strip_leading_cd_prefixes(first_line));
    let normalized = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let relativized = relativize_workspace_paths(&normalized, workspace_roots);

    let with_multiline_indicator = if has_more_lines && !relativized.ends_with('…') {
        format!("{relativized} …")
    } else {
        relativized
    };

    truncate_word_boundary(&with_multiline_indicator, MAX_COMPACT_HEADER_CHARS)
}

pub fn can_expand_compact_tool(tool_call: &ToolCall, cx: &App) -> bool {
    if !tool_call.content().is_empty() || tool_call.raw_input.is_some() {
        return true;
    }

    let label_source = tool_call.label.read(cx).source();
    label_source.contains('\n') || label_source.chars().count() > MAX_COMPACT_HEADER_CHARS
}

pub fn needs_compact_collapse_bar(tool_call: &ToolCall, cx: &App) -> bool {
    let is_execute_without_terminal = matches!(tool_call.kind(), acp_v2::ToolKind::Execute)
        && tool_call.terminals().next().is_none();
    let has_no_standard_collapsible_body =
        tool_call.content().is_empty() && tool_call.raw_input.is_none();
    let label_is_multiline = tool_call.label.read(cx).source().contains('\n');

    is_execute_without_terminal || (has_no_standard_collapsible_body && label_is_multiline)
}

fn format_tool_and_detail(tool_name: &str, detail: &str) -> String {
    let detail = collapse_to_single_line(detail);
    let combined = if tool_name.is_empty() {
        detail
    } else if detail.is_empty() || detail.eq_ignore_ascii_case(tool_name) {
        tool_name.to_string()
    } else {
        format!("{tool_name}: {detail}")
    };
    truncate_word_boundary(&combined, MAX_COMPACT_HEADER_CHARS)
}

fn looks_like_raw_json(text: &str) -> bool {
    let trimmed = text.trim();
    (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

fn extract_human_summary_from_json(value: &serde_json::Value) -> Option<String> {
    let object = value.as_object()?;
    for summary_key in ["toolSummary", "summary", "description"] {
        if let Some(text) = object.get(summary_key).and_then(|value| value.as_str()) {
            let line = collapse_to_single_line(text);
            if !line.is_empty() {
                return Some(line);
            }
        }
    }
    None
}

fn extract_command_from_json(value: &serde_json::Value) -> Option<String> {
    let object = value.as_object()?;
    for command_key in ["CommandLine", "command", "cmd"] {
        if let Some(text) = object.get(command_key).and_then(|value| value.as_str()) {
            if !text.trim().is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn extract_summary_from_json(value: &serde_json::Value) -> Option<String> {
    if let Some(human_summary) = extract_human_summary_from_json(value) {
        return Some(human_summary);
    }

    let object = value.as_object()?;
    for path_key in [
        "target_file",
        "absolute_path",
        "file_path",
        "path",
        "TargetFile",
        "AbsolutePath",
    ] {
        if let Some(path_str) = object.get(path_key).and_then(|value| value.as_str()) {
            let display = compact_path_display(Path::new(path_str));
            if !display.is_empty() {
                return Some(display);
            }
        }
    }
    for command_key in [
        "CommandLine",
        "command",
        "cmd",
        "query",
        "Query",
        "url",
        "Url",
    ] {
        if let Some(text) = object.get(command_key).and_then(|value| value.as_str()) {
            let line = collapse_to_single_line(text);
            if !line.is_empty() {
                return Some(line);
            }
        }
    }
    None
}

fn strip_leading_cd_prefixes(mut command: &str) -> &str {
    loop {
        let trimmed = command.trim_start();
        let Some(after_cd) = trimmed.strip_prefix("cd ") else {
            break;
        };
        let after_cd = after_cd.trim_start();
        let (_, remainder) = split_first_shell_token(after_cd, true);
        if let Some(after_and) = remainder.strip_prefix("&&") {
            let next = after_and.trim_start();
            if !next.is_empty() {
                command = next;
                continue;
            }
        }
        break;
    }
    command
}

fn strip_leading_env_assignments(mut command: &str) -> &str {
    loop {
        let trimmed = command.trim_start();
        let (token, remainder) = split_first_shell_token(trimmed, false);
        if remainder.is_empty() || !is_env_assignment_token(token) {
            break;
        }
        command = remainder;
    }
    command
}

fn split_first_shell_token(input: &str, stop_at_and_operator: bool) -> (&str, &str) {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut end_index = input.len();

    for (byte_index, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active_quote) = quote {
            if character == '\\' && active_quote == '"' {
                escaped = true;
            } else if character == active_quote {
                quote = None;
            }
            continue;
        }

        match character {
            '\\' => escaped = true,
            '\'' | '"' => quote = Some(character),
            ch if ch.is_whitespace() => {
                end_index = byte_index;
                break;
            }
            '&' if stop_at_and_operator
                && input
                    .get(byte_index..)
                    .is_some_and(|tail| tail.starts_with("&&")) =>
            {
                end_index = byte_index;
                break;
            }
            _ => {}
        }
    }

    let token = &input[..end_index];
    let remainder = input[end_index..].trim_start();
    (token, remainder)
}

fn is_env_assignment_token(token: &str) -> bool {
    let Some((name, _value)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn relativize_workspace_paths(text: &str, workspace_roots: &[PathBuf]) -> String {
    let mut normalized_roots: Vec<String> = workspace_roots
        .iter()
        .filter_map(|root| {
            let root_str = root.to_str()?;
            let trimmed = root_str.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect();
    normalized_roots.sort_by(|left, right| right.len().cmp(&left.len()));
    normalized_roots.dedup();

    let mut result = text.to_string();
    for root in &normalized_roots {
        let mut rewritten = String::with_capacity(result.len());
        let mut search_from = 0;

        while let Some(relative_pos) = result
            .get(search_from..)
            .and_then(|tail| tail.find(root.as_str()))
        {
            let match_start = search_from + relative_pos;
            let match_end = match_start + root.len();
            let valid_before = match_start == 0
                || result[..match_start].chars().next_back().is_some_and(|ch| {
                    matches!(ch, ' ' | '\t' | '\'' | '"' | '=' | ':' | '(' | ',' | ';')
                });
            let after = result.get(match_end..).unwrap_or("");

            if valid_before && (after.starts_with('/') || after.starts_with('\\')) {
                rewritten.push_str(&result[search_from..match_start]);
                search_from = match_end + 1;
            } else if valid_before
                && after
                    .chars()
                    .next()
                    .is_none_or(|ch| matches!(ch, ' ' | '\t' | '\'' | '"' | ')' | ',' | ';'))
            {
                rewritten.push_str(&result[search_from..match_start]);
                rewritten.push('.');
                search_from = match_end;
            } else {
                rewritten.push_str(&result[search_from..match_end]);
                search_from = match_end;
            }
        }

        rewritten.push_str(&result[search_from..]);
        result = rewritten;
    }

    result
}

fn compact_path_display(path: &Path) -> String {
    let file_name = path.file_name().and_then(|name| name.to_str());
    let parent_name = path
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str());
    match (parent_name, file_name) {
        (Some(parent), Some(file)) => format!("{parent}/{file}"),
        (None, Some(file)) => file.to_string(),
        _ => path.display().to_string(),
    }
}

fn collapse_to_single_line(raw: &str) -> String {
    let unfenced = strip_code_fences(raw);
    let mut non_empty_lines = unfenced
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());

    let Some(first_line) = non_empty_lines.next() else {
        return String::new();
    };
    let has_more_lines = non_empty_lines.next().is_some();

    let collapsed = first_line.split_whitespace().collect::<Vec<_>>().join(" ");

    if has_more_lines && !collapsed.ends_with('…') {
        format!("{collapsed} …")
    } else {
        collapsed
    }
}

fn strip_code_fences(text: &str) -> &str {
    let trimmed = text.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let body = match after_open.find('\n') {
            Some(newline_index) => &after_open[newline_index + 1..],
            None => after_open,
        };
        body.strip_suffix("```").unwrap_or(body).trim()
    } else {
        trimmed
    }
}

fn strip_outer_inline_code(text: &str) -> &str {
    let trimmed = text.trim();
    if let Some(inner) = trimmed
        .strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
        && !inner.contains('`')
    {
        inner.trim()
    } else {
        trimmed
    }
}

fn truncate_word_boundary(text: &str, max_chars: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return text.to_string();
    }
    let budget = max_chars.saturating_sub(1);
    let cutoff_byte = text
        .char_indices()
        .nth(budget)
        .map(|(byte_index, _)| byte_index)
        .unwrap_or(text.len());
    let prefix = &text[..cutoff_byte];
    let next_char_is_whitespace = text[cutoff_byte..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace);

    let truncated = if next_char_is_whitespace {
        prefix.trim_end()
    } else if let Some(last_whitespace) = prefix.rfind(char::is_whitespace)
        && prefix[..last_whitespace].chars().count() >= budget / 2
    {
        prefix[..last_whitespace].trim_end()
    } else {
        prefix.trim_end()
    };

    format!("{truncated}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_expanded_state_collapses_when_compact_enabled() {
        assert!(!initial_expanded_state_for_flag(true, true));
        assert!(!initial_expanded_state_for_flag(true, false));
        assert!(initial_expanded_state_for_flag(false, true));
        assert!(!initial_expanded_state_for_flag(false, false));
    }

    #[test]
    fn compact_tool_header_strips_fences_and_multiline_command() {
        let header = compact_tool_header(
            "Run Command",
            Some("```bash\ncargo test -p agent_ui\necho done\n```"),
        );
        assert_eq!(header, "Run Command: cargo test -p agent_ui …");
    }

    #[test]
    fn compact_tool_header_summarizes_json_file_payload() {
        let payload = r#"{"target_file":"/Users/dev/project/src/main.rs","code_content":"fn main() {\n    println!(\"hello\");\n}"}"#;
        let header = compact_tool_header("client_create_file", Some(payload));
        assert_eq!(header, "client_create_file: src/main.rs");
    }

    #[test]
    fn compact_tool_header_prefers_tool_summary_and_description_over_raw_command() {
        let with_tool_summary = r#"{"toolSummary":"Build Zed release binary","CommandLine":"CARGO_INCREMENTAL=0 cargo build --release"}"#;
        assert_eq!(
            compact_tool_header("run_command", Some(with_tool_summary)),
            "Build Zed release binary"
        );

        let with_description =
            r#"{"description":"Run agent_ui unit tests","command":"cargo test -p agent_ui"}"#;
        assert_eq!(
            compact_tool_header("run_command", Some(with_description)),
            "Run agent_ui unit tests"
        );

        let with_summary = r#"{"summary":"Check git status","cmd":"git status"}"#;
        assert_eq!(
            compact_tool_header("run_command", Some(with_summary)),
            "Check git status"
        );
    }

    #[test]
    fn clean_command_preview_strips_cd_env_vars_and_workspace_prefixes() {
        let roots = vec![PathBuf::from("/Users/lukas/Documents/zed")];

        assert_eq!(
            clean_command_preview(
                "cd /Users/lukas/Documents/zed && CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release",
                &roots,
            ),
            "cargo build --release"
        );

        assert_eq!(
            clean_command_preview(
                "cd \"/Users/lukas/Documents/zed\" && RUST_LOG=\"info, zed=debug\" /Users/lukas/Documents/zed/target/release/zed --foreground",
                &roots,
            ),
            "target/release/zed --foreground"
        );

        assert_eq!(
            clean_command_preview("git -C /Users/lukas/Documents/zed status", &roots,),
            "git -C . status"
        );

        assert_eq!(
            clean_command_preview(
                "ls /Users/lukas/Documents/zed-other/target/release/zed",
                &roots,
            ),
            "ls /Users/lukas/Documents/zed-other/target/release/zed"
        );
    }

    #[test]
    fn clean_command_preview_truncates_at_word_boundary() {
        let command = "cargo build --release --package agent_ui --features very-long-feature-name --target aarch64-apple-darwin --locked";
        let preview = clean_command_preview(command, &[]);
        assert!(preview.chars().count() <= MAX_COMPACT_HEADER_CHARS);
        assert!(preview.ends_with('…'));
        assert!(
            !preview.contains("--loc"),
            "expected truncation before --locked flag, got: {preview}"
        );
    }

    #[test]
    fn compact_tool_header_truncates_long_single_line() {
        let long_cmd = "a".repeat(200);
        let header = compact_tool_header("run_command", Some(&long_cmd));
        assert!(header.chars().count() <= MAX_COMPACT_HEADER_CHARS);
        assert!(header.ends_with('…'));
    }

    #[test]
    fn classify_tool_handles_kind_and_name_fallbacks() {
        assert_eq!(
            classify_tool(Some(&acp_v2::ToolKind::Execute), false, false, None, None),
            ToolCategory::Command
        );
        assert_eq!(
            classify_tool(
                Some(&acp_v2::ToolKind::Other),
                false,
                false,
                Some("client_create_file"),
                None
            ),
            ToolCategory::Edit
        );
        assert_eq!(
            classify_tool(
                Some(&acp_v2::ToolKind::Other),
                false,
                false,
                Some("client_edit_file"),
                None
            ),
            ToolCategory::Edit
        );
        assert_eq!(
            classify_tool(
                Some(&acp_v2::ToolKind::Other),
                false,
                false,
                Some("client_view_file"),
                None
            ),
            ToolCategory::Read
        );
        assert_eq!(
            classify_tool(
                Some(&acp_v2::ToolKind::Other),
                false,
                false,
                Some("run_command"),
                None
            ),
            ToolCategory::Command
        );
    }
}
