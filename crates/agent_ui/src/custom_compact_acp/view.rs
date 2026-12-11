use std::path::PathBuf;

use acp_thread::{AssistantMessage, AssistantMessageChunk, ToolCall, ToolCallStatus};
use agent_client_protocol::v2::schema as acp_v2;
use file_icons::FileIcons;
use gpui::{AnyElement, CursorStyle, Empty, IntoElement, SharedString, Window, div, px};
use markdown::{MarkdownFont, MarkdownStyle};
use ui::{
    ActiveTheme as _, Color, Context, FluentBuilder as _, Icon, IconName, IconSize,
    InteractiveElement as _, Label, LabelCommon as _, LabelSize, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, VisibleOnHover as _, h_flex, v_flex,
};

use crate::conversation_view::ThreadView;

use super::grouper::ToolGroupRun;
use super::policy::{
    can_expand_compact_tool, compact_tool_header_for_call, needs_compact_collapse_bar,
};
use super::state::format_duration;

pub fn render_group_row(
    thread_view: &ThreadView,
    group: &ToolGroupRun,
    is_expanded: bool,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    let chevron = if is_expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let step_label = group.step_count_label();
    let primary_label = match thread_view.compact_acp.duration_for(&group.key) {
        Some(duration) => format!("Worked for {} · {step_label}", format_duration(duration)),
        None => step_label,
    };
    let breakdown = group.category_counts.format_breakdown();
    let failed_count = group.failed_count;
    let has_unresolved_failure = group.has_unresolved_failure;
    let group_key = group.key.clone();
    let remeasure_range = group.start_index..group.end_index + 1;
    let row_id = SharedString::from(format!("compact-acp-group-{}", group.key.0));

    div()
        .w_full()
        .px_5()
        .py_0p5()
        .child(
            h_flex()
                .id(row_id)
                .w_full()
                .px_2()
                .h(window.line_height() + px(2.0))
                .gap_1p5()
                .items_center()
                .justify_between()
                .rounded_md()
                .cursor(CursorStyle::PointingHand)
                .hover(|style| style.bg(cx.theme().colors().element_hover.opacity(0.6)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.compact_acp.toggle_group(group_key.clone());
                    this.list_state.remeasure_items(remeasure_range.clone());
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_1()
                        .gap_1p5()
                        .items_center()
                        .overflow_hidden()
                        .child(
                            Icon::new(chevron)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(thread_view.tool_name_font_size())
                                .text_color(if is_expanded {
                                    cx.theme().colors().text
                                } else {
                                    cx.theme().colors().text_muted
                                })
                                .child(primary_label),
                        )
                        .when_some(breakdown, |this, breakdown| {
                            this.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(thread_view.tool_name_font_size())
                                    .text_color(cx.theme().colors().text_muted.opacity(0.75))
                                    .child(format!("({breakdown})")),
                            )
                        }),
                )
                .when(failed_count > 0, |this| {
                    let failure_label = if failed_count == 1 {
                        "1 failed".to_string()
                    } else {
                        format!("{failed_count} failed")
                    };
                    if has_unresolved_failure {
                        this.child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .child(
                                    Icon::new(IconName::Close)
                                        .size(IconSize::XSmall)
                                        .color(Color::Error),
                                )
                                .child(
                                    Label::new(failure_label)
                                        .size(LabelSize::XSmall)
                                        .color(Color::Error),
                                ),
                        )
                    } else {
                        this.child(
                            h_flex().flex_none().items_center().child(
                                Label::new(failure_label)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            ),
                        )
                    }
                }),
        )
        .into_any_element()
}

