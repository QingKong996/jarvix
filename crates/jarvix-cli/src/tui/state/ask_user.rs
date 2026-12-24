use super::{
    Chat, KeyAction, ViewState,
    turns::{TurnClient, TurnInput},
};
use crate::tui::composer;
use jarvix_transport::ask_user::{Answer, Prompt, Question};
use ratatui::widgets::ScrollDirection;
use ratatui_textarea::TextArea;
use std::collections::BTreeSet;
use termina::event::{KeyCode, KeyEvent, KeyEventKind, Modifiers};

pub(crate) struct Draft {
    pub question: Question,
    pub cursor: usize,
    pub checked: BTreeSet<usize>,
    pub custom: TextArea<'static>,
}

impl Draft {
    pub fn editing(&self) -> bool {
        self.cursor == self.question.options.len()
    }

    pub fn answer(&self) -> Answer {
        let selected = self
            .checked
            .iter()
            .map(|&index| self.question.options[index].label.clone())
            .collect();
        let text = self.custom.lines().join("\n");
        let custom = (!text.trim().is_empty()
            && (self.question.multi_select || self.checked.is_empty()))
        .then_some(text);
        Answer { selected, custom }
    }

    fn select(&mut self) {
        if self.question.multi_select {
            if !self.checked.insert(self.cursor) {
                self.checked.remove(&self.cursor);
            }
        } else {
            self.checked.clear();
            self.checked.insert(self.cursor);
        }
    }

    fn confirm(&mut self) -> bool {
        if !self.question.multi_select {
            self.checked.clear();
            if !self.editing() {
                self.checked.insert(self.cursor);
            }
        }
        let answer = self.answer();
        !answer.selected.is_empty() || answer.custom.is_some()
    }

    fn handle(&mut self, key: KeyEvent) {
        let count = self.question.options.len() + 1;
        match (key.code, key.modifiers) {
            (KeyCode::Up, Modifiers::NONE) => self.cursor = (self.cursor + count - 1) % count,
            (KeyCode::Down, Modifiers::NONE) => self.cursor = (self.cursor + 1) % count,
            (KeyCode::Char(' '), Modifiers::NONE) if !self.editing() => self.select(),
            _ if self.editing() => {
                let changed = self.custom.input(composer::editor_input(key));
                if changed && !self.question.multi_select {
                    self.checked.clear();
                }
            }
            _ => {}
        }
    }
}

pub(crate) struct Questionnaire {
    request_id: u64,
    pub drafts: Vec<Draft>,
    pub tab: usize,
    pub review_scroll: u16,
}

impl Questionnaire {
    fn new(prompt: Prompt) -> Self {
        Self {
            request_id: prompt.request_id,
            drafts: prompt
                .questions
                .into_iter()
                .map(|question| Draft {
                    question,
                    cursor: 0,
                    checked: BTreeSet::new(),
                    custom: composer::new_editor(),
                })
                .collect(),
            tab: 0,
            review_scroll: 0,
        }
    }

    pub(crate) fn paste(&mut self, text: &str) {
        if let Some(draft) = self.drafts.get_mut(self.tab) {
            draft.cursor = draft.question.options.len();
            if !draft.question.multi_select {
                draft.checked.clear();
            }
            draft
                .custom
                .insert_str(text.replace("\r\n", "\n").replace('\r', "\n"));
        }
    }

    fn submit(&mut self) -> KeyAction {
        if let Some(draft) = self.drafts.get_mut(self.tab) {
            if !draft.confirm() {
                return KeyAction::Continue;
            }
            if self.drafts.len() > 1 {
                self.tab += 1;
                self.review_scroll = 0;
                return KeyAction::Continue;
            }
        }
        let answers: Vec<_> = self.drafts.iter().map(Draft::answer).collect();
        if let Some(missing) = answers
            .iter()
            .position(|a| a.selected.is_empty() && a.custom.is_none())
        {
            self.tab = missing;
            return KeyAction::Continue;
        }
        KeyAction::RespondAskUser {
            request_id: self.request_id,
            answers: Some(answers),
        }
    }

    fn handle(&mut self, key: KeyEvent) -> KeyAction {
        if matches!(key.code, KeyCode::Left | KeyCode::Right)
            && let Some(draft) = self.drafts.get_mut(self.tab)
            && draft.editing()
        {
            draft.handle(key);
            return KeyAction::Continue;
        }
        let tabs = self.drafts.len() + 1;
        match (key.code, key.modifiers) {
            (KeyCode::Escape, Modifiers::NONE) => {
                return KeyAction::RespondAskUser {
                    request_id: self.request_id,
                    answers: None,
                };
            }
            (KeyCode::Enter, Modifiers::NONE) if key.kind == KeyEventKind::Press => {
                return self.submit();
            }
            (KeyCode::Tab | KeyCode::Right, Modifiers::NONE) if tabs > 2 => {
                self.tab = (self.tab + 1) % tabs;
                self.review_scroll = 0;
            }
            (KeyCode::Tab, Modifiers::SHIFT)
            | (KeyCode::BackTab, _)
            | (KeyCode::Left, Modifiers::NONE)
                if tabs > 2 =>
            {
                self.tab = (self.tab + tabs - 1) % tabs;
                self.review_scroll = 0;
            }
            (KeyCode::Char('v' | 'V'), Modifiers::CONTROL) => {
                return KeyAction::PasteClipboard {
                    allow_text_fallback: true,
                };
            }
            _ => {
                if let Some(draft) = self.drafts.get_mut(self.tab) {
                    draft.handle(key);
                } else {
                    match key.code {
                        KeyCode::Up => self.review_scroll = self.review_scroll.saturating_sub(1),
                        KeyCode::Down => self.review_scroll = self.review_scroll.saturating_add(1),
                        _ => {}
                    }
                }
            }
        }
        KeyAction::Continue
    }
}

impl ViewState {
    pub(crate) fn set_ask_user(&mut self, prompt: Option<Prompt>) {
        if self.ask_user.as_ref().map(|form| form.request_id)
            == prompt.as_ref().map(|p| p.request_id)
        {
            return;
        }
        if prompt.is_some() {
            self.clear_status();
            self.transcript.clear_selection();
        }
        self.ask_user = prompt.map(Questionnaire::new);
    }
}

impl Chat {
    pub(super) fn ask_user_key(&mut self, key: KeyEvent, client: &dyn TurnClient) -> KeyAction {
        match (key.code, key.modifiers) {
            (KeyCode::Char('c' | 'C'), Modifiers::CONTROL) => {
                self.view.queued_commands.clear();
                self.turns
                    .handle_with_context(&TurnInput::Cancel(client), &mut self.view);
                self.view.set_ask_user(None);
                return KeyAction::InterruptSubagents;
            }
            (KeyCode::PageUp, Modifiers::NONE) => {
                self.view.transcript.scroll_page(ScrollDirection::Backward)
            }
            (KeyCode::PageDown, Modifiers::NONE) => {
                self.view.transcript.scroll_page(ScrollDirection::Forward)
            }
            _ => {
                return self
                    .view
                    .ask_user
                    .as_mut()
                    .expect("active prompt")
                    .handle(key);
            }
        }
        KeyAction::Continue
    }
}
