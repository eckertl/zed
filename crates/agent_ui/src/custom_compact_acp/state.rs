use std::time::Duration;

use collections::{HashMap, HashSet};

use super::grouper::{DisplayItem, EntryClassification, GroupKey, ToolGroupRun};

#[derive(Clone, Debug, PartialEq, Eq)]
struct GroupSpanFingerprint {
    key: GroupKey,
    start_index: usize,
    end_index: usize,
    tool_count: usize,
    thought_count: usize,
    narration_count: usize,
    failed_count: usize,
    has_unresolved_failure: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupedMemberKind {
    Tool,
    Narration,
    Thought,
    Invisible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachedEntrySlot {
    InGroup {
        item_index: usize,
        kind: GroupedMemberKind,
    },
    CompactStandaloneTool,
    LiveNarration,
    FinalResponse {
        preceded_by_tool_work: bool,
    },
    Single,
}

#[derive(Default)]
pub struct CompactAcpState {
    expanded_groups: HashSet<GroupKey>,
    group_durations: HashMap<GroupKey, Duration>,
    last_enabled: Option<bool>,
    last_group_spans: Vec<GroupSpanFingerprint>,
    cached_items: Vec<DisplayItem<usize>>,
    entry_lookup: Vec<CachedEntrySlot>,
    cached_entry_count: usize,
    cache_valid: bool,
    last_turn_boundary_index: Option<usize>,
}

impl CompactAcpState {
    pub fn toggle_group(&mut self, key: GroupKey) {
        if !self.expanded_groups.remove(&key) {
            self.expanded_groups.insert(key);
        }
    }

    pub fn expand_group(&mut self, key: GroupKey) -> bool {
        self.expanded_groups.insert(key)
    }

    pub fn is_expanded(&self, key: &GroupKey) -> bool {
        self.expanded_groups.contains(key)
    }

    pub fn duration_for(&self, key: &GroupKey) -> Option<Duration> {
        self.group_durations.get(key).copied()
    }

    pub fn record_duration_for_last_turn_group(&mut self, duration: Duration) -> bool {
        if duration < Duration::from_secs(1) {
            return false;
        }

        let last_group = self.cached_items.iter().rev().find_map(|item| match item {
            DisplayItem::ToolGroup(group) => Some(group),
            _ => None,
        });

        let Some(group) = last_group else {
            return false;
        };

        if let Some(boundary_index) = self.last_turn_boundary_index
            && group.end_index < boundary_index
        {
            return false;
        }

        let previous = self.group_durations.insert(group.key.clone(), duration);
        previous != Some(duration)
    }

    pub fn needs_refresh(&self, entry_count: usize) -> bool {
        !self.cache_valid || self.cached_entry_count != entry_count
    }

    pub fn invalidate_cache(&mut self) {
        self.cache_valid = false;
    }

    pub fn lookup_entry(&self, entry_ix: usize) -> Option<CachedEntrySlot> {
        self.entry_lookup.get(entry_ix).copied()
    }

    pub fn group_at_item(&self, item_index: usize) -> Option<&ToolGroupRun> {
        match self.cached_items.get(item_index) {
            Some(DisplayItem::ToolGroup(group)) => Some(group),
            _ => None,
        }
    }

    pub fn group_containing_entry(&self, entry_ix: usize) -> Option<&ToolGroupRun> {
        match self.lookup_entry(entry_ix) {
            Some(CachedEntrySlot::InGroup { item_index, .. }) => self.group_at_item(item_index),
            _ => None,
        }
    }

    pub fn sync_setting_changed(&mut self, enabled: bool) -> bool {
        let changed = self
            .last_enabled
            .is_some_and(|previous| previous != enabled);
        self.last_enabled = Some(enabled);
        if !enabled {
            self.last_group_spans.clear();
            self.cached_items.clear();
            self.entry_lookup.clear();
            self.cached_entry_count = 0;
            self.cache_valid = false;
            self.last_turn_boundary_index = None;
        } else if changed {
            self.cache_valid = false;
        }
        changed
    }

    pub fn update_cache(
        &mut self,
        classifications: &[EntryClassification],
        items: Vec<DisplayItem<usize>>,
    ) -> bool {
        let entry_count = classifications.len();
        let mut next_lookup = vec![CachedEntrySlot::Single; entry_count];
        let mut previous_visible_was_tool_work = false;

        for (item_index, item) in items.iter().enumerate() {
            match item {
                DisplayItem::ToolGroup(group) => {
                    for &entry_ix in &group.entry_indices {
                        if let Some(slot) = next_lookup.get_mut(entry_ix) {
                            let kind = match classifications.get(entry_ix) {
                                Some(EntryClassification::CompletedTool { .. }) => {
                                    GroupedMemberKind::Tool
                                }
                                Some(EntryClassification::IntermediateNarration) => {
                                    GroupedMemberKind::Narration
                                }
                                Some(EntryClassification::CompletedThought) => {
                                    GroupedMemberKind::Thought
                                }
                                _ => GroupedMemberKind::Invisible,
                            };
                            *slot = CachedEntrySlot::InGroup { item_index, kind };
                        }
                    }
                    previous_visible_was_tool_work = true;
                }
                DisplayItem::LiveNarration(entry_ix) => {
                    if let Some(slot) = next_lookup.get_mut(*entry_ix) {
                        *slot = CachedEntrySlot::LiveNarration;
                    }
                    previous_visible_was_tool_work = false;
                }
                DisplayItem::FinalResponse(entry_ix) => {
                    if let Some(slot) = next_lookup.get_mut(*entry_ix) {
                        *slot = CachedEntrySlot::FinalResponse {
                            preceded_by_tool_work: previous_visible_was_tool_work,
                        };
                    }
                    previous_visible_was_tool_work = false;
                }
                DisplayItem::Single(entry_ix) => match classifications.get(*entry_ix) {
                    Some(EntryClassification::CompletedTool { .. }) => {
                        if let Some(slot) = next_lookup.get_mut(*entry_ix) {
                            *slot = CachedEntrySlot::CompactStandaloneTool;
                        }
                        previous_visible_was_tool_work = true;
                    }
                    Some(EntryClassification::Invisible) => {}
                    _ => {
                        previous_visible_was_tool_work = false;
                    }
                },
            }
        }

        let next_spans: Vec<GroupSpanFingerprint> = items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::ToolGroup(group) => Some(GroupSpanFingerprint {
                    key: group.key.clone(),
                    start_index: group.start_index,
                    end_index: group.end_index,
                    tool_count: group.tool_count,
                    thought_count: group.thought_count,
                    narration_count: group.narration_count,
                    failed_count: group.failed_count,
                    has_unresolved_failure: group.has_unresolved_failure,
                }),
                DisplayItem::Single(_)
                | DisplayItem::LiveNarration(_)
                | DisplayItem::FinalResponse(_) => None,
            })
            .collect();

        let spans_changed = self.last_group_spans != next_spans;
        let existing_slots_changed = self
            .entry_lookup
            .iter()
            .zip(next_lookup.iter())
            .any(|(previous, next)| previous != next);

        self.last_group_spans = next_spans;
        self.cached_items = items;
        self.entry_lookup = next_lookup;
        self.cached_entry_count = entry_count;
        self.cache_valid = true;
        self.last_turn_boundary_index = classifications.iter().rposition(|classification| {
            matches!(classification, EntryClassification::TurnBoundary)
        });

        spans_changed || existing_slots_changed
    }
}

