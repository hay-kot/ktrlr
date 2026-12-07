//! GitHub alerts (`> [!NOTE]`) drawn as GitHub draws them: a left border and a title row with the
//! kind's icon and name over the body. The gpui-base block surface does the parsing, so the body
//! stays part of the document (selection, find, copy). Inbox items are PR bodies, where renovate
//! and other bots write the marker with text on the same line; the vendored parser accepts that
//! (`HERDR:` in `format/markdown.rs`).

use gpui::*;
use gpui_base::MarkdownExtensions;

use crate::settings::{color as c, z};
use crate::ui::{self, Icon, tokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl Alert {
    pub const ALL: [Alert; 5] = [Alert::Note, Alert::Tip, Alert::Important, Alert::Warning, Alert::Caution];

    /// The name between `[!` and `]`, which the parser matches without regard to case.
    pub fn marker(self) -> &'static str {
        match self {
            Alert::Note => "note",
            Alert::Tip => "tip",
            Alert::Important => "important",
            Alert::Warning => "warning",
            Alert::Caution => "caution",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Alert::Note => "Note",
            Alert::Tip => "Tip",
            Alert::Important => "Important",
            Alert::Warning => "Warning",
            Alert::Caution => "Caution",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Alert::Note => "alert_note",
            Alert::Tip => "alert_tip",
            Alert::Important => "alert_important",
            Alert::Warning => "alert_warning",
            Alert::Caution => "alert_caution",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Alert::Note => Icon::Info,
            Alert::Tip => Icon::Lightbulb,
            Alert::Important => Icon::Report,
            Alert::Warning => Icon::Alert,
            Alert::Caution => Icon::Octagon,
        }
    }

    fn card(self) -> Div {
        let color = c(self.token());
        div()
            .flex()
            .flex_col()
            .my(z(6.0))
            .pl(z(14.0))
            .border_l_4()
            .border_color(color)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(6.0))
                    .mb(z(2.0))
                    .text_color(color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(z(tokens::text::BODY))
                    .child(ui::icon(self.icon(), 14.0, color))
                    .child(self.title()),
            )
    }
}

/// Registers the five alert kinds as block surfaces.
pub fn extensions(extensions: MarkdownExtensions) -> MarkdownExtensions {
    Alert::ALL.into_iter().fold(extensions, |extensions, alert| extensions.block_surface(alert.marker(), move |_, _| alert.card()))
}
