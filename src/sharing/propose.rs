//! The guest's composer: a box for text only. A guest can attach nothing and choose no model, mode or shell, and a leading `/` or `!`
//! is plain text, so the box offers no completion. Send asks the window to run `share.propose`; the host's approval, not this box,
//! decides what the agent reads. The box stays in its place while the share is offline or ended, faded and with nothing to send.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, Textarea, TextareaState};

use super::chat;
use super::proposals::{MAX_BYTES, MAX_WAITING, TOO_LONG, waiting_limit_tip};
use crate::conversation_view::{SEND, space};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, Switch, sidebar_icons, tokens};

/// What the send button is right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendLook {
    /// Nothing to send.
    Rest,
    Ready,
    /// The share cannot take a message now: offline, ended, three waiting, too long, or a send on its way.
    Held,
}

/// Where the share stands for the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    Live,
    /// Offline or ended: the words that say why nothing can be sent.
    Closed(String),
    /// The host lets this guest read and not write: the tooltip that says who set it.
    ReadOnly(String),
}

/// The composer's placeholder for a guest who may only read.
pub const READING_ALONG: &str = "You are reading along.";

pub struct Composer {
    field: Entity<TextareaState>,
    /// The words of a send on its way: a second Send waits, and the box keeps its text until the host's daemon took it.
    sending: Option<String>,
    placeholder: String,
    /// The Chat switch: Enter sends the words to the people of the share and not to the host's agent.
    chat: bool,
    _field: Subscription,
}