pub fn format_duration(duration: Duration) -> String {
    let total_seconds = duration.as_secs();
    if total_seconds < 60 {
        format!("{total_seconds}s")
    } else if total_seconds < 3600 {
        let minutes = total_seconds / 60;
        let seconds = total_seconds % 60;
        if seconds == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {seconds}s")
        }
    } else {
        let hours = total_seconds / 3600;
        let minutes = (total_seconds % 3600) / 60;
        if minutes == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {minutes}m")
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::SharedString;

    use super::*;
    use crate::custom_compact_acp::grouper::{
        BaseEntryKind, group_classified_entries, resolve_turn_classifications,
    };
    use crate::custom_compact_acp::policy::ToolCategory;

    fn base_tool(id: &'static str, category: ToolCategory, failed: bool) -> BaseEntryKind {
        BaseEntryKind::CompletedTool {
            id: SharedString::from(id),
            category,
            failed,
        }
    }

    #[test]
    fn toggle_and_expand_group_update_expanded_state() {
        let mut state = CompactAcpState::default();
        let key = GroupKey(SharedString::from("tool-1"));

        assert!(!state.is_expanded(&key));
        assert!(state.expand_group(key.clone()));
        assert!(!state.expand_group(key.clone()));
        assert!(state.is_expanded(&key));
        state.toggle_group(key.clone());
        assert!(!state.is_expanded(&key));
    }

    #[test]
    fn sync_setting_changed_only_triggers_on_transition() {
        let mut state = CompactAcpState::default();
        assert!(!state.sync_setting_changed(false));
        assert!(!state.sync_setting_changed(false));
        assert!(state.sync_setting_changed(true));
        assert!(!state.sync_setting_changed(true));
        assert!(state.sync_setting_changed(false));
    }

    #[test]
    fn format_duration_formats_seconds_minutes_and_hours() {
        assert_eq!(format_duration(Duration::from_secs(14)), "14s");
        assert_eq!(format_duration(Duration::from_secs(60)), "1m");
        assert_eq!(format_duration(Duration::from_secs(120)), "2m");
        assert_eq!(format_duration(Duration::from_secs(134)), "2m 14s");
        assert_eq!(format_duration(Duration::from_secs(3600)), "1h");
        assert_eq!(format_duration(Duration::from_secs(3840)), "1h 4m");
    }

    #[test]
    fn cache_tracks_lookup_invalidation_and_recovery_changes() {
        let mut state = CompactAcpState::default();
        assert!(state.needs_refresh(4));

        let failing_turn = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Command, false),
            base_tool("t2", ToolCategory::Command, true),
            BaseEntryKind::VisibleAssistantMessage,
        ];
        let classifications = resolve_turn_classifications(&failing_turn, false);
        let items = group_classified_entries(&classifications, true);

        assert!(state.update_cache(&classifications, items.clone()));
        assert!(!state.needs_refresh(4));
        assert!(state.needs_refresh(5));
        assert!(!state.update_cache(&classifications, items));

        assert_eq!(
            state.lookup_entry(3),
            Some(CachedEntrySlot::FinalResponse {
                preceded_by_tool_work: true,
            })
        );
        assert_eq!(
            state.group_containing_entry(2).map(|group| &group.key),
            Some(&GroupKey(SharedString::from("t1")))
        );

        let recovered_turn = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Command, false),
            base_tool("t2", ToolCategory::Command, true),
            BaseEntryKind::VisibleAssistantMessage,
            base_tool("t3", ToolCategory::Command, false),
            BaseEntryKind::VisibleAssistantMessage,
        ];
        let recovered_classifications = resolve_turn_classifications(&recovered_turn, false);
        let recovered_items = group_classified_entries(&recovered_classifications, true);

        assert!(state.update_cache(&recovered_classifications, recovered_items));
        assert_eq!(
            state.lookup_entry(3),
            Some(CachedEntrySlot::InGroup {
                item_index: 1,
                kind: GroupedMemberKind::Narration,
            })
        );
        assert!(
            state
                .group_containing_entry(1)
                .is_some_and(|group| !group.has_unresolved_failure && group.narration_count == 1)
        );
    }

    #[test]
    fn record_duration_associates_with_current_turn_group_only() {
        let mut state = CompactAcpState::default();
        let turn_one = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Command, false),
            base_tool("t2", ToolCategory::Read, false),
            BaseEntryKind::VisibleAssistantMessage,
        ];
        let classifications = resolve_turn_classifications(&turn_one, false);
        let items = group_classified_entries(&classifications, true);
        state.update_cache(&classifications, items);

        assert!(!state.record_duration_for_last_turn_group(Duration::from_millis(500)));
        assert!(state.record_duration_for_last_turn_group(Duration::from_secs(134)));
        assert_eq!(
            state.duration_for(&GroupKey(SharedString::from("t1"))),
            Some(Duration::from_secs(134))
        );

        let with_text_only_second_turn = vec![
            BaseEntryKind::TurnBoundary,
            base_tool("t1", ToolCategory::Command, false),
            base_tool("t2", ToolCategory::Read, false),
            BaseEntryKind::VisibleAssistantMessage,
            BaseEntryKind::TurnBoundary,
            BaseEntryKind::VisibleAssistantMessage,
        ];
        let classifications = resolve_turn_classifications(&with_text_only_second_turn, false);
        let items = group_classified_entries(&classifications, true);
        state.update_cache(&classifications, items);

        assert!(!state.record_duration_for_last_turn_group(Duration::from_secs(3)));
        assert_eq!(
            state.duration_for(&GroupKey(SharedString::from("t1"))),
            Some(Duration::from_secs(134))
        );
    }
}
