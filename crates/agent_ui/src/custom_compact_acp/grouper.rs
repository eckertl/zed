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
    pub narration_count: usize,
    pub failed_count: usize,
    pub has_unresolved_failure: bool,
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

}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayItem<T> {
    Single(T),
    LiveNarration(T),
    FinalResponse(T),
    ToolGroup(ToolGroupRun),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseEntryKind {
    TurnBoundary,
    Barrier,
    ActiveTool,
    CompletedTool {
        id: SharedString,
        category: ToolCategory,
        failed: bool,
    },
    CompletedThought,
    VisibleAssistantMessage,
    StreamingTail,
    Invisible,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryClassification {
    TurnBoundary,
    Barrier,
    ActiveTool,
    CompletedTool {
        id: SharedString,
        category: ToolCategory,
        failed: bool,
    },
    CompletedThought,
    IntermediateNarration,
    LiveNarration,
    FinalResponse,
    StreamingTail,
    Invisible,
}

pub fn classify_and_group_entries(
    thread: &AcpThread,
    compact_acp_steps: bool,
    cx: &App,
) -> (Vec<EntryClassification>, Vec<DisplayItem<usize>>) {
    let entry_count = thread.entries().len();
    if !compact_acp_steps {
        return (
            Vec::new(),
            (0..entry_count).map(DisplayItem::Single).collect(),
        );
    }

    let is_generating = matches!(thread.status(), ThreadStatus::Generating);
    let base_kinds = classify_base_entries(thread, is_generating, cx);
    let classifications = resolve_turn_classifications(&base_kinds, is_generating);
    let items = group_classified_entries(&classifications, true);
    (classifications, items)
}

fn classify_base_entries(thread: &AcpThread, is_generating: bool, cx: &App) -> Vec<BaseEntryKind> {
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

    let entries = thread.entries();
    let last_index = entries.len().saturating_sub(1);

    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            classify_base_entry(
                entry,
                index == last_index && is_generating,
                &pending_permission_tool_ids,
                cx,
            )
        })
        .collect()
}

fn classify_base_entry(
    entry: &AgentThreadEntry,
    is_streaming_tail: bool,
    pending_permission_tool_ids: &HashSet<acp_v2::ToolCallId>,
    cx: &App,
) -> BaseEntryKind {
    match entry {
        AgentThreadEntry::UserMessage(message) => {
            if message.content.source_blocks().is_empty() {
                BaseEntryKind::Invisible
            } else {
                BaseEntryKind::TurnBoundary
            }
        }
        AgentThreadEntry::Elicitation(_)
        | AgentThreadEntry::ContextCompaction(_)
        | AgentThreadEntry::SessionMessage(_) => BaseEntryKind::Barrier,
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
                return BaseEntryKind::ActiveTool;
            }

            if matches!(tool_call.status(), ToolCallStatus::Canceled)
                && !tool_call_has_visible_content(tool_call, cx)
            {
                return BaseEntryKind::Invisible;
            }

            let failed = matches!(
                tool_call.status(),
                ToolCallStatus::Failed | ToolCallStatus::Rejected | ToolCallStatus::Canceled
            );

            BaseEntryKind::CompletedTool {
                id: SharedString::from(tool_call.id.0.clone()),
                category: classify_tool_call(tool_call, cx),
                failed,
            }
        }
        AgentThreadEntry::AssistantMessage(message) => {
            if message.is_subagent_output || message.indented {
                return BaseEntryKind::Barrier;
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
                if is_streaming_tail {
                    BaseEntryKind::StreamingTail
                } else {
                    BaseEntryKind::VisibleAssistantMessage
                }
            } else if has_visible_thought {
                if is_streaming_tail {
                    BaseEntryKind::StreamingTail
                } else {
                    BaseEntryKind::CompletedThought
                }
            } else {
                BaseEntryKind::Invisible
            }
        }
    }
}