pub enum ComposerEvent {
    Send,
    /// The words changed by an edit of the guest's, not by the box emptying itself after a send.
    Edited,
    Blurred,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 10).submit_on_enter(true));
        let subscription = cx.subscribe_in(&field, window, |_, _, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { secondary: false, shift: false } => cx.emit(ComposerEvent::Send),
            InputEvent::Change => {
                cx.emit(ComposerEvent::Edited);
                cx.notify();
            }
            InputEvent::Blur => cx.emit(ComposerEvent::Blurred),
            _ => {}
        });
        Composer { field, sending: None, placeholder: String::new(), chat: false, _field: subscription }
    }

    #[cfg(test)]
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.set_value(text, window, cx));
        cx.notify();
    }

    /// Enter in the field, as the event the real field emits.
    #[cfg(test)]
    pub fn enter_for_test(this: &Entity<Self>, cx: &mut App) {
        let field = this.read(cx).field.clone();
        field.update(cx, |_, cx| cx.emit(InputEvent::PressEnter { secondary: false, shift: false }));
    }

    /// The field loses focus, as the event the real field emits.
    #[cfg(test)]
    pub fn blur_for_test(this: &Entity<Self>, cx: &mut App) {
        let field = this.read(cx).field.clone();
        field.update(cx, |_, cx| cx.emit(InputEvent::Blur));
    }

    #[cfg(test)]
    pub fn placeholder(&self) -> &str {
        &self.placeholder
    }

    /// Whether the Chat switch is on.
    pub fn chat_on(&self) -> bool {
        self.chat
    }

    fn set_chat(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.chat = on;
        self.field.update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }

    /// Whether the box holds no words, as typing presence reads it.
    pub fn is_empty(&self, cx: &App) -> bool {
        self.text(cx).is_empty()
    }

    pub fn text(&self, cx: &App) -> String {
        self.field.read(cx).value().trim().to_owned()
    }

    pub fn is_sending(&self) -> bool {
        self.sending.is_some()
    }

    pub fn begin_send(&mut self, text: String, cx: &mut Context<Self>) {
        self.sending = Some(text);
        cx.notify();
    }

    /// The send ended. On success the box empties unless the guest wrote something else meanwhile; on failure the words stay.
    pub fn end_send(&mut self, ok: bool, window: &mut Window, cx: &mut Context<Self>) {
        let sent = self.sending.take();
        if ok && sent.is_some_and(|sent| sent == self.text(cx)) {
            self.field.update(cx, |field, cx| field.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Edit on a rejected row: the words come back. Words already in the box stay, with these after a blank line.
    pub fn bring_back(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.field.read(cx).value().to_string();
        let words = if now.trim().is_empty() { text.to_owned() } else { format!("{}\n\n{text}", now.trim_end()) };
        self.field.update(cx, |field, cx| {
            field.set_value(words, window, cx);
            field.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn look(&self, host: &str, standing: &Standing, waiting: usize, cx: &App) -> (SendLook, Option<String>, String) {
        let text = self.text(cx);
        match standing {
            Standing::Closed(why) | Standing::ReadOnly(why) => (SendLook::Held, None, why.clone()),
            Standing::Live if self.sending.is_some() => (SendLook::Held, None, "Sending".to_owned()),
            Standing::Live if self.chat && text.len() > chat::MAX_BYTES => (SendLook::Held, Some(chat::TOO_LONG.to_owned()), chat::TOO_LONG.to_owned()),
            Standing::Live if self.chat && text.is_empty() => (SendLook::Rest, None, "Send: write a line first".to_owned()),
            Standing::Live if self.chat => (SendLook::Ready, None, "Send to the people here (Enter) \u{b7} Shift+Enter for a new line".to_owned()),
            Standing::Live if text.len() > MAX_BYTES => (SendLook::Held, Some(TOO_LONG.to_owned()), TOO_LONG.to_owned()),
            Standing::Live if waiting >= MAX_WAITING => (SendLook::Held, None, waiting_limit_tip(host)),
            Standing::Live if text.is_empty() => (SendLook::Rest, None, "Send: write a message first".to_owned()),
            Standing::Live => (SendLook::Ready, None, "Send (Enter) \u{b7} Shift+Enter for a new line".to_owned()),
        }
    }

    /// The box and its control row. `host` names who approves; `waiting` is how many of the guest's own messages wait.
    pub fn render_box(&mut self, host: &str, agent: &str, standing: &Standing, straight: bool, waiting: usize, can_chat: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !can_chat {
            self.chat = false;
        }
        let words = match standing {
            Standing::ReadOnly(_) => READING_ALONG.to_owned(),
            Standing::Live if self.chat => chat::placeholder(agent),
            Standing::Live if straight => format!("Write a message. It goes straight to {agent}."),
            _ => format!("Suggest a message. {host} approves it before {agent} sees it."),
        };
        if words != self.placeholder {
            self.placeholder.clone_from(&words);
            self.field.update(cx, |field, cx| field.set_placeholder(words, window, cx));
        }
        let live = *standing == Standing::Live;
        let read_only = match standing {
            Standing::ReadOnly(why) => Some(why.clone()),
            _ => None,
        };
        self.field.update(cx, |field, cx| field.set_disabled(!live, cx));
        let (look, hint, tip) = self.look(host, standing, waiting, cx);
        let ink = c("foreground");
        let (fill, mark) = match look {
            SendLook::Ready => (ink, ui::button::ink_on(ink)),
            _ => (c("selected"), c("dim")),
        };
        let send = div()
            .id("guest-composer-send")
            .debug_selector(move || format!("guest-composer-send-{look:?}").to_lowercase())
            .flex_none()
            .size(z(SEND))
            .flex()
            .items_center()
            .justify_center()
            .rounded(z(tokens::radius::CONTROL))
            .bg(fill)
            .when(look == SendLook::Held, |d| d.opacity(tokens::fade::DISABLED))
            .child(ui::icon(Icon::ArrowUp, sidebar_icons::HEADER_ICON, mark))
            .tooltip(ui::tip(tip))
            .map(|d| match look {
                SendLook::Ready => d.cursor_pointer().on_click(cx.listener(|_, _, _, cx| cx.emit(ComposerEvent::Send))),
                SendLook::Rest => d.cursor_default(),
                SendLook::Held => d.cursor(CursorStyle::OperationNotAllowed),
            });
        let chat_on = self.chat;
        let this = cx.entity().downgrade();
        let switchable = can_chat && live;
        let chat_tip = if !can_chat {
            chat::CANNOT.to_owned()
        } else if !live {
            "Chat is not available now".to_owned()
        } else {
            format!("Chat with the people here. {agent} does not see it.")
        };
        let chat_switch = div()
            .id("guest-chat-switch")
            .debug_selector(|| "guest-chat-switch".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::TIGHT))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .when(!switchable, |d| d.opacity(tokens::fade::DISABLED))
            .tooltip(ui::tip(chat_tip))
            .child("Chat")
            .child(Switch::new("guest-chat-toggle", chat_on).label("Chat").disabled(!switchable).on_change(move |on, window, cx| {
                let _ = this.update(cx, |this, cx| this.set_chat(on, window, cx));
            }));
        let hint = hint.map(|words| {
            div().id("guest-composer-hint").debug_selector(|| "guest-composer-hint".into()).flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(words)
        });
        div()
            .id("guest-composer")
            .debug_selector(|| "guest-composer".into())
            .relative()
            .flex()
            .flex_col()
            .gap(z(space::STACK))
            .px(z(10.0))
            .pt(z(10.0))
            .pb(z(8.0))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(c("border"))
            .bg(c("raised"))
            .when(!live, |d| d.opacity(tokens::fade::DISABLED))
            .when_some(read_only, |d, why| d.tooltip(ui::tip(why)))
            .child(div().min_w_0().px(z(4.0)).text_size(z(tokens::text::FIELD)).child(Textarea::new(&self.field)))
            .child(div().flex().items_end().gap(z(space::TIGHT)).children(hint).child(div().flex_1()).child(chat_switch).child(send))
            .into_any_element()
    }
}
