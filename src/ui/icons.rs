//! Line icons on a 16px grid, drawn for ktrlr in the Lucide style. `svg()`
//! draws them as a mask, so the stroke color in the file does not matter;
//! the filled status icons cut their mark out with an SVG mask.

use gpui::*;

use crate::settings::z;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    List,
    Board,
    Layers,
    Search,
    Filter,
    Bookmark,
    Check,
    More,
    MoreVertical,
    ChevronDown,
    ChevronRight,
    ChevronLeft,
    Tag,
    Ban,
    Terminal,
    Copy,
    Close,
    Retry,
    Plus,
    GitBranch,
    GitCommit,
    Play,
    Code,
    Chat,
    /// One round bubble: what people write to each other, beside `Chat` for a conversation with an agent.
    Message,
    Document,
    Folder,
    Clock,
    /// A stopped (asleep) session or chat: zzz.
    Sleeping,
    StatusOpen,
    StatusInProgress,
    StatusDone,
    StatusCancelled,
    /// A plain task: a circle with a centre dot.
    Task,
    Sidebar,
    Minus,
    Expand,
    Collapse,
    Alert,
    User,
    Pencil,
    Trash,
    Send,
    Rows,
    Columns,
    PullRequest,
    PullRequestDraft,
    PullRequestMerged,
    PullRequestClosed,
    Issue,
    IssueClosed,
    Inbox,
    ExternalLink,
    Chart,
    Settings,
    Archive,
    Info,
    Lightbulb,
    Report,
    Octagon,
    Stop,
    ArrowDown,
    ArrowUp,
    /// A screen on a stand: a machine.
    Monitor,
    Image,
    /// Wrap long lines: three lines, the middle one bending back under itself.
    Wrap,
    /// A crosshair: pick one element of a page.
    Crosshair,
    Bell,
    ListPlus,
    Paperclip,
    /// Two guests on a line to the host: a conversation shared.
    Share,
    /// A permission mode that asks.
    Shield,
    /// A permission mode that never asks: the shield struck through.
    ShieldOff,
}

const HEAD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">"##;

