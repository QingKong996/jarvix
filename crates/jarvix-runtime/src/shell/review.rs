mod allowlist;
mod parser;

use std::sync::RwLock;

use jarvix_core::{ModelAdapter, ModelOptions, review_shell};
use serde::Serialize;

use super::*;
use allowlist::safe_command;

#[cfg(test)]
mod tests;

const MAX_STDIN_HISTORY_BYTES: usize = 32 * 1024;

#[derive(Default, Serialize)]
pub(super) struct InputHistory {
    previous_stdin: String,
    previous_stdin_truncated: bool,
}

impl InputHistory {
    fn record(&mut self, input: &str) {
        let previous = &mut self.previous_stdin;
        let remaining = MAX_STDIN_HISTORY_BYTES.saturating_sub(input.len());
        let discard = previous.len().saturating_sub(remaining);
        let skip = input.len().saturating_sub(MAX_STDIN_HISTORY_BYTES);
        self.previous_stdin_truncated |= discard > 0 || skip > 0;
        previous.drain(..previous.ceil_char_boundary(discard));
        previous.push_str(&input[input.ceil_char_boundary(skip)..]);
    }
}

#[derive(Serialize)]
struct ShellAction<'a> {
    shell: &'a str,
    workspaces: &'a [PathBuf],
    working_dir: &'a Path,
    command: &'a str,
    #[serde(flatten)]
    history: Option<&'a InputHistory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stdin: Option<&'a str>,
}

#[derive(Clone)]
pub(crate) struct ShellPolicy {
    adapter: Arc<dyn ModelAdapter>,
    review_model: Arc<RwLock<Option<(String, ModelOptions)>>>,
}

impl ShellPolicy {
    pub(crate) fn new(
        adapter: Arc<dyn ModelAdapter>,
        review_model: Option<(String, ModelOptions)>,
    ) -> Self {
        Self {
            adapter,
            review_model: Arc::new(RwLock::new(review_model)),
        }
    }

    pub(crate) fn update(&self, model: Option<(String, ModelOptions)>) {
        *self
            .review_model
            .write()
            .expect("shell policy lock poisoned") = model;
    }
}

impl SessionManager {
    pub(super) async fn authorize(
        &self,
        command: &str,
        working_dir: &Path,
        stdin: Option<(&InputHistory, &str)>,
    ) -> Result<(), ToolExecution> {
        let Some(policy) = &self.policy else {
            return Ok(());
        };
        let model = policy
            .review_model
            .read()
            .expect("shell policy lock poisoned")
            .clone();
        let Some((model, options)) = model else {
            return Ok(());
        };
        if stdin.is_none() && safe_command(&self.spec.program, command) {
            return Ok(());
        }
        let action = serde_json::to_string(&ShellAction {
            shell: &self.spec.program,
            workspaces: &self.roots,
            working_dir,
            command,
            history: stdin.map(|(history, _)| history),
            stdin: stdin.map(|(_, input)| input),
        })
        .map_err(|_| {
            tool_error(
                "shell denied",
                "Unable to encode the shell action for review.",
            )
        })?;
        let review = review_shell(Arc::clone(&policy.adapter), model, options, action);
        match time::timeout(Duration::from_secs(30), review).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(tool_error(
                "shell denied",
                "Shell review denied this action.",
            )),
            Ok(Err(_)) => Err(tool_error(
                "shell denied",
                "Shell review failed. Action denied.",
            )),
            Err(_) => Err(tool_error(
                "shell denied",
                "Shell review timed out. Action denied.",
            )),
        }
    }
}

impl PtySession {
    pub(super) async fn send_input(
        &self,
        sessions: &SessionManager,
        input: &str,
    ) -> Result<(), ToolExecution> {
        if input.is_empty() {
            return Ok(());
        }
        let mut previous = self.input_history.lock().await;
        if input != "\u{3}" {
            sessions
                .authorize(&self.command, &self.working_dir, Some((&previous, input)))
                .await?;
        }
        self.write_input(input)
            .map_err(|error| tool_error("write failed", error))?;
        previous.record(input);
        Ok(())
    }
}
