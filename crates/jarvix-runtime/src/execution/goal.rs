use super::*;
use jarvix_core::{GoalDecision, GoalReview, goal_prompt};
use tracing::warn;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalSnapshot {
    pub session_id: String,
    pub goal: Option<GoalState>,
    pub reviewing_turn: Option<TurnId>,
}

impl Runtime {
    pub(super) fn goal_snapshot(&self, state: &RuntimeState) -> GoalSnapshot {
        GoalSnapshot {
            session_id: state.session.id().to_owned(),
            goal: state.session.goal(),
            reviewing_turn: self.core().reviewing_turn(),
        }
    }

    pub fn goal(&self) -> GoalSnapshot {
        self.goal_snapshot(&self.state())
    }

    fn publish_goal(&self, state: &RuntimeState) {
        self.emit(Event::GoalChanged(self.goal_snapshot(state)));
    }

    pub(crate) fn session_goal_changed(&self, state: &RuntimeState) {
        if state.session.goal().is_some() {
            self.publish_goal(state);
        }
    }

    pub fn set_goal(self: &Arc<Self>, text: String) -> Result<GoalSnapshot, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Goal cannot be empty".into());
        }
        let mut state = self.state();
        if state.compacting {
            return Err("Compaction is running".into());
        }
        if state.active.is_none() {
            self.refresh_binding(&mut state)?;
        }
        let lock = state.write_lock()?;
        let prompt = goal_prompt(None);
        let request = state.request(prompt.clone(), Vec::new());
        request.validate().map_err(|error| error.to_string())?;
        self.core()
            .set_goal(Some(GoalState::active(text.to_owned())))?;
        self.publish_goal(&state);
        if state.active.is_none() {
            state.turn_lock = Some(lock);
            if let Err(error) = self.start_goal_turn(&mut state, request, text) {
                self.pause(&mut state, "Could not start goal turn")?;
                return Err(error);
            }
        } else {
            let _ = self.core().deliver_wakeup(UserMessage::text(prompt));
        }
        Ok(self.goal_snapshot(&state))
    }

    fn start_goal_turn(
        self: &Arc<Self>,
        state: &mut RuntimeState,
        request: TurnRequest,
        label: &str,
    ) -> Result<(), String> {
        state.sync_instructions(&self.core());
        state.capture_checkpoint(&self.core(), label, None);
        let prompt = request.prompt.clone();
        if let Err(error) = self.start(state, request, Some(prompt)) {
            state.observe_turn_event(
                &self.core(),
                &TurnEventKind::Exited(TurnExitReason::Cancelled),
            );
            return Err(error);
        }
        Ok(())
    }

    pub fn clear_goal(&self) -> Result<GoalSnapshot, String> {
        let mut state = self.state();
        state.writable()?;
        self.update_goal(&mut state, None)?;
        Ok(self.goal_snapshot(&state))
    }

    pub fn pause_goal(&self) -> Result<GoalSnapshot, String> {
        let mut state = self.state();
        state.writable()?;
        self.pause(&mut state, "Paused by user")?;
        Ok(self.goal_snapshot(&state))
    }

    fn update_goal(&self, state: &mut RuntimeState, goal: Option<GoalState>) -> Result<(), String> {
        let reviewing = self.core().reviewing_turn().is_some();
        self.core().set_goal(goal)?;
        self.publish_goal(state);
        if reviewing {
            state.waiting_for_children = false;
            self.emit(Event::Idle(TurnExitReason::Completed));
        }
        Ok(())
    }

    fn pause(&self, state: &mut RuntimeState, reason: &str) -> Result<(), String> {
        if let Some(goal) = state.session.goal() {
            self.update_goal(state, Some(goal.paused(reason.to_owned())))?;
        }
        Ok(())
    }

    pub(crate) fn pause_for_rewind(&self, state: &mut RuntimeState) -> Result<(), String> {
        self.pause(state, "Session rewound")
    }

    pub(crate) fn before_switch(&self, state: &mut RuntimeState) -> Result<(), String> {
        if state.waiting_for_children {
            self.pause(state, "Session switched")?;
        }
        Ok(())
    }

    pub(super) fn resume_goal(&self, state: &RuntimeState) -> Result<(), String> {
        if let Some(goal) = state.session.goal()
            && (goal.status == GoalStatus::Paused || self.core().reviewing_turn().is_some())
        {
            self.core().set_goal(Some(GoalState::active(goal.text)))?;
            self.publish_goal(state);
        }
        Ok(())
    }

    pub(super) fn pause_interrupted_goal(&self, state: &mut RuntimeState) {
        if let Some(goal) = state
            .session
            .goal()
            .filter(|goal| goal.status == GoalStatus::Active)
        {
            if let Err(error) = self
                .core()
                .set_goal(Some(goal.paused("Interrupted".into())))
            {
                warn!("failed to pause goal: {error}");
            }
            self.publish_goal(state);
        }
    }

    pub fn interrupt_goal(&self) {
        let mut state = self.state();
        if state.session.goal().is_some() {
            self.interrupt_main(&mut state);
            state.interrupt_subagents();
        }
    }

    pub(super) fn interrupt_main(&self, state: &mut RuntimeState) -> bool {
        let cancelled = self.core().cancel_active_turn();
        if (state.active.is_some() || state.waiting_for_children) && state.session.goal().is_some()
        {
            self.pause_interrupted_goal(state);
            if state.waiting_for_children {
                state.waiting_for_children = false;
                self.emit(Event::Idle(TurnExitReason::Cancelled));
            }
            return true;
        }
        cancelled
    }

    pub(super) fn review_or_idle(self: &Arc<Self>, state: &mut RuntimeState) {
        if state
            .session
            .goal()
            .is_some_and(|goal| goal.status == GoalStatus::Active)
        {
            let model = state.session.model();
            let options = state.models.model_options(&model, state.effort);
            let weak = Arc::downgrade(self);
            if self
                .core()
                .review_goal(state.subagents.as_ref(), model, options, move |review| {
                    if let Some(runtime) = weak.upgrade() {
                        runtime.finish_review(review);
                    }
                })
            {
                self.publish_goal(state);
                return;
            }
        }
        state.waiting_for_children = false;
        self.emit(Event::Idle(TurnExitReason::Completed));
    }

    fn finish_review(self: &Arc<Self>, review: GoalReview) {
        let mut state = self.state();
        let decision = self
            .core()
            .finish_goal_review(state.subagents.as_ref(), &review);
        match decision {
            Ok(GoalDecision::Stale) => return,
            Ok(GoalDecision::Wait) => {
                self.publish_goal(&state);
                self.flush_inbox(&mut state);
                return;
            }
            _ => {}
        }
        if let Ok(verdict) = review.verdict {
            self.emit(Event::GoalReviewed {
                session_id: state.session.id().to_owned(),
                verdict,
            });
        }
        self.publish_goal(&state);
        state.waiting_for_children = false;
        let reason = match decision {
            Ok(GoalDecision::Continue(prompt)) => {
                let request = state.request(prompt, Vec::new());
                let result = state.write_lock().and_then(|lock| {
                    state.turn_lock = Some(lock);
                    self.start_goal_turn(&mut state, request, "Goal continuation")
                });
                match result {
                    Ok(()) => return,
                    Err(error) => {
                        if let Err(err) = self.pause(&mut state, "Could not continue goal") {
                            warn!("failed to pause goal: {err}");
                        }
                        TurnExitReason::Failed(error)
                    }
                }
            }
            Err(error) => TurnExitReason::Failed(error),
            _ => TurnExitReason::Completed,
        };
        self.emit(Event::Idle(reason));
    }
}