pub fn resolve_turn_classifications(
    base_kinds: &[BaseEntryKind],
    is_generating: bool,
) -> Vec<EntryClassification> {
    let mut result = Vec::with_capacity(base_kinds.len());
    let mut cursor = 0;

    while let Some(current) = base_kinds.get(cursor) {
        match current {
            BaseEntryKind::TurnBoundary => {
                result.push(EntryClassification::TurnBoundary);
                cursor += 1;
            }
            BaseEntryKind::Barrier => {
                result.push(EntryClassification::Barrier);
                cursor += 1;
            }
            _ => {
                let segment_start = cursor;
                while let Some(kind) = base_kinds.get(cursor) {
                    if matches!(kind, BaseEntryKind::TurnBoundary | BaseEntryKind::Barrier) {
                        break;
                    }
                    cursor += 1;
                }
                let segment = &base_kinds[segment_start..cursor];

                let last_tool_offset = segment.iter().rposition(|kind| {
                    matches!(
                        kind,
                        BaseEntryKind::CompletedTool { .. } | BaseEntryKind::ActiveTool
                    )
                });

                for (offset, kind) in segment.iter().enumerate() {
                    let classification = match kind {
                        BaseEntryKind::TurnBoundary => EntryClassification::TurnBoundary,
                        BaseEntryKind::Barrier => EntryClassification::Barrier,
                        BaseEntryKind::ActiveTool => EntryClassification::ActiveTool,
                        BaseEntryKind::CompletedTool {
                            id,
                            category,
                            failed,
                        } => EntryClassification::CompletedTool {
                            id: id.clone(),
                            category: *category,
                            failed: *failed,
                        },
                        BaseEntryKind::CompletedThought => EntryClassification::CompletedThought,
                        BaseEntryKind::StreamingTail => EntryClassification::StreamingTail,
                        BaseEntryKind::Invisible => EntryClassification::Invisible,
                        BaseEntryKind::VisibleAssistantMessage => {
                            if let Some(last_tool) = last_tool_offset
                                && offset < last_tool
                            {
                                let next_visible = segment.get(offset + 1..).and_then(|tail| {
                                    tail.iter()
                                        .find(|entry| !matches!(entry, BaseEntryKind::Invisible))
                                });
                                if is_generating
                                    && matches!(next_visible, Some(BaseEntryKind::ActiveTool))
                                {
                                    EntryClassification::LiveNarration
                                } else {
                                    EntryClassification::IntermediateNarration
                                }
                            } else {
                                EntryClassification::FinalResponse
                            }
                        }
                    };
                    result.push(classification);
                }
            }
        }
    }

    result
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
            | EntryClassification::IntermediateNarration
            | EntryClassification::Invisible => {
                pending_run.push(index);
            }
            EntryClassification::LiveNarration => {
                flush_pending_run(&pending_run, classifications, &mut result);
                pending_run.clear();
                result.push(DisplayItem::LiveNarration(index));
            }
            EntryClassification::FinalResponse => {
                flush_pending_run(&pending_run, classifications, &mut result);
                pending_run.clear();
                result.push(DisplayItem::FinalResponse(index));
            }
            EntryClassification::TurnBoundary
            | EntryClassification::Barrier
            | EntryClassification::ActiveTool
            | EntryClassification::StreamingTail => {
                flush_pending_run(&pending_run, classifications, &mut result);
                pending_run.clear();
                result.push(DisplayItem::Single(index));
            }
        }
    }

    flush_pending_run(&pending_run, classifications, &mut result);
    result
}

fn has_subsequent_successful_tool_in_turn(
    classifications: &[EntryClassification],
    failed_index: usize,
) -> bool {
    classifications
        .get(failed_index + 1..)
        .unwrap_or(&[])
        .iter()
        .take_while(|classification| !matches!(classification, EntryClassification::TurnBoundary))
        .any(|classification| {
            matches!(
                classification,
                EntryClassification::CompletedTool { failed: false, .. }
            )
        })
}

