//! The box telling that Apple has ended an Apple ID's sign-in (`AccountStore::sign_in_ended`), with Sign in again.
//! It follows the saved settings: shown while the window is open, Later puts it off until the window opens again, and
//! it goes once that Apple ID signs in again or is removed.
use iced::Length::Fill;
use iced::widget::{column, container};
use iced::{Element, Task};
use rust_i18n::t;

use super::{Message, Sidelight, parts, update};
use crate::appearance::Symbol;

impl Sidelight {
    /// The box for the first Apple ID that needs signing in again, unless put off or a sign-in window is open.
    pub(super) fn offer_sign_in_again(&mut self) {
        if self.main_window.is_none() {
            self.put_off.clear();
            self.sign_in_again = None;
            return;
        }
        let Some(store) = &self.store else { return };
        if self
            .sign_in_again
            .as_ref()
            .is_some_and(|email| !store.sign_in_ended(email))
        {
            self.sign_in_again = None;
        }
        if self.sign_in_again.is_none() && self.login_windows.is_empty() {
            let waiting = store.signed_out().find(|e| !self.put_off.contains(*e));
            self.sign_in_again = waiting.cloned();
        }
    }

    /// Later (false), or Sign in again (true): the sign-in window for that Apple ID.
    pub(super) fn on_sign_in_again(&mut self, go: bool) -> Task<Message> {
        let Some(email) = self.sign_in_again.take() else {
            return Task::none();
        };
        self.put_off.insert(email.clone());
        match go {
            true => self.open_login(Some(email)),
            false => Task::none(),
        }
    }

    pub(super) fn view_sign_in_again<'a>(&self, email: &str) -> Element<'a, Message> {
        let look = self.look();
        let title = t!("sign_in_ended_title").to_string();
        let words = t!("sign_in_ended_message", account = email).to_string();
        let answers = parts::choices(
            look,
            (t!("update_later").into(), Some(Message::SignInAgain(false))),
            (
                t!("remote_sign_in_again").into(),
                Some(Message::SignInAgain(true)),
            ),
        );
        let body = column![
            parts::box_title(Symbol::Alert, look.amber_dot, title),
            container(update::said(look, words)).padding(parts::indent(8.0, 16.0)),
            answers
        ];
        parts::over_window(look, body.width(Fill))
    }
}