pub fn render_compact_tool_row(
    thread_view: &ThreadView,
    entry_ix: usize,
    tool_call: &ToolCall,
    in_group: bool,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    let workspace_roots: Vec<PathBuf> = thread_view
        .thread
        .read(cx)
        .project()
        .read(cx)
        .worktrees(cx)
        .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
        .collect();
    let header_text = compact_tool_header_for_call(tool_call, &workspace_roots, cx);
    let expandable = can_expand_compact_tool(tool_call, cx);
    let failed = matches!(tool_call.status(), ToolCallStatus::Failed);
    let rejected_or_canceled = matches!(
        tool_call.status(),
        ToolCallStatus::Rejected | ToolCallStatus::Canceled
    );
    let row_group_name = SharedString::from(format!("compact-tool-row-group-{entry_ix}"));
    let row_id = SharedString::from(format!("compact-tool-row-{entry_ix}"));
    let tool_icon = render_compact_tool_icon(thread_view, tool_call, cx);

    let row = h_flex()
        .id(row_id)
        .group(row_group_name.clone())
        .w_full()
        .map(|this| {
            if in_group {
                this.h(window.line_height()).px_1p5().rounded_sm()
            } else {
                this.h(window.line_height() + px(2.0)).px_2().rounded_md()
            }
        })
        .gap_1p5()
        .items_center()
        .justify_between()
        .when(expandable, |this| {
            let tool_call_id = tool_call.id.clone();
            let hover_bg =
                cx.theme()
                    .colors()
                    .element_hover
                    .opacity(if in_group { 0.5 } else { 0.6 });
            this.cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.entry_view_state.update(cx, |state, _cx| {
                        state.toggle_tool_call_expansion(&tool_call_id);
                    });
                    this.materialize_tool_call_views(entry_ix, window, cx);
                    this.refresh_thread_search(window, cx);
                    this.list_state.remeasure_items(entry_ix..entry_ix + 1);
                    cx.notify();
                }))
        })
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .items_center()
                .overflow_hidden()
                .child(div().flex_none().child(tool_icon))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(thread_view.tool_name_font_size())
                        .text_color(cx.theme().colors().text_muted)
                        .child(header_text),
                ),
        )
        .child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .when(failed, |this| {
                    this.child(
                        Icon::new(IconName::Close)
                            .size(IconSize::XSmall)
                            .color(Color::Error),
                    )
                })
                .when(rejected_or_canceled, |this| {
                    this.child(
                        Icon::new(IconName::XCircle)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                })
                .when(expandable, |this| {
                    if in_group {
                        this.child(
                            div().visible_on_hover(row_group_name).child(
                                Icon::new(IconName::ChevronDown)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            ),
                        )
                    } else {
                        this.child(
                            div().opacity(0.65).child(
                                Icon::new(IconName::ChevronRight)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            ),
                        )
                    }
                }),
        );

    if in_group {
        wrap_in_group_rail(thread_view, row.into_any_element(), cx)
    } else {
        div().w_full().px_5().py_0p5().child(row).into_any_element()
    }
}