fn flush_pending_run(
    pending_run: &[usize],
    classifications: &[EntryClassification],
    output: &mut Vec<DisplayItem<usize>>,
) {
    if pending_run.is_empty() {
        return;
    }

    let first_visible = pending_run.iter().position(|&index| {
        !matches!(
            classifications.get(index),
            Some(EntryClassification::Invisible)
        )
    });
    let Some(first_visible) = first_visible else {
        for &index in pending_run {
            output.push(DisplayItem::Single(index));
        }
        return;
    };

    let last_visible = pending_run
        .iter()
        .rposition(|&index| {
            !matches!(
                classifications.get(index),
                Some(EntryClassification::Invisible)
            )
        })
        .unwrap_or(first_visible);

    for &index in &pending_run[..first_visible] {
        output.push(DisplayItem::Single(index));
    }

    let core_slice = &pending_run[first_visible..=last_visible];
    let mut tool_count = 0usize;
    let mut thought_count = 0usize;
    let mut narration_count = 0usize;
    let mut failed_count = 0usize;
    let mut first_tool_id: Option<SharedString> = None;
    let mut last_failed_index: Option<usize> = None;
    let mut category_counts = ToolCategoryCounts::default();

    for &index in core_slice {
        match classifications.get(index) {
            Some(EntryClassification::CompletedTool {
                id,
                category,
                failed,
            }) => {
                tool_count += 1;
                if first_tool_id.is_none() {
                    first_tool_id = Some(id.clone());
                }
                if *failed {
                    failed_count += 1;
                    last_failed_index = Some(index);
                }
                category_counts.record(*category);
            }
            Some(EntryClassification::CompletedThought) => {
                thought_count += 1;
            }
            Some(EntryClassification::IntermediateNarration) => {
                narration_count += 1;
            }
            _ => {}
        }
    }

    let should_group =
        tool_count >= 2 || (tool_count >= 1 && (thought_count >= 1 || narration_count >= 1));
    if should_group
        && let Some(group_id) = first_tool_id
        && let (Some(&start_index), Some(&end_index)) = (core_slice.first(), core_slice.last())
    {
        let has_unresolved_failure = match last_failed_index {
            None => false,
            Some(failed_index) => {
                !has_subsequent_successful_tool_in_turn(classifications, failed_index)
            }
        };
        output.push(DisplayItem::ToolGroup(ToolGroupRun {
            key: GroupKey(group_id),
            start_index,
            end_index,
            entry_indices: core_slice.to_vec(),
            tool_count,
            thought_count,
            narration_count,
            failed_count,
            has_unresolved_failure,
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

    fn base_tool(id: &'static str, category: ToolCategory, failed: bool) -> BaseEntryKind {
        BaseEntryKind::CompletedTool {
            id: SharedString::from(id),
            category,
            failed,
        }
    }

    fn group_from_base(
        base: &[BaseEntryKind],
        is_generating: bool,
        compact_acp_steps: bool,
    ) -> Vec<DisplayItem<usize>> {
        let classifications = resolve_turn_classifications(base, is_generating);
        group_classified_entries(&classifications, compact_acp_steps)
    }

    #[test]
    fn multi_batch_turn_with_interleaved_status_messages_collapses_into_one_group() {
        let entries = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Command, false),
            base_tool("t2", ToolCategory::Command, false),
            base_tool("t3", ToolCategory::Read, false),
            base_tool("t4", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("t5", ToolCategory::Command, true),
            base_tool("t6", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("t7", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("t8", ToolCategory::Command, false),
            base_tool("t9", ToolCategory::Command, false),
            base_tool("t10", ToolCategory::Command, false),
            base_tool("t11", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("t12", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
        ];

        let grouped = group_from_base(&entries, false, true);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0], DisplayItem::Single(0));
        assert_eq!(grouped[2], DisplayItem::FinalResponse(17));

        match &grouped[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.key, GroupKey(SharedString::from("t1")));
                assert_eq!(group.start_index, 1);
                assert_eq!(group.end_index, 16);
                assert_eq!(group.tool_count, 12);
                assert_eq!(group.narration_count, 4);
                assert_eq!(group.failed_count, 1);
                assert!(!group.has_unresolved_failure);
                assert_eq!(group.summary_text(), "12 steps (11 commands, 1 read)");
            }
            other => panic!("expected ToolGroup, got {other:?}"),
        }
    }

    #[test]
    fn turn_ending_on_failed_tool_sets_has_unresolved_failure() {
        let entries = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Read, false),
            base_tool("t2", ToolCategory::Command, true),
            BaseEntryKind::VisibleAssistantMessage,
            BaseEntryKind::TurnBoundary,
            base_tool("t3", ToolCategory::Command, false),
            base_tool("t4", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
        ];

        let grouped = group_from_base(&entries, false, true);
        match &grouped[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.failed_count, 1);
                assert!(group.has_unresolved_failure);
            }
            other => panic!("expected first turn ToolGroup, got {other:?}"),
        }
        match &grouped[4] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.failed_count, 0);
                assert!(!group.has_unresolved_failure);
            }
            other => panic!("expected second turn ToolGroup, got {other:?}"),
        }
    }

    #[test]
    fn generating_turn_keeps_active_tool_and_preceding_live_narration_visible_then_folds() {
        let generating_entries = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Read, false),
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("t2", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
            BaseEntryKind::Invisible,
            BaseEntryKind::ActiveTool,
        ];

        let while_generating = group_from_base(&generating_entries, true, true);
        assert_eq!(while_generating.len(), 5);
        assert_eq!(while_generating[0], DisplayItem::Single(0));
        match &while_generating[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.key, GroupKey(SharedString::from("t1")));
                assert_eq!(group.start_index, 1);
                assert_eq!(group.end_index, 3);
                assert_eq!(group.tool_count, 2);
                assert_eq!(group.narration_count, 1);
            }
            other => panic!("expected ToolGroup, got {other:?}"),
        }
        assert_eq!(while_generating[2], DisplayItem::LiveNarration(4));
        assert_eq!(while_generating[3], DisplayItem::Single(5));
        assert_eq!(while_generating[4], DisplayItem::Single(6));

        let completed_entries = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Read, false),
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("t2", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
            BaseEntryKind::Invisible,
            base_tool("t3", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
        ];

        let after_completion = group_from_base(&completed_entries, false, true);
        assert_eq!(after_completion.len(), 3);
        assert_eq!(after_completion[0], DisplayItem::Single(0));
        match &after_completion[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.key, GroupKey(SharedString::from("t1")));
                assert_eq!(group.start_index, 1);
                assert_eq!(group.end_index, 6);
                assert_eq!(group.tool_count, 3);
                assert_eq!(group.narration_count, 2);
            }
            other => panic!("expected folded ToolGroup, got {other:?}"),
        }
        assert_eq!(after_completion[2], DisplayItem::FinalResponse(7));
    }

    #[test]
    fn barriers_and_turn_boundaries_never_merge_groups_or_fold_messages_across() {
        let entries = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Read, false),
            base_tool("t2", ToolCategory::Edit, false),
            BaseEntryKind::VisibleAssistantMessage,
            BaseEntryKind::Barrier,
            base_tool("t3", ToolCategory::Command, false),
            base_tool("t4", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
            BaseEntryKind::TurnBoundary,
            base_tool("t5", ToolCategory::Read, false),
            base_tool("t6", ToolCategory::Read, false),
        ];

        let grouped = group_from_base(&entries, false, true);
        assert_eq!(grouped.len(), 8);
        assert_eq!(grouped[0], DisplayItem::Single(0));
        assert!(matches!(
            &grouped[1],
            DisplayItem::ToolGroup(g) if g.start_index == 1 && g.end_index == 2 && g.tool_count == 2
        ));
        assert_eq!(grouped[2], DisplayItem::FinalResponse(3));
        assert_eq!(grouped[3], DisplayItem::Single(4));
        assert!(matches!(
            &grouped[4],
            DisplayItem::ToolGroup(g) if g.start_index == 5 && g.end_index == 6 && g.tool_count == 2
        ));
        assert_eq!(grouped[5], DisplayItem::FinalResponse(7));
        assert_eq!(grouped[6], DisplayItem::Single(8));
        assert!(matches!(
            &grouped[7],
            DisplayItem::ToolGroup(g) if g.start_index == 9 && g.end_index == 10 && g.tool_count == 2
        ));
    }

    #[test]
    fn single_tool_with_narration_or_thought_groups_and_anchors_to_tool_id() {
        let entries = vec![
            BaseEntryKind::TurnBoundary,
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("first-tool", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
        ];

        let grouped = group_from_base(&entries, false, true);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0], DisplayItem::Single(0));
        match &grouped[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.key, GroupKey(SharedString::from("first-tool")));
                assert_eq!(group.start_index, 1);
                assert_eq!(group.end_index, 2);
                assert_eq!(group.tool_count, 1);
                assert_eq!(group.narration_count, 1);
            }
            other => panic!("expected ToolGroup, got {other:?}"),
        }
        assert_eq!(grouped[2], DisplayItem::FinalResponse(3));
    }

    #[test]
    fn disabled_setting_leaves_entries_completely_ungrouped() {
        let entries = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Read, false),
            base_tool("t2", ToolCategory::Edit, false),
            base_tool("t3", ToolCategory::Command, false),
        ];

        let grouped = group_from_base(&entries, false, false);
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
            BaseEntryKind::Invisible,
            base_tool("t1", ToolCategory::Edit, false),
            BaseEntryKind::Invisible,
            base_tool("t2", ToolCategory::Command, false),
            BaseEntryKind::Invisible,
        ];

        let grouped = group_from_base(&entries, false, true);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0], DisplayItem::Single(0));
        match &grouped[1] {
            DisplayItem::ToolGroup(group) => {
                assert_eq!(group.start_index, 1);
                assert_eq!(group.end_index, 3);
                assert_eq!(group.tool_count, 2);
            }
            other => panic!("expected ToolGroup, got {other:?}"),
        }
        assert_eq!(grouped[2], DisplayItem::Single(4));
    }

    #[test]
    fn lone_thought_does_not_create_empty_group() {
        let entries = vec![
            BaseEntryKind::CompletedThought,
            BaseEntryKind::VisibleAssistantMessage,
        ];

        let grouped = group_from_base(&entries, false, true);
        assert_eq!(
            grouped,
            vec![DisplayItem::Single(0), DisplayItem::FinalResponse(1)]
        );
    }
}
