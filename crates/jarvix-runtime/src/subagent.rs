#[cfg(test)]
mod tests;
mod whiteboard;

use crate::{
    apply_patch::ApplyPatchTool,
    session_store::{SessionStore, SessionStoreError},
    shell::{ShellPolicy, ShellRuntime},
    view_image::ViewImageTool,
};
pub use jarvix_core::subagent::*;
use jarvix_core::{ConversationSession, ModelAdapter};
use std::{
    env,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::mpsc;
pub use whiteboard::open_whiteboard;

const JARVIX_HOME_ENV: &str = "JARVIX_HOME";
const JARVIX_DIR: &str = ".jarvix";
const WHITEBOARDS_SUBDIR: &str = "whiteboards";

pub(crate) fn session_whiteboard(store: &SessionStore, session_id: &str) -> Whiteboard {
    open_whiteboard(
        Some(store.data_home().join(WHITEBOARDS_SUBDIR)),
        session_id,
        WhiteboardLimits::default(),
    )
}

pub fn default_whiteboards_dir() -> Option<PathBuf> {
    let base = if let Some(home) = env::var_os(JARVIX_HOME_ENV)
        && !home.is_empty()
    {
        PathBuf::from(home)
    } else {
        env::home_dir()?.join(JARVIX_DIR)
    };
    Some(base.join(WHITEBOARDS_SUBDIR))
}

pub fn workspace_tools(cwd: &Path) -> AgentTools {
    project_tools(&[crate::project::clean_path(cwd)], None)
}
pub(crate) fn project_tools(roots: &[PathBuf], policy: Option<ShellPolicy>) -> AgentTools {
    let shell = ShellRuntime::for_roots(roots.to_vec(), policy);
    let mut tools = shell.tools();
    tools.push(Arc::new(ApplyPatchTool::for_roots(roots.to_vec())));
    tools.push(Arc::new(ViewImageTool::for_roots(roots.to_vec())));
    AgentTools {
        system_prompt: shell.system_prompt(),
        tools,
    }
}

struct LocalSubagentHost {
    project_id: crate::project::ProjectId,
    roots: Vec<PathBuf>,
    store: SessionStore,
    policy: Option<ShellPolicy>,
}

pub fn open_subagents(
    adapter: Arc<dyn ModelAdapter>,
    project: &crate::project::ProjectInfo,
    whiteboard: Arc<Whiteboard>,
    model_context: SubagentModelContext,
    store: SessionStore,
    parent: &str,
) -> (SubagentManager, mpsc::UnboundedReceiver<MainSubagentEvent>) {
    open_subagents_with_policy(
        adapter,
        project,
        whiteboard,
        model_context,
        store,
        parent,
        None,
    )
}

pub(crate) fn open_subagents_with_policy(
    adapter: Arc<dyn ModelAdapter>,
    project: &crate::project::ProjectInfo,
    whiteboard: Arc<Whiteboard>,
    model_context: SubagentModelContext,
    store: SessionStore,
    parent: &str,
    policy: Option<ShellPolicy>,
) -> (SubagentManager, mpsc::UnboundedReceiver<MainSubagentEvent>) {
    let host = LocalSubagentHost {
        project_id: project.project.id.clone(),
        roots: project.live_paths(),
        store,
        policy,
    };
    SubagentManager::new(
        adapter,
        Box::new(host),
        whiteboard,
        model_context,
        Some(parent.to_owned()),
    )
}

impl SubagentHost for LocalSubagentHost {
    fn tools(&self) -> AgentTools {
        project_tools(&self.roots, self.policy.clone())
    }

    fn create_session(
        &self,
        model: &SubagentModel,
        meta: jarvix_core::SubagentSessionMeta,
    ) -> Result<Arc<dyn ConversationSession>, CreateSessionError> {
        match self
            .store
            .create_subagent_session(&self.project_id, &model.model, meta)
        {
            Ok(session) => Ok(Arc::new(session)),
            Err(SessionStoreError::Io(error))
                if error.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                Err(CreateSessionError::AlreadyExists)
            }
            Err(error) => Err(CreateSessionError::Failed(error.to_string())),
        }
    }

    fn load_session(&self, parent: &str, id: &str) -> Result<Option<SavedSubagent>, String> {
        Ok(self
            .store
            .children(parent)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|session| {
                session.meta().project_id == self.project_id
                    && session.subagent().is_some_and(|child| child.agent_id == id)
            })
            .map(|session| SavedSubagent {
                model: session.model(),
                session: Arc::new(session),
            }))
    }
}