pub fn render_compact_narration(
    thread_view: &ThreadView,
    entry_ix: usize,
    message: &AssistantMessage,
    in_group: bool,
    window: &Window,
    cx: &Context<ThreadView>,
) -> AnyElement {
    let markdown_style = if in_group {
        MarkdownStyle::themed(MarkdownFont::Agent, window, cx)
    } else {
        let mut style = MarkdownStyle::themed(MarkdownFont::Agent, window, cx).with_muted_text(cx);
        let font_size = thread_view.tool_name_font_size();
        style.base_text_style.font_size = font_size.into();
        style.container_style.text.font_size = Some(font_size.into());
        style.inline_code.font_size = Some(font_size.into());
        style
    };
    let label_color = if in_group {
        Color::Default
    } else {
        Color::Muted
    };
    let label_size = if in_group {
        LabelSize::Default
    } else {
        LabelSize::Small
    };

    let mut rendered_chunks: Vec<AnyElement> = Vec::new();
    for (chunk_ix, chunk) in message.chunks.iter().enumerate() {
        match chunk {
            AssistantMessageChunk::Message { block, .. } => {
                if !block.visible_content(cx) {
                    continue;
                }
                let block_elements: Vec<AnyElement> = block
                    .blocks()
                    .filter(|content| content.visible_content(cx))
                    .filter_map(|content| {
                        if let Some(markdown) = content.markdown() {
                            Some(
                                thread_view
                                    .render_markdown(markdown.clone(), markdown_style.clone(), cx)
                                    .into_any_element(),
                            )
                        } else if let Some(link) = content.resource_link() {
                            Some(
                                Label::new(link.name.clone())
                                    .size(label_size)
                                    .color(label_color)
                                    .into_any_element(),
                            )
                        } else if let Some((resource, _)) = content.embedded_resource() {
                            let uri = match &resource.resource {
                                acp_v2::EmbeddedResourceResource::TextResourceContents(text) => {
                                    text.uri.clone()
                                }
                                acp_v2::EmbeddedResourceResource::BlobResourceContents(blob) => {
                                    blob.uri.clone()
                                }
                                _ => return None,
                            };
                            Some(
                                Label::new(uri)
                                    .size(label_size)
                                    .color(label_color)
                                    .into_any_element(),
                            )
                        } else {
                            None
                        }
                    })
                    .collect();

                if !block_elements.is_empty() {
                    rendered_chunks.push(
                        v_flex()
                            .id(("compact-narration-chunk", chunk_ix))
                            .w_full()
                            .gap_1p5()
                            .children(block_elements)
                            .into_any_element(),
                    );
                }
            }
            AssistantMessageChunk::Thought { block, .. } => {
                if block.visible_content(cx) {
                    rendered_chunks.push(
                        thread_view.render_thinking_block(entry_ix, chunk_ix, block, window, cx),
                    );
                }
            }
        }
    }

    if rendered_chunks.is_empty() {
        return render_empty();
    }

    let focus_handle = thread_view
        .entry_view_state
        .read(cx)
        .entry(entry_ix)
        .and_then(|entry| entry.focus_handle(cx));

    let body = v_flex()
        .w_full()
        .py_1()
        .px_1p5()
        .gap_1p5()
        .children(rendered_chunks)
        .when_some(focus_handle, |this, handle| this.track_focus(&handle))
        .into_any_element();

    if in_group {
        wrap_in_group_rail(thread_view, body, cx)
    } else {
        wrap_in_live_narration_rail(thread_view, body, cx)
    }
}

pub fn render_expanded_compact_tool(
    thread_view: &ThreadView,
    entry_ix: usize,
    tool_call: &ToolCall,
    rendered_entry: AnyElement,
    in_group: bool,
    cx: &Context<ThreadView>,
) -> AnyElement {
    let content = if needs_compact_collapse_bar(tool_call, cx) {
        let tool_call_id = tool_call.id.clone();
        let collapse_button_id = SharedString::from(format!("compact-tool-collapse-{entry_ix}"));

        v_flex()
            .w_full()
            .child(rendered_entry)
            .child(
                div().w_full().px_5().pb_1().child(
                    h_flex()
                        .id(collapse_button_id)
                        .w_full()
                        .px_2()
                        .py_0p5()
                        .gap_1()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .border_1()
                        .border_color(thread_view.tool_card_border_color(cx))
                        .cursor(CursorStyle::PointingHand)
                        .hover(|style| style.bg(cx.theme().colors().element_hover.opacity(0.6)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.entry_view_state.update(cx, |state, _cx| {
                                state.collapse_tool_call(&tool_call_id);
                            });
                            this.refresh_thread_search(window, cx);
                            this.list_state.remeasure_items(entry_ix..entry_ix + 1);
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::ChevronUp)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            Label::new("Collapse")
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        ),
                ),
            )
            .into_any_element()
    } else {
        rendered_entry
    };

    if in_group {
        wrap_in_group_rail(thread_view, content, cx)
    } else {
        content
    }
}

