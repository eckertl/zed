use acp_thread::{
    AcpThread, AgentThreadEntry, AssistantMessageChunk, ThreadStatus, ToolCall, ToolCallContent,
    ToolCallStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use collections::HashSet;
use gpui::{App, SharedString};

use super::policy::{ToolCategory, classify_tool_call};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GroupKey(pub SharedString);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolCategoryCounts {
    pub edits: usize,
    pub commands: usize,
    pub reads: usize,
    pub searches: usize,
    pub fetches: usize,
    pub other: usize,
}

impl ToolCategoryCounts {
    pub fn record(&mut self, category: ToolCategory) {
        match category {
            ToolCategory::Edit => self.edits += 1,
            ToolCategory::Command => self.commands += 1,
            ToolCategory::Read => self.reads += 1,
            ToolCategory::Search => self.searches += 1,
            ToolCategory::Fetch => self.fetches += 1,
            ToolCategory::Other => self.other += 1,
        }
    }

    pub fn format_breakdown(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.edits > 0 {
            parts.push(ToolCategory::Edit.count_label(self.edits));
        }
        if self.commands > 0 {
            parts.push(ToolCategory::Command.count_label(self.commands));
        }
        if self.reads > 0 {
            parts.push(ToolCategory::Read.count_label(self.reads));
        }
        if self.searches > 0 {
            parts.push(ToolCategory::Search.count_label(self.searches));
        }
        if self.fetches > 0 {
            parts.push(ToolCategory::Fetch.count_label(self.fetches));
        }
        if self.other > 0 && !parts.is_empty() {
            parts.push(ToolCategory::Other.count_label(self.other));
        }

        if parts.is_empty() {
            None
        } else {
            Some(parts.join(", "))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolGroupRun {
    pub key: GroupKey,
    pub start_index: usize,
    pub end_index: usize,
    pub entry_indices: Vec<usize>,
    pub tool_count: usize,
    pub thought_count: usize,
    pub failed_count: usize,
    pub category_counts: ToolCategoryCounts,
}

impl ToolGroupRun {
    pub fn step_count_label(&self) -> String {
        if self.tool_count == 1 {
            "1 step".to_string()
        } else {
            format!("{} steps", self.tool_count)
        }
    }

    #[cfg(test)]
    pub fn summary_text(&self) -> String {
        let count_label = self.step_count_label();
        match self.category_counts.format_breakdown() {
            Some(breakdown) => format!("{count_label} ({breakdown})"),
            None => count_label,
        }
    }

    pub fn contains_index(&self, index: usize) -> bool {
        index >= self.start_index && index <= self.end_index
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayItem<T> {
    Single(T),
    ToolGroup(ToolGroupRun),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryClassification {
    CompletedTool {
        id: SharedString,
        category: ToolCategory,
        failed: bool,
    },
    CompletedThought,
    Invisible,
    Ungroupable,
}

pub fn group_entries(
    thread: &AcpThread,
    compact_acp_steps: bool,
    cx: &App,
) -> Vec<DisplayItem<usize>> {
    let entry_count = thread.entries().len();
    if !compact_acp_steps {
        return (0..entry_count).map(DisplayItem::Single).collect();
    }

    let classifications = classify_thread_entries(thread, cx);
    group_classified_entries(&classifications, true)
}

pub fn classify_thread_entries(thread: &AcpThread, cx: &App) -> Vec<EntryClassification> {
    let mut pending_permission_tool_ids: HashSet<acp_v2::ToolCallId> = HashSet::default();
    for request in thread.pending_permission_requests() {
        if let Some(tool_call_id) = request.legacy_tool_call_id() {
            pending_permission_tool_ids.insert(tool_call_id.clone());
        } else if let Some(generic) = request.generic_request()
            && let Some(acp_v2::RequestPermissionSubject::ToolCall(subject)) =
                generic.subject.as_ref()
        {
            pending_permission_tool_ids.insert(subject.tool_call.tool_call_id.clone());
        }
    }

    let is_generating = matches!(thread.status(), ThreadStatus::Generating);
    let entries = thread.entries();
    let last_index = entries.len().saturating_sub(1);

    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            classify_entry(
                entry,
                index == last_index && is_generating,
                &pending_permission_tool_ids,
                cx,
            )
        })
        .collect()
}

pub fn is_completed_groupable_tool(
    tool_call: &ToolCall,
    pending_permission_tool_ids: &HashSet<acp_v2::ToolCallId>,
    cx: &App,
) -> bool {
    if matches!(
        tool_call.status(),
        ToolCallStatus::Pending
            | ToolCallStatus::WaitingForConfirmation
            | ToolCallStatus::InProgress
            | ToolCallStatus::Paused
    ) || tool_call.authorization_id().is_some()
        || pending_permission_tool_ids.contains(&tool_call.id)
    {
        return false;
    }

    if matches!(tool_call.status(), ToolCallStatus::Canceled)
        && !tool_call_has_visible_content(tool_call, cx)
    {
        return false;
    }

    true
}

fn classify_entry(
    entry: &AgentThreadEntry,
    is_streaming_tail: bool,
    pending_permission_tool_ids: &HashSet<acp_v2::ToolCallId>,
    cx: &App,
) -> EntryClassification {
    match entry {
        AgentThreadEntry::ToolCall(tool_call) => {
            if matches!(
                tool_call.status(),
                ToolCallStatus::Pending
                    | ToolCallStatus::WaitingForConfirmation
                    | ToolCallStatus::InProgress
                    | ToolCallStatus::Paused
            ) || tool_call.authorization_id().is_some()
                || pending_permission_tool_ids.contains(&tool_call.id)
            {
                return EntryClassification::Ungroupable;
            }

            if matches!(tool_call.status(), ToolCallStatus::Canceled)
                && !tool_call_has_visible_content(tool_call, cx)
            {
                return EntryClassification::Invisible;
            }

            let failed = matches!(
                tool_call.status(),
                ToolCallStatus::Failed | ToolCallStatus::Rejected | ToolCallStatus::Canceled
            );

            EntryClassification::CompletedTool {
                id: SharedString::from(tool_call.id.0.clone()),
                category: classify_tool_call(tool_call, cx),
                failed,
            }
        }
        AgentThreadEntry::AssistantMessage(message) => {
            if message.is_subagent_output || message.indented {
                return EntryClassification::Ungroupable;
            }

            let mut has_visible_message = false;
            let mut has_visible_thought = false;
            for chunk in &message.chunks {
                match chunk {
                    AssistantMessageChunk::Message { block, .. } => {
                        if block.visible_content(cx) {
                            has_visible_message = true;
                        }
                    }
                    AssistantMessageChunk::Thought { block, .. } => {
                        if block.visible_content(cx) {
                            has_visible_thought = true;
                        }
                    }
                }
            }

            if has_visible_message {
                EntryClassification::Ungroupable
            } else if has_visible_thought {
                if is_streaming_tail {
                    EntryClassification::Ungroupable
                } else {
                    EntryClassification::CompletedThought
                }
            } else {
                EntryClassification::Invisible
            }
        }
        AgentThreadEntry::UserMessage(message) => {
            if message.content.source_blocks().is_empty() {
                EntryClassification::Invisible
            } else {
                EntryClassification::Ungroupable
            }
        }
        AgentThreadEntry::Elicitation(_)
        | AgentThreadEntry::ContextCompaction(_)
        | AgentThreadEntry::SessionMessage(_) => EntryClassification::Ungroupable,
    }
}

fn tool_call_has_visible_content(tool_call: &ToolCall, cx: &App) -> bool {
    tool_call.content().iter().any(|content| match content {
        ToolCallContent::ContentBlock { block, .. } => block.visible_content(cx),
        ToolCallContent::Diff(_)
        | ToolCallContent::LegacyDiff { .. }
        | ToolCallContent::Terminal { .. }
        | ToolCallContent::SessionReference(_) => true,
        ToolCallContent::DiffPatch { render, .. } => {
            !render.files.is_empty()
                || render
                    .fallback
                    .as_ref()
                    .is_some_and(|markdown| !markdown.read(cx).source().is_empty())
        }
        ToolCallContent::Text { markdown, .. } | ToolCallContent::Other { markdown, .. } => {
            !markdown.read(cx).source().is_empty()
        }
    })
}

pub fn group_classified_entries(
    classifications: &[EntryClassification],
    compact_acp_steps: bool,
) -> Vec<DisplayItem<usize>> {
    if !compact_acp_steps {
        return (0..classifications.len())
            .map(DisplayItem::Single)
            .collect();
    }

    let mut result = Vec::with_capacity(classifications.len());
    let mut pending_run: Vec<usize> = Vec::new();

    for (index, classification) in classifications.iter().enumerate() {
        match classification {
            EntryClassification::CompletedTool { .. }
            | EntryClassification::CompletedThought
            | EntryClassification::Invisible => {
                pending_run.push(index);
            }
            EntryClassification::Ungroupable => {
                flush_pending_run(&pending_run, classifications, &mut result);
                pending_run.clear();
                result.push(DisplayItem::Single(index));
            }
        }
    }

    flush_pending_run(&pending_run, classifications, &mut result);
    result
}

fn flush_pending_run(
    pending_run: &[usize],
    classifications: &[EntryClassification],
    output: &mut Vec<DisplayItem<usize>>,
) {
    if pending_run.is_empty() {
        return;
    }

    let first_visible = pending_run
        .iter()
        .position(|&index| !matches!(classifications[index], EntryClassification::Invisible));
    let Some(first_visible) = first_visible else {
        for &index in pending_run {
            output.push(DisplayItem::Single(index));
        }
        return;
    };

    let last_visible = pending_run
        .iter()
        .rposition(|&index| !matches!(classifications[index], EntryClassification::Invisible))
        .unwrap_or(first_visible);

    for &index in &pending_run[..first_visible] {
        output.push(DisplayItem::Single(index));
    }

    let core_slice = &pending_run[first_visible..=last_visible];
    let mut tool_count = 0usize;
    let mut thought_count = 0usize;
    let mut failed_count = 0usize;
    let mut first_tool_id: Option<SharedString> = None;
    let mut category_counts = ToolCategoryCounts::default();

    for &index in core_slice {
        match &classifications[index] {
            EntryClassification::CompletedTool {
                id,
                category,
                failed,
            } => {
                tool_count += 1;
                if first_tool_id.is_none() {
                    first_tool_id = Some(id.clone());
                }
                if *failed {
                    failed_count += 1;
                }
                category_counts.record(*category);
            }
            EntryClassification::CompletedThought => {
                thought_count += 1;
            }
            EntryClassification::Invisible | EntryClassification::Ungroupable => {}
        }
    }

    let should_group = tool_count >= 2 || (tool_count >= 1 && thought_count >= 1);
    if should_group && let Some(group_id) = first_tool_id {
        let start_index = core_slice[0];
        let end_index = core_slice[core_slice.len() - 1];
        output.push(DisplayItem::ToolGroup(ToolGroupRun {
            key: GroupKey(group_id),
            start_index,
            end_index,
            entry_indices: core_slice.to_vec(),
            tool_count,
            thought_count,
            failed_count,
            category_counts,
        }));
    } else {
        for &index in core_slice {
            output.push(DisplayItem::Single(index));
        }
    }

    for &index in &pending_run[last_visible + 1..] {
        output.push(DisplayItem::Single(index));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &'static str, category: ToolCategory, failed: bool) -> EntryClassification {
        EntryClassification::CompletedTool {
            id: SharedString::from(id),
            category,
            failed,
        }
    }

    #[test]
    fn contiguous_completed_tools_collapse_into_single_group() {
        let entries = vec![
            EntryClassification::Ungroupable,
            tool("t1", ToolCategory::Read, false),
            tool("t2", ToolCategory::Edit, false),
            tool("t3", ToolCategory::Command, false),
            tool("t4", ToolCategory::Edit, true),
            EntryClassification::Ungroupable,
        ];

        let grouped = group_classified_entries(&entries, true);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0], DisplayItem::Single(0));
        assert_eq!(grouped[2], DisplayItem::Single(5));

        match &grouped[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.key, GroupKey(SharedString::from("t1")));
                assert_eq!(group.start_index, 1);
                assert_eq!(group.end_index, 4);
                assert_eq!(group.tool_count, 4);
                assert_eq!(group.failed_count, 1);
                assert_eq!(group.summary_text(), "4 steps (2 edits, 1 command, 1 read)");
            }
            DisplayItem::Single(_) => panic!("expected ToolGroup"),
        }
    }

    #[test]
    fn active_or_confirmation_tool_stays_ungrouped_and_splits_runs() {
        let entries = vec![
            tool("t1", ToolCategory::Read, false),
            tool("t2", ToolCategory::Read, false),
            EntryClassification::Ungroupable,
            tool("t4", ToolCategory::Command, false),
            tool("t5", ToolCategory::Edit, false),
        ];

        let grouped = group_classified_entries(&entries, true);
        assert_eq!(grouped.len(), 3);
        assert!(
            matches!(grouped[0], DisplayItem::ToolGroup(ref g) if g.start_index == 0 && g.end_index == 1)
        );
        assert_eq!(grouped[1], DisplayItem::Single(2));
        assert!(
            matches!(grouped[2], DisplayItem::ToolGroup(ref g) if g.start_index == 3 && g.end_index == 4)
        );
    }

    #[test]
    fn human_readable_assistant_text_splits_groups() {
        let entries = vec![
            tool("t1", ToolCategory::Read, false),
            EntryClassification::CompletedThought,
            tool("t2", ToolCategory::Edit, false),
            EntryClassification::Ungroupable,
            tool("t3", ToolCategory::Command, false),
            tool("t4", ToolCategory::Command, false),
        ];

        let grouped = group_classified_entries(&entries, true);
        assert_eq!(grouped.len(), 3);
        match &grouped[0] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.start_index, 0);
                assert_eq!(group.end_index, 2);
                assert_eq!(group.tool_count, 2);
                assert_eq!(group.thought_count, 1);
            }
            DisplayItem::Single(_) => panic!("expected first ToolGroup"),
        }
        assert_eq!(grouped[1], DisplayItem::Single(3));
        match &grouped[2] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.start_index, 4);
                assert_eq!(group.end_index, 5);
                assert_eq!(group.tool_count, 2);
            }
            DisplayItem::Single(_) => panic!("expected second ToolGroup"),
        }
    }

    #[test]
    fn disabled_setting_leaves_entries_completely_ungrouped() {
        let entries = vec![
            EntryClassification::Ungroupable,
            tool("t1", ToolCategory::Read, false),
            tool("t2", ToolCategory::Edit, false),
            tool("t3", ToolCategory::Command, false),
        ];

        let grouped = group_classified_entries(&entries, false);
        assert_eq!(
            grouped,
            vec![
                DisplayItem::Single(0),
                DisplayItem::Single(1),
                DisplayItem::Single(2),
                DisplayItem::Single(3),
            ]
        );
    }

    #[test]
    fn invisible_entries_between_tools_do_not_break_group() {
        let entries = vec![
            EntryClassification::Invisible,
            tool("t1", ToolCategory::Edit, false),
            EntryClassification::Invisible,
            tool("t2", ToolCategory::Command, false),
            EntryClassification::Invisible,
        ];

        let grouped = group_classified_entries(&entries, true);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0], DisplayItem::Single(0));
        match &grouped[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.start_index, 1);
                assert_eq!(group.end_index, 3);
                assert_eq!(group.tool_count, 2);
            }
            DisplayItem::Single(_) => panic!("expected ToolGroup"),
        }
        assert_eq!(grouped[2], DisplayItem::Single(4));
    }

    #[test]
    fn lone_thought_does_not_create_empty_group() {
        let entries = vec![
            EntryClassification::CompletedThought,
            EntryClassification::Ungroupable,
        ];

        let grouped = group_classified_entries(&entries, true);
        assert_eq!(
            grouped,
            vec![DisplayItem::Single(0), DisplayItem::Single(1)]
        );
    }
}
