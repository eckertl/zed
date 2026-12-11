pub mod grouper;
pub mod policy;
pub mod state;
pub mod view;

pub use state::CompactAcpState;

use acp_thread::{AcpThread, AcpThreadEvent, AgentThreadEntry};
use agent_client_protocol::v2::schema as acp_v2;
use agent_settings::AgentSettings;
use collections::HashSet;
use gpui::{AnyElement, Context, Entity, Subscription, Window};
use settings::{Settings as _, SettingsStore};

use crate::conversation_view::ThreadView;

use self::grouper::{DisplayItem, group_entries, is_completed_groupable_tool};

pub fn register_subscriptions(
    thread: &Entity<AcpThread>,
    subscriptions: &mut Vec<Subscription>,
    cx: &mut Context<ThreadView>,
) {
    subscriptions.push(cx.subscribe(thread, |this, thread, event, cx| {
        if !AgentSettings::get_global(cx).compact_acp_steps {
            return;
        }
        if matches!(
            event,
            AcpThreadEvent::NewEntry
                | AcpThreadEvent::EntryUpdated(_)
                | AcpThreadEvent::EntriesRemoved(_)
                | AcpThreadEvent::Stopped { .. }
        ) {
            let items = group_entries(thread.read(cx), true, cx);
            if this.compact_acp.update_group_spans(&items) {
                this.list_state
                    .remeasure_items(0..this.list_state.item_count());
                cx.notify();
            }
        }
    }));

    subscriptions.push(cx.observe_global::<SettingsStore>(|this, cx| {
        let enabled = AgentSettings::get_global(cx).compact_acp_steps;
        if this.compact_acp.sync_setting_changed(enabled) {
            this.list_state
                .remeasure_items(0..this.list_state.item_count());
            cx.notify();
        }
    }));
}

pub fn render_entry_or_group(
    thread_view: &ThreadView,
    entry_ix: usize,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    let thread = thread_view.thread.read(cx);
    let entries = thread.entries();
    let Some(entry) = entries.get(entry_ix) else {
        return view::render_empty();
    };

    if !AgentSettings::get_global(cx).compact_acp_steps {
        return thread_view.render_entry(entry_ix, entries.len(), entry, window, cx);
    }

    let items = group_entries(thread, true, cx);
    let group_match = items.iter().find_map(|item| match item {
        DisplayItem::ToolGroup(group) if group.contains_index(entry_ix) => Some(group),
        _ => None,
    });

    if let Some(group) = group_match {
        let is_expanded = thread_view.compact_acp.is_expanded(&group.key);
        if !is_expanded {
            if entry_ix == group.start_index {
                let row = view::render_group_row(thread_view, group, false, window, cx);
                return view::maybe_with_editing_backdrop(thread_view, entry_ix, row, cx);
            }
            return view::render_empty();
        }

        let item_element = render_compact_member(
            thread_view,
            entry_ix,
            entries.len(),
            entry,
            true,
            window,
            cx,
        );
        let combined = if entry_ix == group.start_index {
            let header = view::render_group_row(thread_view, group, true, window, cx);
            view::wrap_group_header_and_first_item(header, item_element)
        } else {
            item_element
        };
        return view::maybe_with_editing_backdrop(thread_view, entry_ix, combined, cx);
    }

    if let AgentThreadEntry::ToolCall(tool_call) = entry {
        let pending_ids = collect_pending_permission_tool_ids(thread);
        if is_completed_groupable_tool(tool_call, &pending_ids, cx) {
            let rendered = render_compact_member(
                thread_view,
                entry_ix,
                entries.len(),
                entry,
                false,
                window,
                cx,
            );
            return view::maybe_with_editing_backdrop(thread_view, entry_ix, rendered, cx);
        }
    }

    thread_view.render_entry(entry_ix, entries.len(), entry, window, cx)
}

fn render_compact_member(
    thread_view: &ThreadView,
    entry_ix: usize,
    total_entries: usize,
    entry: &AgentThreadEntry,
    in_group: bool,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    match entry {
        AgentThreadEntry::ToolCall(tool_call) => {
            let is_open = thread_view
                .entry_view_state
                .read(cx)
                .is_tool_call_content_visible(tool_call);
            if is_open {
                let full_entry =
                    thread_view.render_entry(entry_ix, total_entries, entry, window, cx);
                view::render_expanded_compact_tool(
                    thread_view,
                    entry_ix,
                    tool_call,
                    full_entry,
                    in_group,
                    cx,
                )
            } else {
                view::render_compact_tool_row(
                    thread_view,
                    entry_ix,
                    tool_call,
                    in_group,
                    window,
                    cx,
                )
            }
        }
        _ => {
            let rendered = thread_view.render_entry(entry_ix, total_entries, entry, window, cx);
            if in_group {
                view::wrap_in_group_rail(thread_view, rendered, cx)
            } else {
                rendered
            }
        }
    }
}

fn collect_pending_permission_tool_ids(thread: &AcpThread) -> HashSet<acp_v2::ToolCallId> {
    let mut ids = HashSet::default();
    for request in thread.pending_permission_requests() {
        if let Some(tool_call_id) = request.legacy_tool_call_id() {
            ids.insert(tool_call_id.clone());
        } else if let Some(generic) = request.generic_request()
            && let Some(acp_v2::RequestPermissionSubject::ToolCall(subject)) =
                generic.subject.as_ref()
        {
            ids.insert(subject.tool_call.tool_call_id.clone());
        }
    }
    ids
}
