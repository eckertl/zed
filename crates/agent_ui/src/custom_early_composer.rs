use std::sync::Arc;
use std::time::Duration;

use agent::ThreadStore;
use agent_client_protocol::v2::schema as acp_v2;
use agent_settings::AgentSettings;
use editor::{AnchorRangeExt, EditorMode, MultiBufferOffset, SizingBehavior, ToOffset};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, Entity, FocusHandle, Focusable,
    SharedString, Subscription, WeakEntity, Window, pulsating_between,
};
use parking_lot::RwLock;
use project::{AgentId, AgentServerStore, Project, ProjectPath, Worktree};
use settings::Settings as _;
use ui::{CommonAnimationExt, TintColor, Tooltip, prelude::*};
use workspace::Workspace;
use zed_actions::agent::Chat;

use crate::conversation_view::ThreadView;
use crate::message_editor::{MessageEditor, MessageEditorEvent, SessionCapabilities};

pub struct HandoffOutcome {
    pub should_auto_submit: bool,
    pub was_focused: bool,
}

pub struct EarlyComposer {
    message_editor: Entity<MessageEditor>,
    agent_display_name: SharedString,
    loading_status: Option<SharedString>,
    pending_submit: bool,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EarlyComposer {
    fn new(
        agent_id: AgentId,
        agent_server_store: &Entity<AgentServerStore>,
        workspace: WeakEntity<Workspace>,
        project: WeakEntity<Project>,
        thread_store: Option<Entity<ThreadStore>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let agent_display_name = agent_server_store
            .read(cx)
            .agent_display_name(&agent_id)
            .unwrap_or_else(|| agent_id.0.clone());

        let placeholder = if agent_display_name.as_ref() == agent::ZED_AGENT_ID.as_ref() {
            format!(
                "Message the {}, @ to include context, / for commands",
                agent_display_name
            )
        } else {
            format!("Message {} — @ to include context", agent_display_name)
        };

        let session_capabilities = Arc::new(RwLock::new(SessionCapabilities::from_acp_commands(
            acp_v2::PromptCapabilities::new()
                .image(acp_v2::PromptImageCapabilities::new())
                .embedded_context(acp_v2::PromptEmbeddedContextCapabilities::new()),
            Vec::new(),
        )));

        let message_editor = cx.new(|cx| {
            MessageEditor::new(
                workspace,
                project,
                thread_store,
                session_capabilities,
                agent_id,
                &placeholder,
                EditorMode::Full {
                    scale_ui_elements_with_buffer_font_size: false,
                    show_active_line_background: false,
                    sizing_behavior: SizingBehavior::Default,
                },
                window,
                cx,
            )
        });

        let subscription = cx.subscribe_in(
            &message_editor,
            window,
            |this, _editor, event: &MessageEditorEvent, window, cx| match event {
                MessageEditorEvent::Send | MessageEditorEvent::SendImmediately => {
                    this.queue_submit(cx);
                }
                MessageEditorEvent::Cancel => {
                    if this.pending_submit {
                        this.cancel_pending_submit(window, cx);
                    }
                }
                MessageEditorEvent::Edited => {
                    cx.notify();
                }
                MessageEditorEvent::Focus
                | MessageEditorEvent::LostFocus
                | MessageEditorEvent::SlashAutocompleteOpened
                | MessageEditorEvent::LocalCommandInvoked(_)
                | MessageEditorEvent::InputAttempted { .. } => {}
            },
        );

        Self {
            message_editor,
            agent_display_name,
            loading_status: None,
            pending_submit: false,
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![subscription],
        }
    }

    fn queue_submit(&mut self, cx: &mut Context<Self>) {
        if self.pending_submit || self.message_editor.read(cx).is_empty(cx) {
            return;
        }
        self.pending_submit = true;
        self.message_editor.update(cx, |editor, cx| {
            editor.set_read_only(true, cx);
        });
        cx.notify();
    }

    fn cancel_pending_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pending_submit {
            return;
        }
        self.pending_submit = false;
        self.message_editor.update(cx, |editor, cx| {
            editor.set_read_only(false, cx);
        });
        self.message_editor.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn clear_pending_submit(&mut self, cx: &mut Context<Self>) {
        if !self.pending_submit {
            return;
        }
        self.pending_submit = false;
        self.message_editor.update(cx, |editor, cx| {
            editor.set_read_only(false, cx);
        });
        cx.notify();
    }

    fn has_content(&self, cx: &App) -> bool {
        self.pending_submit || !self.message_editor.read(cx).is_empty(cx)
    }

    fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.message_editor.focus_handle(cx).is_focused(window)
            || self.focus_handle.contains_focused(window, cx)
    }
}

