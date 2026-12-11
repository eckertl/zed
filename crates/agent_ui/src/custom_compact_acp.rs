pub mod grouper;
pub mod policy;
pub mod state;
pub mod view;

pub use state::CompactAcpState;

use acp_thread::{AcpThread, AcpThreadEvent, AgentThreadEntry};
use agent_settings::AgentSettings;
use gpui::{AnyElement, Context, Entity, Subscription, Window};
use settings::{Settings as _, SettingsStore};

use crate::conversation_view::ThreadView;

use self::grouper::classify_and_group_entries;
use self::state::{CachedEntrySlot, GroupedMemberKind};

pub fn register_subscriptions(
    thread: &Entity<AcpThread>,
    subscriptions: &mut Vec<Subscription>,
    cx: &mut Context<ThreadView>,
) {
    subscriptions.push(cx.subscribe(thread, |this, thread, event, cx| {
        if !AgentSettings::get_global(cx).compact_acp_steps {
            this.compact_acp.invalidate_cache();
            return;
        }
        if matches!(
            event,
            AcpThreadEvent::NewEntry
                | AcpThreadEvent::EntryUpdated(_)
                | AcpThreadEvent::EntriesRemoved(_)
                | AcpThreadEvent::Stopped { .. }
                | AcpThreadEvent::StatusChanged
                | AcpThreadEvent::ToolAuthorizationRequested(_)
                | AcpThreadEvent::ToolAuthorizationReceived(_)
        ) {
            let (classifications, items) = classify_and_group_entries(thread.read(cx), true, cx);
            let layout_changed = this.compact_acp.update_cache(&classifications, items);
            let duration_changed = match event {
                AcpThreadEvent::Stopped {
                    activity_duration: Some(duration),
                    ..
                } => this
                    .compact_acp
                    .record_duration_for_last_turn_group(*duration),
                _ => false,
            };

            if layout_changed {
                this.list_state
                    .remeasure_items(0..this.list_state.item_count());
                cx.notify();
            } else if duration_changed {
                cx.notify();
            }
        }
    }));

    subscriptions.push(cx.observe_global::<SettingsStore>(|this, cx| {
        let enabled = AgentSettings::get_global(cx).compact_acp_steps;
        if this.compact_acp.sync_setting_changed(enabled) {
            if enabled {
                refresh_cache(this, cx);
            }
            this.list_state
                .remeasure_items(0..this.list_state.item_count());
            cx.notify();
        }
    }));
}

pub fn ensure_entry_visible(
    thread_view: &mut ThreadView,
    entry_ix: usize,
    cx: &mut Context<ThreadView>,
) {
    if !AgentSettings::get_global(cx).compact_acp_steps {
        return;
    }

    ensure_cache_current(thread_view, cx);

    let expand_target = thread_view
        .compact_acp
        .group_containing_entry(entry_ix)
        .map(|group| (group.key.clone(), group.start_index..group.end_index + 1));

    if let Some((group_key, remeasure_range)) = expand_target
        && thread_view.compact_acp.expand_group(group_key)
    {
        thread_view.list_state.remeasure_items(remeasure_range);
    }
}

