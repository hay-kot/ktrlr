//! What a joined share draws in the place of a picture in the host's Markdown.

use std::cell::RefCell;
use std::sync::Arc;

use gpui::*;

use crate::markdown::ImageResolver;
use crate::settings::color as c;
use crate::ui;

/// Loads nothing: a picture's address is the host's, and asking for it would tell a stranger's server who reads.
#[derive(Default)]
pub struct Pictures(RefCell<Option<(Hsla, Hsla, Arc<Image>)>>);

impl Pictures {
    pub fn resolver(&self) -> ImageResolver {
        let (line, ink) = (c("border"), c("dim"));
        let mut held = self.0.borrow_mut();
        let picture = match &*held {
            Some((for_line, for_ink, picture)) if (*for_line, *for_ink) == (line, ink) => picture.clone(),
            _ => {
                let picture = Arc::new(Image::from_bytes(ImageFormat::Svg, picture_svg(line, ink).into_bytes()));
                *held = Some((line, ink, picture.clone()));
                picture
            }
        };
        Arc::new(move |_| ImageSource::Image(picture.clone()))
    }
}

/// A framed picture mark, in the place of every picture.
fn picture_svg(line: Hsla, ink: Hsla) -> String {
    let (line, ink) = (ui::button::hex_of(line), ui::button::hex_of(ink));
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="96" viewBox="0 0 160 96" fill="none"><rect x="0.5" y="0.5" width="159" height="95" rx="7.5" stroke="{line}"/><g transform="translate(64 32) scale(2)" stroke="{ink}" stroke-width="1" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="2.5" width="11" height="11" rx="1.8"/><circle cx="6" cy="6" r="1.1"/><path d="M13.5 10.5 10.5 7.5 3.5 13.5"/></g></svg>"##
    )
}

#[cfg(test)]
mod tests {
    use gpui::{ImageSource, SharedUri};

    #[gpui::test]
    fn no_picture_is_ever_loaded_and_each_has_a_mark_in_its_place(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let pictures = super::Pictures::default().resolver();
        for address in ["https://example.com/a.png", "http://127.0.0.1:9/a.png", "img/a.png", "/etc/hosts", "file:///etc/hosts", "data:image/png;base64,AA=="] {
            assert!(matches!(pictures(&SharedUri::from(address.to_owned())), ImageSource::Image(_)), "{address} is not asked for");
        }
    }
}
