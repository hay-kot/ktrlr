//! Images in the conversation view. An item names its images (`images`, each an id, a name and maybe a path); the
//! bytes come from `conversation.image` on the daemon of the session's machine, never from this machine's disk.
//! A thumbnail opens the `conversation-image` view kind full size, in a modal overlay the window opens, as a Drive
//! diagram does.

use std::sync::Arc;

use base64::Engine as _;
use gpui::*;
use serde_json::{Value, json};

use crate::settings::{color as c, z};
use crate::ui::{self, Icon, tokens};

pub const VIEW: &str = "conversation-image";

/// The header row's height, in design px, as the diagram overlay's.
const HEADER_HEIGHT: f32 = 36.0;

/// An image as a view holds it: asked for, drawn, or not to be had.
#[derive(Clone)]
pub enum Loaded {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

/// Reads image `image` of a conversation (`session`, and `terminal` for an extra agent) through the daemon and decodes
/// it, off the main thread. The view
/// that asked redraws itself with the result: gpui's asset cache notifies whichever view drew the image first, and a
/// cached conversation pane drawn inside a list can miss that and keep an empty box.
pub fn load(session: &str, terminal: Option<&str>, image: &str) -> Result<Arc<RenderImage>, String> {
    if cfg!(test) {
        return Err("no daemon under test".to_owned());
    }
    let mut params = json!({ "session": session, "image": image });
    if let Some(terminal) = terminal {
        params["terminal"] = json!(terminal);
    }
    let result = crate::daemon::call("conversation.image", params).map_err(|e| e.message).and_then(|reply| decode(&reply));
    if let Err(e) = &result {
        tracing::warn!(session, image, "cannot show a conversation image: {}", ktrlr_proto::log::redact(e));
    }
    result
}

/// `conversation.image`'s answer as an image gpui draws.
fn decode(reply: &Value) -> Result<Arc<RenderImage>, String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["data"].as_str().unwrap_or_default()).map_err(|e| e.to_string())?;
    decode_bytes(&bytes).map_err(|e| format!("{e} ({})", reply["media_type"].as_str().unwrap_or_default()))
}

/// An image file's bytes as an image gpui draws: BGRA pixels, as `RenderImage` takes them.
pub fn decode_bytes(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    let mut pixels = image::load_from_memory(bytes).map_err(|e| e.to_string())?.into_rgba8();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(pixels)])))
}

/// The image as a view draws it: the picture, an empty box while it loads, or the note.
pub fn element(loaded: &Loaded, fit: ObjectFit) -> AnyElement {
    match loaded {
        Loaded::Ready(image) => img(ImageSource::Render(image.clone())).size_full().object_fit(fit).into_any_element(),
        Loaded::Loading => div().into_any_element(),
        Loaded::Failed => not_available(),
    }
}

/// What a thumbnail hands the window to open full size: the overlay view's props.
pub fn props(session: &str, terminal: Option<&str>, image: &Value) -> Value {
    json!({ "session": session, "terminal": terminal, "image": image["id"], "name": image["name"], "path": image["path"] })
}

/// What the view asks the window to do: the window owns the overlay.
pub enum ImageViewEvent {
    Close,
}

impl EventEmitter<ImageViewEvent> for ImageView {}

/// One image full size: fitted to the overlay, never larger than its own pixels.
pub struct ImageView {
    session: String,
    terminal: Option<String>,
    image: String,
    name: String,
    path: Option<String>,
    loaded: Loaded,
}

impl ImageView {
    pub fn from_props(props: &Value, cx: &mut Context<Self>) -> Self {
        let text = |key: &str| props[key].as_str().unwrap_or_default().to_owned();
        let terminal = props["terminal"].as_str().map(str::to_owned);
        let view = ImageView { session: text("session"), terminal, image: text("image"), name: text("name"), path: props["path"].as_str().map(str::to_owned), loaded: Loaded::Loading };
        let (session, terminal, image) = (view.session.clone(), view.terminal.clone(), view.image.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { load(&session, terminal.as_deref(), &image) }).await;
            let _ = this.update(cx, |this, cx| {
                this.loaded = result.map_or(Loaded::Failed, Loaded::Ready);
                cx.notify();
            });
        })
        .detach();
        view
    }
}

/// The quiet note an image shows when its bytes can't be had.
pub fn not_available() -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(z(6.0))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .child(ui::icon(Icon::Image, ui::sidebar_icons::ROW_ICON, c("dim")))
        .child("Image not available")
        .into_any_element()
}

impl Render for ImageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|_, _, _, cx| cx.emit(ImageViewEvent::Close));
        div()
            .flex()
            .flex_col()
            .size_full()
            .text_color(c("foreground"))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(z(HEADER_HEIGHT))
                    .px(z(12.0))
                    .gap(z(8.0))
                    .text_size(z(tokens::text::BODY))
                    .child(div().flex_none().child(self.name.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_color(c("dim")).text_size(z(tokens::text::DETAIL)).children(self.path.clone()))
                    .child(
                        ui::icon_button("conversation-image-close", Icon::Close, false)
                            .debug_selector(|| "conversation-image-close".into())
                            .tooltip(|_, cx| cx.new(|_| ui::Tip("Close".into())).into())
                            .on_click(close),
                    ),
            )
            .child(div().flex().flex_1().min_h_0().items_center().justify_center().p(z(12.0)).child(element(&self.loaded, ObjectFit::ScaleDown)))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{decode, props};
    use base64::Engine as _;
    use serde_json::json;

    #[test]
    fn an_answer_decodes_to_bgra_pixels() {
        let mut png = Vec::new();
        image::RgbaImage::from_raw(1, 1, vec![10, 20, 30, 255]).unwrap().write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let image = decode(&json!({ "media_type": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(&png) })).unwrap();
        assert_eq!(image.as_bytes(0).unwrap(), [30, 20, 10, 255]);
        assert!(decode(&json!({ "media_type": "image/png", "data": "not base64!" })).is_err());
        assert!(decode(&json!({ "media_type": "image/png", "data": "AAAA" })).is_err());
    }

    #[test]
    fn props_carry_what_the_overlay_shows() {
        let props = props("local/s-1", Some("claude-2"), &json!({ "id": "img-1", "name": "shot.png", "path": "/tmp/shot.png", "available": true }));
        assert_eq!(
            (props["session"].as_str(), props["terminal"].as_str(), props["image"].as_str(), props["name"].as_str(), props["path"].as_str()),
            (Some("local/s-1"), Some("claude-2"), Some("img-1"), Some("shot.png"), Some("/tmp/shot.png"))
        );
    }
}
