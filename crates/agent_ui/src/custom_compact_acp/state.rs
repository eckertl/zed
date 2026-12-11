use collections::HashSet;

use super::grouper::{DisplayItem, GroupKey};

type GroupSpanFingerprint = (GroupKey, usize, usize, usize, usize);

#[derive(Default)]
pub struct CompactAcpState {
    expanded_groups: HashSet<GroupKey>,
    last_enabled: Option<bool>,
    last_group_spans: Vec<GroupSpanFingerprint>,
}

impl CompactAcpState {
    pub fn toggle_group(&mut self, key: GroupKey) {
        if !self.expanded_groups.remove(&key) {
            self.expanded_groups.insert(key);
        }
    }

    pub fn is_expanded(&self, key: &GroupKey) -> bool {
        self.expanded_groups.contains(key)
    }

    pub fn sync_setting_changed(&mut self, enabled: bool) -> bool {
        let changed = self
            .last_enabled
            .is_some_and(|previous| previous != enabled);
        self.last_enabled = Some(enabled);
        if !enabled {
            self.last_group_spans.clear();
        }
        changed
    }

    pub fn update_group_spans(&mut self, items: &[DisplayItem<usize>]) -> bool {
        let next_spans: Vec<GroupSpanFingerprint> = items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::ToolGroup(group) => Some((
                    group.key.clone(),
                    group.start_index,
                    group.end_index,
                    group.tool_count,
                    group.failed_count,
                )),
                DisplayItem::Single(_) => None,
            })
            .collect();

        if self.last_group_spans == next_spans {
            false
        } else {
            self.last_group_spans = next_spans;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::SharedString;

    use super::*;

    #[test]
    fn toggle_group_flips_expanded_state() {
        let mut state = CompactAcpState::default();
        let key = GroupKey(SharedString::from("tool-1"));

        assert!(!state.is_expanded(&key));
        state.toggle_group(key.clone());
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
}