pub fn wrap_in_group_rail(
    thread_view: &ThreadView,
    child: AnyElement,
    cx: &Context<ThreadView>,
) -> AnyElement {
    div()
        .w_full()
        .pl_7()
        .pr_5()
        .child(
            div()
                .w_full()
                .pl_2p5()
                .border_l_1()
                .border_color(thread_view.tool_card_border_color(cx).opacity(0.6))
                .child(child),
        )
        .into_any_element()
}

fn wrap_in_live_narration_rail(
    thread_view: &ThreadView,
    child: AnyElement,
    cx: &Context<ThreadView>,
) -> AnyElement {
    div()
        .w_full()
        .pl_7()
        .pr_5()
        .py_0p5()
        .child(
            div()
                .w_full()
                .pl_2p5()
                .border_l_1()
                .border_color(thread_view.tool_card_border_color(cx).opacity(0.45))
                .child(child),
        )
        .into_any_element()
}

pub fn wrap_final_response_spacing(child: AnyElement) -> AnyElement {
    div().w_full().pt_3().child(child).into_any_element()
}

pub fn wrap_group_header_and_first_item(header: AnyElement, first_item: AnyElement) -> AnyElement {
    v_flex()
        .w_full()
        .child(header)
        .child(first_item)
        .into_any_element()
}

pub fn maybe_with_editing_backdrop(
    thread_view: &ThreadView,
    entry_ix: usize,
    element: AnyElement,
    cx: &Context<ThreadView>,
) -> AnyElement {
    if let Some(editing_index) = thread_view.editing_message
        && editing_index < entry_ix
    {
        if thread_view.parent_session_id.is_some() {
            return element;
        }
        let backdrop = div()
            .id(("compact-backdrop", entry_ix))
            .size_full()
            .absolute()
            .inset_0()
            .bg(cx.theme().colors().panel_background)
            .opacity(0.8)
            .block_mouse_except_scroll();

        div()
            .relative()
            .child(element)
            .child(backdrop)
            .into_any_element()
    } else {
        element
    }
}

pub fn render_empty() -> AnyElement {
    Empty.into_any_element()
}

fn render_compact_tool_icon(
    thread_view: &ThreadView,
    tool_call: &ToolCall,
    cx: &Context<ThreadView>,
) -> AnyElement {
    let has_location = tool_call.locations.len() == 1;
    let is_file_edit = matches!(tool_call.kind(), acp_v2::ToolKind::Edit) && has_location;

    if is_file_edit {
        if let Some(icon_path) = FileIcons::get_icon(&tool_call.locations[0].path, cx) {
            return Icon::from_path(icon_path)
                .size(IconSize::Small)
                .color(Color::Muted)
                .into_any_element();
        }
        return Icon::new(IconName::ToolPencil)
            .size(IconSize::Small)
            .color(Color::Muted)
            .into_any_element();
    }

    if tool_call.is_subagent() {
        return Icon::new(thread_view.agent_icon)
            .size(IconSize::Small)
            .color(Color::Muted)
            .into_any_element();
    }

    let icon_name = match tool_call.kind() {
        acp_v2::ToolKind::Read | acp_v2::ToolKind::Search => IconName::ToolSearch,
        acp_v2::ToolKind::Edit => IconName::ToolPencil,
        acp_v2::ToolKind::Delete => IconName::ToolDeleteFile,
        acp_v2::ToolKind::Move | acp_v2::ToolKind::SwitchMode => IconName::ArrowRightLeft,
        acp_v2::ToolKind::Execute => IconName::ToolTerminal,
        acp_v2::ToolKind::Think => IconName::ToolThink,
        acp_v2::ToolKind::Fetch => IconName::ToolWeb,
        _ => IconName::ToolHammer,
    };

    Icon::new(icon_name)
        .size(IconSize::Small)
        .color(Color::Muted)
        .into_any_element()
}