fn body(icon: Icon) -> &'static str {
    match icon {
        Icon::List => r#"<path d="M5.5 4h8M5.5 8h8M5.5 12h8"/><path d="M2.5 4h.01M2.5 8h.01M2.5 12h.01" stroke-width="2"/>"#,
        Icon::Board => r#"<rect x="2" y="2.5" width="12" height="11" rx="1.8"/><path d="M6 5.5v4M10 5.5v2"/>"#,
        Icon::Layers => r#"<path d="M8 2 14 5 8 8 2 5Z"/><path d="M2 8l6 3 6-3"/><path d="M2 11l6 3 6-3"/>"#,
        Icon::Search => r#"<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5 14 14"/>"#,
        Icon::Filter => r#"<path d="M2.5 4h11M4.5 8h7M6.5 12h3"/>"#,
        Icon::Bookmark => r#"<path d="M4.5 2.5h7v11L8 11l-3.5 2.5Z"/>"#,
        Icon::Check => r#"<path d="M3 8.5l3.2 3L13 4.5"/>"#,
        Icon::More => r#"<path d="M3.5 8h.01M8 8h.01M12.5 8h.01" stroke-width="2.2"/>"#,
        Icon::MoreVertical => r#"<path d="M8 3.5v.01M8 8v.01M8 12.5v.01" stroke-width="2.2"/>"#,
        Icon::ChevronDown => r#"<path d="M4 6l4 4 4-4"/>"#,
        Icon::ChevronRight => r#"<path d="M6 4l4 4-4 4"/>"#,
        Icon::ChevronLeft => r#"<path d="M10 4 6 8l4 4"/>"#,
        Icon::Tag => r#"<path d="M2.5 2.5h5.2l5.8 5.8-5.2 5.2-5.8-5.8Z"/><path d="M5.5 5.5h.01" stroke-width="2"/>"#,
        Icon::Ban => r#"<circle cx="8" cy="8" r="5.8"/><path d="M3.9 3.9l8.2 8.2"/>"#,
        Icon::Terminal => r#"<path d="M3 4.5 6.5 8 3 11.5"/><path d="M8 12h5"/>"#,
        Icon::Wrap => r#"<path d="M2.5 4h11M2.5 8h9a2 2 0 0 1 0 4H9"/><path d="M10.5 10.5 9 12l1.5 1.5"/><path d="M2.5 12h3.5"/>"#,
        Icon::Bell => r#"<path d="M4 11.2V7a4 4 0 0 1 8 0v4.2l1.2 1.3H2.8Z"/><path d="M6.8 14.3h2.4"/>"#,
        Icon::ListPlus => r#"<path d="M2.5 4h9M2.5 8h6M2.5 12h5"/><path d="M12 9v5M9.5 11.5h5"/>"#,
        Icon::Crosshair => r#"<circle cx="8" cy="8" r="4.8"/><path d="M8 1.8v3M8 11.2v3M1.8 8h3M11.2 8h3"/>"#,
        Icon::Copy => r#"<rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V3.8A1.3 1.3 0 0 0 9.2 2.5H3.8a1.3 1.3 0 0 0-1.3 1.3v5.4a1.3 1.3 0 0 0 1.3 1.3h1.7"/>"#,
        Icon::Close => r#"<path d="M4 4l8 8M12 4l-8 8"/>"#,
        Icon::Retry => r#"<path d="M2.8 8a5.2 5.2 0 1 0 1.6-3.7L2.8 5.9"/><path d="M2.8 2.6v3.3h3.3"/>"#,
        Icon::Plus => r#"<path d="M8 3v10M3 8h10"/>"#,
        Icon::Minus => r#"<path d="M3 8h10"/>"#,
        Icon::Expand => r#"<path d="M6 2.5H3.5a1 1 0 0 0-1 1V6M10 2.5h2.5a1 1 0 0 1 1 1V6M6 13.5H3.5a1 1 0 0 1-1-1V10M10 13.5h2.5a1 1 0 0 0 1-1V10"/>"#,
        Icon::Collapse => r#"<path d="M2.5 6H5a1 1 0 0 0 1-1V2.5M13.5 6H11a1 1 0 0 1-1-1V2.5M2.5 10H5a1 1 0 0 1 1 1v2.5M13.5 10H11a1 1 0 0 0-1 1v2.5"/>"#,
        Icon::Alert => r#"<path d="M8 2.5 14 13H2Z"/><path d="M8 6.5v3.2M8 11.6v.01" stroke-width="1.6"/>"#,
        Icon::User => r#"<circle cx="8" cy="5.5" r="2.7"/><path d="M2.8 13.5c.6-2.6 2.6-4 5.2-4s4.6 1.4 5.2 4"/>"#,
        Icon::Pencil => r#"<path d="M10.8 2.7a1.6 1.6 0 0 1 2.5 2.5L5.2 13.3 2 14l.7-3.2Z"/><path d="M9.5 4l2.5 2.5"/>"#,
        Icon::Trash => r#"<path d="M2.8 4.5h10.4M6 4.5V3a.8.8 0 0 1 .8-.8h2.4A.8.8 0 0 1 10 3v1.5M4.2 4.5l.6 8.3a1 1 0 0 0 1 .9h4.4a1 1 0 0 0 1-.9l.6-8.3M6.8 7v4M9.2 7v4"/>"#,
        Icon::Send => r#"<path d="M14 2 7.2 8.8M14 2l-4.4 12-2.4-5.2L2 6.4Z"/>"#,
        Icon::GitCommit => r#"<circle cx="8" cy="8" r="2.5"/><path d="M1.5 8h4M10.5 8h4"/>"#,
        Icon::GitBranch => r#"<path d="M4 2v8"/><circle cx="12" cy="4" r="2"/><circle cx="4" cy="12" r="2"/><path d="M12 6a6 6 0 0 1-6 6"/>"#,
        Icon::Play => r#"<path d="M4.5 3 12.5 8 4.5 13Z"/>"#,
        Icon::Code => r#"<path d="M5.5 4.5 2 8l3.5 3.5M10.5 4.5 14 8l-3.5 3.5"/>"#,
        Icon::Chat => r#"<path d="M2.5 3h8v6h-4l-2.5 2.2V9h-1.5Z"/><path d="M11 6h2.5v6h-1.5v1.8L9.8 12H7"/>"#,
        Icon::Message => r#"<path d="M8 2.8c3.2 0 5.7 2.1 5.7 4.8S11.2 12.4 8 12.4c-.7 0-1.4-.1-2-.3l-3 1.1.8-2.4C2.8 9.9 2.3 8.8 2.3 7.6c0-2.7 2.5-4.8 5.7-4.8Z"/>"#,
        Icon::Document => r#"<path d="M4 2h5l3 3v9H4Z"/><path d="M9 2v3h3M6 8.5h4M6 11h4"/>"#,
        Icon::Rows => r#"<rect x="2" y="2.7" width="12" height="10.6" rx="1.4"/><path d="M2 8h12"/>"#,
        Icon::Columns => r#"<rect x="2" y="2.7" width="12" height="10.6" rx="1.4"/><path d="M8 2.7v10.6"/>"#,
        Icon::PullRequest => {
            r#"<circle cx="4.5" cy="3.8" r="1.6"/><circle cx="4.5" cy="12.2" r="1.6"/><circle cx="11.5" cy="12.2" r="1.6"/><path d="M4.5 5.4v5.2M11.5 10.6V6.2a1.6 1.6 0 0 0-1.6-1.6H8"/><path d="M9.6 3 8 4.6l1.6 1.6"/>"#
        }
        // Each state of a pull request or issue has its own shape, so it reads without its colour.
        Icon::PullRequestDraft => {
            r#"<circle cx="4.5" cy="3.8" r="1.6"/><circle cx="4.5" cy="12.2" r="1.6"/><circle cx="11.5" cy="12.2" r="1.6"/><path d="M4.5 5.4v5.2M11.5 3.6v.01M11.5 7v.01" stroke-width="1.6"/>"#
        }
        Icon::PullRequestMerged => {
            r#"<circle cx="4.5" cy="3.8" r="1.6"/><circle cx="4.5" cy="12.2" r="1.6"/><circle cx="11.5" cy="8.5" r="1.6"/><path d="M4.5 5.4v5.2M4.5 5.4a4.5 3.1 0 0 0 5.4 3.1"/>"#
        }
        Icon::PullRequestClosed => {
            r#"<circle cx="4.5" cy="3.8" r="1.6"/><circle cx="4.5" cy="12.2" r="1.6"/><circle cx="11.5" cy="12.2" r="1.6"/><path d="M4.5 5.4v5.2M11.5 7.4v3.2M9.9 2.4l3.2 3.2M13.1 2.4 9.9 5.6"/>"#
        }
        Icon::Issue => r#"<circle cx="8" cy="8" r="5.8"/><path d="M8 8h.01" stroke-width="2.4"/>"#,
        Icon::IssueClosed => r#"<circle cx="8" cy="8" r="5.8"/><path d="M5.5 8.2 7.2 9.9l3.3-3.6"/>"#,
        Icon::ExternalLink => r#"<path d="M9.5 2.5h4v4M13.5 2.5 7.5 8.5"/><path d="M12 9.5v3a1 1 0 0 1-1 1H3.5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h3"/>"#,
        Icon::Chart => r#"<path d="M2.5 2.5v11h11"/><path d="M5 10l2.5-3 2 1.8L13 4.5"/>"#,
        Icon::Settings => r#"<path d="M2.5 5h5.8M11.7 5h1.8M2.5 11h1.8M7.7 11h5.8"/><circle cx="10" cy="5" r="1.7"/><circle cx="6" cy="11" r="1.7"/>"#,
        Icon::Archive => r#"<rect x="2" y="3" width="12" height="3" rx=".8"/><path d="M3 6v6.5a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V6M6.5 9h3"/>"#,
        Icon::Stop => r#"<rect x="3.5" y="3.5" width="9" height="9" rx="1.5"/>"#,
        Icon::Paperclip => r#"<path d="M13 7.4 8 12.4a3 3 0 0 1-4.3-4.2l5.4-5.4a2 2 0 0 1 2.9 2.8L6.7 10.9a1 1 0 0 1-1.4-1.4l4.7-4.7"/>"#,
        Icon::Share => r#"<circle cx="4" cy="8" r="1.9"/><circle cx="12" cy="3.8" r="1.9"/><circle cx="12" cy="12.2" r="1.9"/><path d="M5.7 7.1 10.3 4.7M5.7 8.9l4.6 2.4"/>"#,
        Icon::Shield => r#"<path d="M8 2 13 3.8v4c0 3-2.1 5.2-5 6.2-2.9-1-5-3.2-5-6.2v-4Z"/>"#,
        Icon::ShieldOff => r#"<path d="M8 2 13 3.8v4c0 3-2.1 5.2-5 6.2-2.9-1-5-3.2-5-6.2v-4Z"/><path d="M2.5 2.5l11 11"/>"#,
        Icon::ArrowDown => r#"<path d="M8 3v10M4 9l4 4 4-4"/>"#,
        Icon::ArrowUp => r#"<path d="M8 13V3M4 7l4-4 4 4"/>"#,
        Icon::Monitor => r#"<rect x="2" y="2.8" width="12" height="8.4" rx="1.2"/><path d="M6 14h4M8 11.2V14"/>"#,
        Icon::Image => r#"<rect x="2.5" y="2.5" width="11" height="11" rx="1.8"/><circle cx="6" cy="6" r="1.1"/><path d="M13.5 10.5 10.5 7.5 3.5 13.5"/>"#,
        Icon::Info => r#"<circle cx="8" cy="8" r="5.8"/><path d="M8 7.4v3.6M8 5v.01" stroke-width="1.6"/>"#,
        Icon::Lightbulb => r#"<path d="M6 12.5h4M6.5 14h3M5 9.5A4 4 0 1 1 11 9.5c-.6.6-1 1.2-1 2H6c0-.8-.4-1.4-1-2Z"/>"#,
        Icon::Report => r#"<path d="M2.5 3.5a1 1 0 0 1 1-1h9a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1H8.5L5.5 14v-2.5h-2a1 1 0 0 1-1-1Z"/><path d="M8 5.2v2.8M8 9.4v.01" stroke-width="1.6"/>"#,
        Icon::Octagon => r#"<path d="M5.4 2.5h5.2l2.9 2.9v5.2l-2.9 2.9H5.4l-2.9-2.9V5.4Z"/><path d="M8 5.2v3.2M8 10.4v.01" stroke-width="1.6"/>"#,
        Icon::Inbox => r#"<path d="M2.5 9.5 4.2 3.8a1 1 0 0 1 1-.8h5.6a1 1 0 0 1 1 .8l1.7 5.7V12a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1Z"/><path d="M2.5 9.5h3.2l.8 1.5h3l.8-1.5h3.2"/>"#,
        Icon::Sidebar => r#"<rect x="2" y="2.7" width="12" height="10.6" rx="1.4"/><path d="M6 2.7v10.6"/>"#,
        Icon::Folder => r#"<path d="M2 4.5a1 1 0 0 1 1-1h3l1.5 1.8H13a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1Z"/>"#,
        Icon::Clock => r#"<circle cx="8" cy="8" r="5.8"/><path d="M8 4.8V8l2.2 1.4"/>"#,
        // Smaller than its box and thinner than the set: a stopped row's mark is a hint, not a status (Hayden,
        // t-ma3l82ap). The box stays ROW_ICON, as every row icon's must.
        Icon::Sleeping => r#"<path d="M4.5 9h3l-3 3.5h3M9 5h2.5L9 8h2.5" stroke-width="1.2"/>"#,
        Icon::StatusOpen => r#"<circle cx="8" cy="8" r="5.8"/>"#,
        Icon::Task => r##"<circle cx="8" cy="8" r="5.8"/><circle cx="8" cy="8" r="1.7" fill="#000"/>"##,
        Icon::StatusInProgress => r##"<circle cx="8" cy="8" r="5.8"/><path d="M8 4.6a3.4 3.4 0 0 1 0 6.8Z" fill="#000"/>"##,
        Icon::StatusDone => {
            r##"<mask id="m"><rect width="16" height="16" fill="#fff" stroke="none"/><path d="M5.2 8.2l1.9 1.9 3.8-4" stroke="#000" stroke-width="1.6"/></mask><circle cx="8" cy="8" r="6.4" fill="#000" stroke="none" mask="url(#m)"/>"##
        }
        Icon::StatusCancelled => {
            r##"<mask id="m"><rect width="16" height="16" fill="#fff" stroke="none"/><path d="M5.8 5.8l4.4 4.4M10.2 5.8l-4.4 4.4" stroke="#000" stroke-width="1.6"/></mask><circle cx="8" cy="8" r="6.4" fill="#000" stroke="none" mask="url(#m)"/>"##
        }
    }
}