impl Focusable for EarlyComposer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.message_editor.focus_handle(cx)
    }
}

impl Render for EarlyComposer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor_bg_color = cx.theme().colors().editor_background;
        let max_content_width = AgentSettings::get_global(cx).max_content_width;
        let is_editor_empty = self.message_editor.read(cx).is_empty(cx);
        let pending_submit = self.pending_submit;

        let status_text: SharedString = if pending_submit {
            match &self.loading_status {
                Some(status) => format!("{status} · Queued to send").into(),
                None => format!(
                    "Queued — sending once {} is ready…",
                    self.agent_display_name
                )
                .into(),
            }
        } else {
            self.loading_status
                .clone()
                .unwrap_or_else(|| format!("Loading {}…", self.agent_display_name).into())
        };

        let status_indicator = h_flex()
            .min_w_0()
            .gap_1p5()
            .items_center()
            .child(
                Icon::new(IconName::LoadCircle)
                    .size(IconSize::Small)
                    .color(if pending_submit {
                        Color::Accent
                    } else {
                        Color::Muted
                    })
                    .with_rotate_animation(3),
            )
            .child(
                Label::new(status_text)
                    .size(LabelSize::Small)
                    .color(if pending_submit {
                        Color::Accent
                    } else {
                        Color::Muted
                    })
                    .with_animation(
                        "early-composer-loading-status",
                        Animation::new(Duration::from_secs(2))
                            .repeat()
                            .with_easing(pulsating_between(0.45, 0.85)),
                        |label, delta| label.alpha(delta),
                    ),
            );

        let action_button = if pending_submit {
            IconButton::new("cancel-early-submit", IconName::Stop)
                .icon_color(Color::Error)
                .style(ButtonStyle::Tinted(TintColor::Error))
                .tooltip(|_window, cx| {
                    Tooltip::for_action("Cancel Queued Message", &editor::actions::Cancel, cx)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cancel_pending_submit(window, cx);
                }))
                .into_any_element()
        } else {
            IconButton::new("queue-early-message", IconName::QueueMessage)
                .style(ButtonStyle::Filled)
                .map(|this| {
                    if is_editor_empty {
                        this.disabled(true).icon_color(Color::Muted)
                    } else {
                        this.icon_color(Color::Accent)
                    }
                })
                .tooltip(move |_window, cx| {
                    if is_editor_empty {
                        Tooltip::for_action("Type to Queue", &Chat, cx)
                    } else {
                        Tooltip::for_action("Queue Message (Sends When Ready)", &Chat, cx)
                    }
                })
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.queue_submit(cx);
                }))
                .into_any_element()
        };

        v_flex()
            .key_context("AcpThread")
            .track_focus(&self.focus_handle)
            .flex_1()
            .size_full()
            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| {
                if this.pending_submit {
                    this.cancel_pending_submit(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|this, _: &editor::actions::Cancel, window, cx| {
                    if this.pending_submit {
                        this.cancel_pending_submit(window, cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .child(
                h_flex()
                    .py_2()
                    .bg(editor_bg_color)
                    .justify_center()
                    .flex_1()
                    .size_full()
                    .child(
                        v_flex()
                            .when_some(max_content_width, |this, max_w| this.flex_basis(max_w))
                            .when(max_content_width.is_none(), |this| this.w_full())
                            .min_w_0()
                            .h_full()
                            .px_2()
                            .flex_shrink_1()
                            .flex_grow_0()
                            .justify_between()
                            .gap_2()
                            .child(
                                v_flex()
                                    .relative()
                                    .w_full()
                                    .min_h_0()
                                    .flex_1()
                                    .pt_1()
                                    .pr_2p5()
                                    .child(self.message_editor.clone()),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .flex_none()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(status_indicator)
                                    .child(action_button),
                            ),
                    ),
            )
    }
}

pub fn maybe_new(
    is_new_thread: bool,
    is_loading: bool,
    agent_id: AgentId,
    agent_server_store: &Entity<AgentServerStore>,
    workspace: WeakEntity<Workspace>,
    project: WeakEntity<Project>,
    thread_store: Option<Entity<ThreadStore>>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<EarlyComposer>> {
    if !is_new_thread || !is_loading {
        return None;
    }
    Some(cx.new(|cx| {
        EarlyComposer::new(
            agent_id,
            agent_server_store,
            workspace,
            project,
            thread_store,
            window,
            cx,
        )
    }))
}

pub fn set_loading_status(
    composer: &Option<Entity<EarlyComposer>>,
    status: Option<SharedString>,
    cx: &mut App,
) {
    if let Some(composer) = composer {
        composer.update(cx, |composer, cx| {
            composer.loading_status = status;
            cx.notify();
        });
    }
}

pub fn on_loading_interrupted(composer: &Option<Entity<EarlyComposer>>, cx: &mut App) {
    if let Some(composer) = composer {
        composer.update(cx, |composer, cx| {
            composer.clear_pending_submit(cx);
        });
    }
}

pub fn has_content(composer: &Option<Entity<EarlyComposer>>, cx: &App) -> bool {
    composer
        .as_ref()
        .is_some_and(|composer| composer.read(cx).has_content(cx))
}

pub fn is_focused(composer: &Option<Entity<EarlyComposer>>, window: &Window, cx: &App) -> bool {
    composer
        .as_ref()
        .is_some_and(|composer| composer.read(cx).is_focused(window, cx))
}

pub fn activation_focus_handle(
    composer: &Option<Entity<EarlyComposer>>,
    is_loading: bool,
    cx: &App,
) -> Option<FocusHandle> {
    if !is_loading {
        return None;
    }
    composer
        .as_ref()
        .map(|composer| composer.read(cx).focus_handle(cx))
}

pub fn insert_dragged_files(
    composer: &Option<Entity<EarlyComposer>>,
    is_loading: bool,
    paths: Vec<ProjectPath>,
    added_worktrees: Vec<Entity<Worktree>>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if !is_loading {
        return false;
    }
    let Some(composer) = composer else {
        return false;
    };
    let message_editor = composer.read(cx).message_editor.clone();
    message_editor.update(cx, |editor, cx| {
        editor.insert_dragged_files(paths, added_worktrees, window, cx);
        editor.focus_handle(cx).focus(window, cx);
    });
    true
}

pub fn render(composer: &Entity<EarlyComposer>) -> AnyElement {
    composer.clone().into_any_element()
}

/// Transfers any user-typed prompt (text, mentions, images, and cursor/selection)
/// from `composer` into `thread_view`'s message editor and drops `composer`.
pub fn handoff_to_thread_view(
    composer: &mut Option<Entity<EarlyComposer>>,
    thread_view: &Entity<ThreadView>,
    window: &mut Window,
    cx: &mut App,
) -> HandoffOutcome {
    let Some(composer) = composer.take() else {
        return HandoffOutcome {
            should_auto_submit: false,
            was_focused: false,
        };
    };

    let (early_editor, pending_submit, was_focused) = {
        let composer = composer.read(cx);
        (
            composer.message_editor.clone(),
            composer.pending_submit,
            composer.is_focused(window, cx),
        )
    };

    let raw_text = early_editor.read(cx).text(cx);
    if raw_text.is_empty() {
        return HandoffOutcome {
            should_auto_submit: false,
            was_focused,
        };
    }

    let (selection_start, selection_end, selection_reversed, last_crease_end) = {
        let editor = early_editor.read(cx).editor().read(cx);
        let buffer_snapshot = editor.buffer().read(cx).snapshot(cx);
        let newest = editor.selections.newest_anchor();
        let start = newest.start.to_offset(&buffer_snapshot).0;
        let end = newest.end.to_offset(&buffer_snapshot).0;
        let crease_snapshot = editor.display_map.read(cx).crease_snapshot();
        let last_crease_end = crease_snapshot
            .creases()
            .map(|(_, crease)| crease.range().to_offset(&buffer_snapshot).end.0)
            .max();
        (start, end, newest.reversed, last_crease_end)
    };

    let blocks_with_mentions = if let Some(last_crease_end) = last_crease_end {
        let mut blocks = early_editor.read(cx).draft_content_blocks_snapshot(cx);
        preserve_surrounding_whitespace(&mut blocks, &raw_text, last_crease_end);
        (!blocks.is_empty()).then_some(blocks)
    } else {
        None
    };

    let target_editor = thread_view.read(cx).message_editor.clone();
    target_editor.update(cx, |editor, cx| {
        if let Some(blocks) = blocks_with_mentions {
            editor.set_message(blocks, window, cx);
        } else {
            editor.editor().update(cx, |inner, cx| {
                inner.set_text(raw_text, window, cx);
            });
        }

        editor.editor().update(cx, |inner, cx| {
            let snapshot = inner.buffer().read(cx).snapshot(cx);
            let start = snapshot.clip_offset(MultiBufferOffset(selection_start), text::Bias::Left);
            let end = snapshot.clip_offset(MultiBufferOffset(selection_end), text::Bias::Left);
            let range = if selection_reversed {
                end..start
            } else {
                start..end
            };
            inner.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([range]);
            });
        });
    });

    HandoffOutcome {
        should_auto_submit: pending_submit && !target_editor.read(cx).is_empty(cx),
        was_focused,
    }
}

fn preserve_surrounding_whitespace(
    blocks: &mut Vec<acp_v2::ContentBlock>,
    raw_text: &str,
    last_crease_end: usize,
) {
    let leading_whitespace_len = raw_text
        .char_indices()
        .find(|(_, ch)| !ch.is_whitespace())
        .map_or(raw_text.len(), |(index, _)| index);
    if leading_whitespace_len > 0 {
        let leading_whitespace = &raw_text[..leading_whitespace_len];
        match blocks.first_mut() {
            Some(acp_v2::ContentBlock::Text(text_content)) => {
                text_content.text.insert_str(0, leading_whitespace);
            }
            _ => {
                blocks.insert(
                    0,
                    acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                        leading_whitespace.to_owned(),
                    )),
                );
            }
        }
    }

    let tail = raw_text.get(last_crease_end..).unwrap_or("");
    let trailing_whitespace = &tail[tail.trim_end().len()..];
    if !trailing_whitespace.is_empty() {
        match blocks.last_mut() {
            Some(acp_v2::ContentBlock::Text(text_content)) => {
                text_content.text.push_str(trailing_whitespace);
            }
            _ => {
                blocks.push(acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                    trailing_whitespace.to_owned(),
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::Arc;

    use acp_thread::{AgentConnection, StubAgentConnection};
    use agent_client_protocol::v2::schema as acp_v2;
    use agent_servers::{AgentServer, AgentServerDelegate};
    use anyhow::anyhow;
    use editor::ToOffset;
    use fs::FakeFs;
    use futures::channel::oneshot;
    use gpui::{App, AppContext as _, Entity, Focusable, Task, TestAppContext, VisualTestContext};
    use parking_lot::Mutex;
    use project::{AgentId, Project};
    use workspace::Workspace;
    use zed_actions::agent::Chat;

    use crate::{
        Agent, AgentConnectionStore, AgentThreadSource, ConversationView, test_support::init_test,
    };

    struct GatedAgentServer {
        outcomes: Arc<Mutex<VecDeque<oneshot::Receiver<anyhow::Result<StubAgentConnection>>>>>,
    }

    impl GatedAgentServer {
        fn new() -> (
            Self,
            Arc<Mutex<VecDeque<oneshot::Receiver<anyhow::Result<StubAgentConnection>>>>>,
        ) {
            let outcomes = Arc::new(Mutex::new(VecDeque::new()));
            (
                Self {
                    outcomes: outcomes.clone(),
                },
                outcomes,
            )
        }
    }

    impl AgentServer for GatedAgentServer {
        fn logo(&self) -> ui::IconName {
            ui::IconName::ZedAgent
        }

        fn agent_id(&self) -> AgentId {
            "Antigravity".into()
        }

        fn connect(
            &self,
            _delegate: AgentServerDelegate,
            _project: Entity<Project>,
            cx: &mut App,
        ) -> Task<anyhow::Result<Rc<dyn AgentConnection>>> {
            let rx = self.outcomes.lock().pop_front();
            cx.spawn(async move |_| {
                let rx = rx.ok_or_else(|| anyhow!("no scripted connect outcome"))?;
                let connection = rx.await.map_err(|_| anyhow!("connect gate dropped"))??;
                Ok(Rc::new(connection) as Rc<dyn AgentConnection>)
            })
        }

        fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
            self
        }
    }

    async fn setup_gated_conversation(
        server: GatedAgentServer,
        resume_session_id: Option<acp_v2::SessionId>,
        cx: &mut TestAppContext,
    ) -> (Entity<ConversationView>, &mut VisualTestContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let project = Project::test(fs, [], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
        let connection_store = cx.new(|cx| AgentConnectionStore::new(project.clone(), cx));
        let conversation_view = cx.update(|window, cx| {
            let view = cx.new(|cx| {
                ConversationView::new(
                    Rc::new(server),
                    connection_store,
                    Agent::Custom {
                        id: "Antigravity".into(),
                    },
                    resume_session_id,
                    None,
                    None,
                    None,
                    None,
                    workspace.downgrade(),
                    project,
                    None,
                    AgentThreadSource::AgentPanel,
                    window,
                    cx,
                )
            });
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_center(
                    Box::new(cx.new(|cx| TestConversationItem {
                        view: view.clone(),
                        focus_handle: cx.focus_handle(),
                    })),
                    window,
                    cx,
                );
            });
            view
        });
        cx.run_until_parked();
        (conversation_view, cx)
    }

    struct TestConversationItem {
        view: Entity<ConversationView>,
        focus_handle: gpui::FocusHandle,
    }

    impl gpui::EventEmitter<()> for TestConversationItem {}

    impl gpui::Focusable for TestConversationItem {
        fn focus_handle(&self, _cx: &App) -> gpui::FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl workspace::Item for TestConversationItem {
        type Event = ();
        fn tab_content_text(&self, _detail: usize, _cx: &App) -> gpui::SharedString {
            "Test".into()
        }
    }

    impl gpui::Render for TestConversationItem {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl ui::IntoElement {
            self.view.clone()
        }
    }

    #[gpui::test]
    async fn test_early_composer_transfers_draft_cursor_and_focus_on_connect(
        cx: &mut TestAppContext,
    ) {
        let (server, outcomes) = GatedAgentServer::new();
        let (tx, rx) = oneshot::channel();
        outcomes.lock().push_back(rx);

        let (view, cx) = setup_gated_conversation(server, None, cx).await;

        view.update_in(cx, |view, window, cx| {
            assert!(view.is_loading());
            assert!(view.active_thread().is_none());
            assert!(!view.has_early_composer_content(cx));
            view.activation_focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        cx.simulate_input("Fix the bug ");
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            assert!(view.is_loading());
            assert!(view.has_early_composer_content(cx));
        });

        let connection = StubAgentConnection::new();
        assert!(tx.send(Ok(connection)).is_ok());
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            assert!(!view.is_loading());
            assert!(!view.has_early_composer_content(cx));
            let active = view.active_thread().expect("thread should be connected");
            let message_editor = active.read(cx).message_editor.read(cx);
            assert_eq!(message_editor.text(cx), "Fix the bug ");

            let inner = message_editor.editor().read(cx);
            let snapshot = inner.buffer().read(cx).snapshot(cx);
            let cursor = inner
                .selections
                .newest_anchor()
                .head()
                .to_offset(&snapshot)
                .0;
            assert_eq!(cursor, "Fix the bug ".len());
        });

        view.update_in(cx, |view, window, cx| {
            let active = view.active_thread().expect("thread should be connected");
            assert!(
                active
                    .read(cx)
                    .message_editor
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });
    }

    #[gpui::test]
    async fn test_early_composer_queues_and_auto_submits_on_connect(cx: &mut TestAppContext) {
        let (server, outcomes) = GatedAgentServer::new();
        let (tx, rx) = oneshot::channel();
        outcomes.lock().push_back(rx);

        let (view, cx) = setup_gated_conversation(server, None, cx).await;

        view.update_in(cx, |view, window, cx| {
            view.activation_focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        cx.simulate_input("Hello Antigravity");
        cx.dispatch_action(Chat);
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            assert!(view.is_loading());
            assert!(view.has_early_composer_content(cx));
        });

        let connection = StubAgentConnection::new();
        connection.set_next_prompt_action(|thread, cx| {
            thread.upsert_assistant_message(
                acp_v2::AgentMessage::new("reply-1").content(vec!["Hi there!".into()]),
                cx,
            )
        });
        assert!(tx.send(Ok(connection)).is_ok());
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            let active = view.active_thread().expect("thread should be connected");
            let thread = active.read(cx).thread.read(cx);
            let markdown = thread.to_markdown(cx);
            assert!(
                markdown.contains("Hello Antigravity") && markdown.contains("Hi there!"),
                "queued message should be submitted once connected; got: {markdown}"
            );
            assert!(active.read(cx).message_editor.read(cx).is_empty(cx));
        });
    }

    #[gpui::test]
    async fn test_early_composer_cancel_queued_submit_allows_editing(cx: &mut TestAppContext) {
        let (server, outcomes) = GatedAgentServer::new();
        let (tx, rx) = oneshot::channel();
        outcomes.lock().push_back(rx);

        let (view, cx) = setup_gated_conversation(server, None, cx).await;

        view.update_in(cx, |view, window, cx| {
            view.activation_focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        cx.simulate_input("Draft");
        cx.dispatch_action(Chat);
        cx.run_until_parked();

        // Cancel the queued submit and append more text.
        cx.dispatch_action(editor::actions::Cancel);
        cx.run_until_parked();
        cx.simulate_input(" updated");
        cx.run_until_parked();

        assert!(tx.send(Ok(StubAgentConnection::new())).is_ok());
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            let active = view.active_thread().expect("thread should be connected");
            assert!(
                active.read(cx).thread.read(cx).entries().is_empty(),
                "canceled submission must not auto-send"
            );
            assert_eq!(
                active.read(cx).message_editor.read(cx).text(cx),
                "Draft updated"
            );
        });
    }

    #[gpui::test]
    async fn test_early_composer_preserves_draft_across_load_error_and_retry(
        cx: &mut TestAppContext,
    ) {
        let (server, outcomes) = GatedAgentServer::new();
        let (tx_fail, rx_fail) = oneshot::channel();
        let (tx_ok, rx_ok) = oneshot::channel();
        {
            let mut queue = outcomes.lock();
            queue.push_back(rx_fail);
            queue.push_back(rx_ok);
        }

        let (view, cx) = setup_gated_conversation(server, None, cx).await;

        view.update_in(cx, |view, window, cx| {
            view.activation_focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        cx.simulate_input("Keep this draft");
        cx.dispatch_action(Chat);
        cx.run_until_parked();

        // First connection attempt fails.
        assert!(tx_fail.send(Err(anyhow!("failed to start server"))).is_ok());
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            assert!(!view.is_loading());
            assert!(view.has_early_composer_content(cx));
        });

        // Retry succeeds: draft should be preserved and NOT auto-submitted after an error.
        view.update_in(cx, |view, window, cx| {
            view.retry_connection(window, cx);
        });
        assert!(tx_ok.send(Ok(StubAgentConnection::new())).is_ok());
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            let active = view
                .active_thread()
                .expect("thread should connect on retry");
            assert!(active.read(cx).thread.read(cx).entries().is_empty());
            assert_eq!(
                active.read(cx).message_editor.read(cx).text(cx),
                "Keep this draft"
            );
        });
    }

    #[gpui::test]
    async fn test_resumed_thread_does_not_use_early_composer(cx: &mut TestAppContext) {
        let (server, outcomes) = GatedAgentServer::new();
        let (_tx, rx) = oneshot::channel();
        outcomes.lock().push_back(rx);

        let (view, cx) =
            setup_gated_conversation(server, Some(acp_v2::SessionId::new("existing-1")), cx).await;

        view.read_with(cx, |view, cx| {
            assert!(view.is_loading());
            assert!(!view.has_early_composer_content(cx));
            assert_eq!(view.activation_focus_handle(cx), view.focus_handle(cx));
        });
    }
}
