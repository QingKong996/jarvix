use super::*;
use jarvix_transport::{GoalStatus, TurnEventKind};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
enum GoalIdleOutcome {
    Met,
    Paused(Option<String>),
}

#[derive(Default)]
struct SessionNotify {
    goal_outcome: Option<GoalIdleOutcome>,
    suppress_next_idle: bool,
    last_ask_id: Option<u64>,
}

pub(super) struct NotifyTracker {
    window_focused: bool,
    sessions: HashMap<String, SessionNotify>,
    tx: mpsc::UnboundedSender<NotificationEffect>,
    rx: Option<mpsc::UnboundedReceiver<NotificationEffect>>,
}

impl NotifyTracker {
    pub(super) fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            window_focused: true,
            sessions: HashMap::new(),
            tx,
            rx: Some(rx),
        }
    }

    pub(super) fn take_receiver(&mut self) -> Option<mpsc::UnboundedReceiver<NotificationEffect>> {
        self.rx.take()
    }

    pub(super) fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
    }

    pub(super) fn window_focused(&self) -> bool {
        self.window_focused
    }

    pub(super) fn forget(&mut self, id: &str) {
        self.sessions.remove(id);
        self.emit(NotificationEffect::Close(id.to_owned()));
    }

    pub(super) fn mark_manual_goal_change(&mut self, id: &str, stopped_review: bool) {
        let entry = self.sessions.entry(id.to_owned()).or_default();
        entry.goal_outcome = None;
        if stopped_review {
            entry.suppress_next_idle = true;
        }
    }

    pub(super) fn close(&self, id: &str) {
        self.emit(NotificationEffect::Close(id.to_owned()));
    }

    fn emit(&self, effect: NotificationEffect) {
        let _ = self.tx.send(effect);
    }
}

pub(super) struct EventContext {
    was_reviewing: bool,
    turn_applicable: bool,
}

fn truncate_single_line(text: &str, max_chars: usize) -> String {
    let first = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    if first.chars().count() <= max_chars {
        first.to_owned()
    } else {
        let take = max_chars.saturating_sub(1);
        format!("{}…", first.chars().take(take).collect::<String>())
    }
}

impl Hub {
    pub(super) fn is_background_or_unfocused(&self, session_id: &str) -> bool {
        !self.notify.window_focused()
            || matches!(self.state.overlay, Some(Overlay::Settings { .. }))
            || self.state.focused.as_deref() != Some(session_id)
    }

    pub(super) fn close_visible_notification(&self) {
        if !self.notify.window_focused()
            || matches!(self.state.overlay, Some(Overlay::Settings { .. }))
        {
            return;
        }
        if let Some(id) = self.state.focused.as_deref() {
            self.notify.close(id);
        }
    }

