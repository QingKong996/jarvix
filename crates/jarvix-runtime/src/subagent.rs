#[cfg(test)]
mod tests;
mod whiteboard;

use crate::{
    apply_patch::ApplyPatchTool,
    session_store::{SessionStore, SessionStoreError},
    shell::ShellRuntime,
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
    let shell = ShellRuntime::new(cwd);
    let mut tools = shell.tools();
    tools.push(Arc::new(ApplyPatchTool::new(cwd.to_path_buf())));
    tools.push(Arc::new(ViewImageTool::new(cwd.to_path_buf())));
    AgentTools {
        system_prompt: shell.system_prompt(),
        tools,
    }
}

struct LocalSubagentHost {
    cwd: PathBuf,
    store: SessionStore,
}

pub fn open_subagents(
    adapter: Arc<dyn ModelAdapter>,
    cwd: PathBuf,
    whiteboard: Arc<Whiteboard>,
    model_context: SubagentModelContext,
    store: SessionStore,
    parent: &str,
) -> (SubagentManager, mpsc::UnboundedReceiver<MainSubagentEvent>) {
    let host = LocalSubagentHost { cwd, store };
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
        workspace_tools(&self.cwd)
    }

    fn create_session(
        &self,
        model: &SubagentModel,
        parent: &str,
        id: &str,
        name: Option<String>,
    ) -> Result<Arc<dyn ConversationSession>, CreateSessionError> {
        match self.store.create_subagent_with_effort(
            &self.cwd,
            &model.model,
            parent,
            id,
            name,
            model.options.reasoning_effort,
        ) {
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
            .find(|session| session.subagent().is_some_and(|child| child.agent_id == id))
            .map(|session| SavedSubagent {
                model: session.model(),
                session: Arc::new(session),
            }))
    }
}