pub fn render_entry_or_group(
    thread_view: &mut ThreadView,
    entry_ix: usize,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    if !AgentSettings::get_global(cx).compact_acp_steps {
        let thread = thread_view.thread.read(cx);
        let entries = thread.entries();
        let Some(entry) = entries.get(entry_ix) else {
            return view::render_empty();
        };
        return thread_view.render_entry(entry_ix, entries.len(), entry, window, cx);
    }

    ensure_cache_current(thread_view, cx);

    let thread_view: &ThreadView = thread_view;
    let thread = thread_view.thread.read(cx);
    let entries = thread.entries();
    let Some(entry) = entries.get(entry_ix) else {
        return view::render_empty();
    };

    let slot = thread_view
        .compact_acp
        .lookup_entry(entry_ix)
        .unwrap_or(CachedEntrySlot::Single);

    match slot {
        CachedEntrySlot::InGroup { item_index, kind } => {
            let Some(group) = thread_view.compact_acp.group_at_item(item_index) else {
                return thread_view.render_entry(entry_ix, entries.len(), entry, window, cx);
            };
            let is_expanded = thread_view.compact_acp.is_expanded(&group.key);
            if !is_expanded {
                if entry_ix == group.start_index {
                    let row = view::render_group_row(thread_view, group, false, window, cx);
                    return view::maybe_with_editing_backdrop(thread_view, entry_ix, row, cx);
                }
                return view::render_empty();
            }

            let item_element = render_grouped_member(
                thread_view,
                entry_ix,
                entries.len(),
                entry,
                kind,
                window,
                cx,
            );
            let combined = if entry_ix == group.start_index {
                let header = view::render_group_row(thread_view, group, true, window, cx);
                view::wrap_group_header_and_first_item(header, item_element)
            } else {
                item_element
            };
            view::maybe_with_editing_backdrop(thread_view, entry_ix, combined, cx)
        }
        CachedEntrySlot::CompactStandaloneTool => {
            if let AgentThreadEntry::ToolCall(tool_call) = entry {
                let rendered = render_compact_tool(
                    thread_view,
                    entry_ix,
                    entries.len(),
                    entry,
                    tool_call,
                    false,
                    window,
                    cx,
                );
                view::maybe_with_editing_backdrop(thread_view, entry_ix, rendered, cx)
            } else {
                thread_view.render_entry(entry_ix, entries.len(), entry, window, cx)
            }
        }
        CachedEntrySlot::LiveNarration => {
            if let AgentThreadEntry::AssistantMessage(message) = entry {
                let rendered = view::render_compact_narration(
                    thread_view,
                    entry_ix,
                    message,
                    false,
                    window,
                    cx,
                );
                view::maybe_with_editing_backdrop(thread_view, entry_ix, rendered, cx)
            } else {
                thread_view.render_entry(entry_ix, entries.len(), entry, window, cx)
            }
        }
        CachedEntrySlot::FinalResponse {
            preceded_by_tool_work,
        } => {
            let rendered = thread_view.render_entry(entry_ix, entries.len(), entry, window, cx);
            if preceded_by_tool_work {
                view::wrap_final_response_spacing(rendered)
            } else {
                rendered
            }
        }
        CachedEntrySlot::Single => {
            thread_view.render_entry(entry_ix, entries.len(), entry, window, cx)
        }
    }
}

fn ensure_cache_current(thread_view: &mut ThreadView, cx: &Context<ThreadView>) {
    let entry_count = thread_view.thread.read(cx).entries().len();
    if thread_view.compact_acp.needs_refresh(entry_count) {
        refresh_cache(thread_view, cx);
    }
}

fn refresh_cache(thread_view: &mut ThreadView, cx: &Context<ThreadView>) {
    let (classifications, items) =
        classify_and_group_entries(thread_view.thread.read(cx), true, cx);
    thread_view
        .compact_acp
        .update_cache(&classifications, items);
}

fn render_grouped_member(
    thread_view: &ThreadView,
    entry_ix: usize,
    total_entries: usize,
    entry: &AgentThreadEntry,
    kind: GroupedMemberKind,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    match (kind, entry) {
        (GroupedMemberKind::Tool, AgentThreadEntry::ToolCall(tool_call)) => render_compact_tool(
            thread_view,
            entry_ix,
            total_entries,
            entry,
            tool_call,
            true,
            window,
            cx,
        ),
        (
            GroupedMemberKind::Narration | GroupedMemberKind::Thought,
            AgentThreadEntry::AssistantMessage(message),
        ) => view::render_compact_narration(thread_view, entry_ix, message, true, window, cx),
        (GroupedMemberKind::Invisible, _) => view::render_empty(),
        _ => {
            let rendered = thread_view.render_entry(entry_ix, total_entries, entry, window, cx);
            view::wrap_in_group_rail(thread_view, rendered, cx)
        }
    }
}

fn render_compact_tool(
    thread_view: &ThreadView,
    entry_ix: usize,
    total_entries: usize,
    entry: &AgentThreadEntry,
    tool_call: &acp_thread::ToolCall,
    in_group: bool,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    let is_open = thread_view
        .entry_view_state
        .read(cx)
        .is_tool_call_content_visible(tool_call);
    if is_open {
        let full_entry = thread_view.render_entry(entry_ix, total_entries, entry, window, cx);
        view::render_expanded_compact_tool(
            thread_view,
            entry_ix,
            tool_call,
            full_entry,
            in_group,
            cx,
        )
    } else {
        view::render_compact_tool_row(thread_view, entry_ix, tool_call, in_group, window, cx)
    }
}