    fn notification_title(&self, session_id: &str) -> String {
        let Some(session) = self.state.sessions.get(session_id) else {
            return "Jarvix".into();
        };
        let raw = session
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                session
                    .main
                    .transcript
                    .0
                    .iter()
                    .find_map(|block| match block.as_ref() {
                        Block::User(body) => {
                            let trimmed = body.trim();
                            (!trimmed.is_empty()).then_some(trimmed)
                        }
                        _ => None,
                    })
            })
            .or_else(|| {
                self.state
                    .projects
                    .iter()
                    .find(|p| p.info.project.id.as_str() == session.project)
                    .map(|p| p.info.project.name.as_str())
                    .filter(|name| !name.trim().is_empty())
            })
            .unwrap_or("Jarvix");
        truncate_single_line(raw, 64)
    }

    fn push_notification(&self, session_id: &str, body: String) {
        if !self.state.desktop_notifications || !self.is_background_or_unfocused(session_id) {
            return;
        }
        let title = self.notification_title(session_id);
        self.notify
            .emit(NotificationEffect::Show(DesktopNotification {
                id: session_id.to_owned(),
                session_id: session_id.to_owned(),
                title,
                body,
            }));
    }

    pub(super) fn before_route(&self, item: &IdentifiedEvent) -> EventContext {
        let Some(session) = self.state.sessions.get(&item.session_id) else {
            return EventContext {
                was_reviewing: false,
                turn_applicable: false,
            };
        };
        let turn_applicable = match &item.event {
            Event::Turn(turn) => {
                session.main.turn.is_none_or(|id| id == turn.turn_id)
                    || matches!(turn.kind, TurnEventKind::Started)
            }
            _ => false,
        };
        EventContext {
            was_reviewing: session.reviewing_turn.is_some(),
            turn_applicable,
        }
    }

    pub(super) fn after_route(&mut self, item: &IdentifiedEvent, ctx: EventContext) {
        let id = item.session_id.as_str();
        if !self.state.sessions.contains_key(id) {
            return;
        }
        let locale = self.state.locale;
        match &item.event {
            Event::GoalReviewed {
                session_id,
                verdict,
            } if session_id == id => {
                if verdict.met {
                    self.notify
                        .sessions
                        .entry(id.to_owned())
                        .or_default()
                        .goal_outcome = Some(GoalIdleOutcome::Met);
                }
            }
            Event::GoalChanged(snapshot) if snapshot.session_id == id => {
                let entry = self.notify.sessions.entry(id.to_owned()).or_default();
                if ctx.was_reviewing && snapshot.reviewing_turn.is_none() {
                    if let Some(goal) = &snapshot.goal
                        && goal.status == GoalStatus::Paused
                        && !entry.suppress_next_idle
                        && entry.goal_outcome.is_none()
                    {
                        entry.goal_outcome = Some(GoalIdleOutcome::Paused(goal.reason.clone()));
                    }
                } else if snapshot
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == GoalStatus::Active)
                    && snapshot.reviewing_turn.is_none()
                {
                    entry.goal_outcome = None;
                }
            }
            Event::Wakeup { .. } => {
                let entry = self.notify.sessions.entry(id.to_owned()).or_default();
                entry.goal_outcome = None;
                entry.suppress_next_idle = false;
            }
            Event::Turn(turn) if ctx.turn_applicable => match &turn.kind {
                TurnEventKind::Started => {
                    let entry = self.notify.sessions.entry(id.to_owned()).or_default();
                    entry.goal_outcome = None;
                    entry.suppress_next_idle = false;
                    entry.last_ask_id = None;
                }
                TurnEventKind::AskUserChanged(Some(prompt)) => {
                    let entry = self.notify.sessions.entry(id.to_owned()).or_default();
                    if entry.last_ask_id != Some(prompt.request_id) {
                        entry.last_ask_id = Some(prompt.request_id);
                        let first = prompt
                            .questions
                            .first()
                            .map(|q| truncate_single_line(&q.question, 120));
                        let body = locale.notify_ask_user_body(first.as_deref());
                        self.push_notification(id, body);
                    }
                }
                TurnEventKind::AskUserChanged(None) => {
                    let entry = self.notify.sessions.entry(id.to_owned()).or_default();
                    if entry.last_ask_id.take().is_some() {
                        self.notify.close(id);
                    }
                }
                _ => {}
            },
            Event::Idle(reason) => {
                let (outcome, suppressed) = {
                    let entry = self.notify.sessions.entry(id.to_owned()).or_default();
                    entry.last_ask_id = None;
                    (
                        entry.goal_outcome.take(),
                        std::mem::take(&mut entry.suppress_next_idle),
                    )
                };
                if suppressed {
                    return;
                }
                let body = match reason {
                    TurnExitReason::Cancelled => return,
                    TurnExitReason::Failed(error) => {
                        locale.failed_with_error(&truncate_single_line(error, 120))
                    }
                    TurnExitReason::Completed => match outcome {
                        Some(GoalIdleOutcome::Met) => locale.strings().goal_met.to_owned(),
                        Some(GoalIdleOutcome::Paused(reason)) => {
                            let brief = reason
                                .as_deref()
                                .map(|r| truncate_single_line(r, 120))
                                .filter(|r| !r.is_empty());
                            locale.goal_paused_label(brief.as_deref())
                        }
                        None => locale.strings().notify_completed.to_owned(),
                    },
                };
                self.push_notification(id, body);
            }
            _ => {}
        }
    }
}
