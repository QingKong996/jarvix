use std::sync::Arc;

#[cfg(test)]
mod tests;

use jarvix_core::{TitleAgent, TitleContext};
use jarvix_session::{Session, TitleSource};
use tracing::warn;

use super::{Event, IdentifiedEvent, Runtime, RuntimeState};

impl Runtime {
    pub fn generating_session_ids(&self) -> Vec<String> {
        self.state().title_runs.keys().cloned().collect()
    }

    pub fn generate_session_title(self: &Arc<Self>, id: &str, force: bool) -> Result<bool, String> {
        tokio::runtime::Handle::try_current().map_err(|error| error.to_string())?;
        let id = id.trim();
        let mut state = self.state();
        state.writable()?;
        state.check_target(id)?;
        if state.title_runs.contains_key(id) {
            return Ok(false);
        }
        let session = state
            .store
            .open_for_title(id)
            .map_err(|error| error.to_string())?;
        let Some(context) = session.title_context() else {
            return Ok(false);
        };
        Ok(self.start_title(&mut state, &session, context, force))
    }

    pub(super) fn start_title(
        self: &Arc<Self>,
        state: &mut RuntimeState,
        session: &Session,
        context: TitleContext,
        force: bool,
    ) -> bool {
        let meta = session.meta();
        let id = meta.id;
        if !context.has_user_input()
            || state.title_runs.contains_key(&id)
            || (!force && meta.title_source == Some(TitleSource::Manual))
        {
            return false;
        }
        let (model, options) = state.utility_model(session);
        let agent = TitleAgent::new(&self.core());
        let weak = Arc::downgrade(self);
        let store = state.store.clone();
        let target = id.clone();
        let previous = meta.title.clone();
        let project = meta.project_id.to_string();
        let target_project = project.clone();
        let task = tokio::spawn(async move {
            let result = match agent.generate_with_options(model, options, context).await {
                Ok(Some(title)) => {
                    let id = target.clone();
                    tokio::task::spawn_blocking(move || store.write_title(&id, title, force))
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|result| result.map(Some).map_err(|error| error.to_string()))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            let Some(runtime) = weak.upgrade() else {
                return;
            };
            let mut state = runtime.state();
            if state.title_runs.remove(&target).is_none() {
                return;
            }
            let title = match result {
                Ok(Some(updated)) => {
                    state.session.sync_title(&updated);
                    updated.title
                }
                Ok(None) => previous,
                Err(error) => {
                    warn!("failed to generate title for {target}: {error}");
                    previous
                }
            };
            runtime.emit_title(target_project, target, title, false);
        });
        state.title_runs.insert(id.clone(), (project.clone(), task));
        self.emit_title(project, id, meta.title, true);
        true
    }

    fn emit_title(
        &self,
        project_id: String,
        session_id: String,
        title: Option<String>,
        generating: bool,
    ) {
        if let Some(output) = &self.output {
            output(IdentifiedEvent {
                project_id,
                session_id: session_id.clone(),
                event: Event::SessionTitle {
                    session_id,
                    title,
                    generating,
                },
            });
        }
    }

    pub(crate) fn cancel_title(&self, state: &mut RuntimeState, id: &str) {
        if let Some((project, task)) = state.title_runs.remove(id) {
            task.abort();
            self.emit_title(project, id.to_owned(), None, false);
        }
    }

    pub(super) fn cancel_titles(&self, state: &mut RuntimeState) {
        for id in state.title_runs.keys().cloned().collect::<Vec<_>>() {
            self.cancel_title(state, &id);
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Ok(state) = self.state.get_mut() {
            for (_, task) in state.title_runs.values() {
                task.abort();
            }
        }
    }
}