const ALL: [Icon; 73] = [
    Icon::List,
    Icon::Board,
    Icon::Layers,
    Icon::Search,
    Icon::Filter,
    Icon::Bookmark,
    Icon::Check,
    Icon::More,
    Icon::MoreVertical,
    Icon::ChevronDown,
    Icon::ChevronRight,
    Icon::ChevronLeft,
    Icon::Tag,
    Icon::Ban,
    Icon::Terminal,
    Icon::Copy,
    Icon::Close,
    Icon::Retry,
    Icon::Plus,
    Icon::GitBranch,
    Icon::GitCommit,
    Icon::Play,
    Icon::Code,
    Icon::Chat,
    Icon::Message,
    Icon::Document,
    Icon::Folder,
    Icon::Clock,
    Icon::Sleeping,
    Icon::StatusOpen,
    Icon::StatusInProgress,
    Icon::StatusDone,
    Icon::StatusCancelled,
    Icon::Task,
    Icon::Sidebar,
    Icon::Minus,
    Icon::Expand,
    Icon::Collapse,
    Icon::Alert,
    Icon::User,
    Icon::Pencil,
    Icon::Trash,
    Icon::Send,
    Icon::Rows,
    Icon::Columns,
    Icon::PullRequest,
    Icon::PullRequestDraft,
    Icon::PullRequestMerged,
    Icon::PullRequestClosed,
    Icon::Issue,
    Icon::IssueClosed,
    Icon::Inbox,
    Icon::ExternalLink,
    Icon::Chart,
    Icon::Settings,
    Icon::Archive,
    Icon::Info,
    Icon::Lightbulb,
    Icon::Report,
    Icon::Octagon,
    Icon::Stop,
    Icon::ArrowDown,
    Icon::ArrowUp,
    Icon::Monitor,
    Icon::Image,
    Icon::Wrap,
    Icon::Crosshair,
    Icon::Bell,
    Icon::ListPlus,
    Icon::Paperclip,
    Icon::Share,
    Icon::Shield,
    Icon::ShieldOff,
];

