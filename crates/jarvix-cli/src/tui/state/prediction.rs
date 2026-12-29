use super::{Chat, ViewState};
use jarvix_transport::Client;
use termina::event::{KeyCode, Modifiers};

impl Chat {
    pub(crate) fn can_predict(&self) -> bool {
        !self.is_busy()
            && !self.view.exchanges.is_empty()
            && self.view.input.is_empty()
            && self.view.attachments.is_empty()
            && self.view.queued_commands.is_empty()
            && self.view.ask_user.is_none()
            && self.view.subagents.recipient().is_none()
    }

    pub(crate) fn request_prediction(&mut self, client: &Client) {
        self.view.clear_prediction();
        if self.can_predict()
            && client.prompt_prediction_enabled()
            && client.read_only_reason().is_none()
        {
            self.view.prediction = Some(client.predict_prompt());
        }
    }
}

impl ViewState {
    pub(crate) fn has_prediction(&self) -> bool {
        self.prediction.is_some() || !self.input.placeholder_text().is_empty()
    }

    pub(crate) fn clear_prediction(&mut self) {
        self.prediction = None;
        self.input.set_placeholder_text("");
    }

    pub(super) fn prediction_key(&mut self, (key, modifiers): (KeyCode, Modifiers)) -> bool {
        if modifiers != Modifiers::NONE || self.has_overlay() || !self.input.is_empty() {
            return false;
        }
        match key {
            KeyCode::Tab if !self.input.placeholder_text().is_empty() => {
                let text = self.input.placeholder_text().to_owned();
                self.set_input(&text);
                true
            }
            KeyCode::Escape if self.has_prediction() => {
                self.clear_prediction();
                true
            }
            _ => false,
        }
    }
}