/// `svg().data` keeps a `&'static [u8]`: each source is built and leaked once.
fn bytes(icon: Icon) -> &'static [u8] {
    static CACHE: std::sync::LazyLock<Vec<&'static [u8]>> = std::sync::LazyLock::new(|| ALL.iter().map(|i| &*Box::leak(format!("{HEAD}{}</svg>", body(*i)).into_bytes().into_boxed_slice())).collect());
    CACHE[ALL.iter().position(|i| *i == icon).expect("every icon is in ALL")]
}

pub fn icon(icon: Icon, size: f32, color: Hsla) -> Svg {
    svg().data(bytes(icon)).size(z(size)).flex_none().text_color(color)
}

/// A program's own mark from the programs table. A tinted one is a mask in
/// `color`; an untinted one keeps its own colors.
pub fn program_mark(path: &str, tint: bool, size: f32, color: Hsla) -> AnyElement {
    if tint {
        svg().path(SharedString::from(path.to_owned())).size(z(size)).flex_none().text_color(color).into_any_element()
    } else {
        img(SharedString::from(path.to_owned())).size(z(size)).flex_none().into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{ALL, bytes};

    #[test]
    fn the_task_icon_is_a_ring_with_a_centre_dot_and_not_the_open_status_circle() {
        let task = std::str::from_utf8(bytes(super::Icon::Task)).unwrap();
        assert_eq!(task.matches("<circle").count(), 2);
        assert_ne!(task, std::str::from_utf8(bytes(super::Icon::StatusOpen)).unwrap());
    }

    #[test]
    fn every_icon_is_a_whole_svg() {
        for i in ALL {
            let text = std::str::from_utf8(bytes(i)).unwrap();
            assert!(text.starts_with("<svg") && text.ends_with("</svg>"), "{i:?}");
        }
    }
}
