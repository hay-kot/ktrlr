//! Images in a Markdown document: a relative `![](img/a.png)` is read through the daemon of the
//! document's machine (`drive.file`, or `file.bytes` for a linked file's folder), so a remote
//! document shows its images. Any other URL keeps the text view's own handling.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui::{App, Asset, Image, ImageCacheError, ImageFormat, ImageSource, SharedString, Window};

use super::data::{Backend, file_folder, parse_file_folder};

/// The images of the document at `doc_path` in `project`. `version` (the document's modified time)
/// is part of each image's cache key, so a document that changed reads its images again.
pub fn resolver(
    backend: Arc<dyn Backend>,
    project: String,
    doc_path: String,
    version: String,
) -> crate::markdown::ImageResolver {
    // A linked file's folder is no boundary: its images may sit anywhere on its machine, so they
    // resolve against the file's absolute path, in a folder id with no folder of its own.
    let (project, doc_path) = match parse_file_folder(&project) {
        Some((machine, dir)) => (
            file_folder(machine, ""),
            format!("{}/{doc_path}", dir.trim_end_matches('/')),
        ),
        None => (project, doc_path),
    };
    Arc::new(move |uri| match beside(&doc_path, uri) {
        Some(path) => source(backend.clone(), project.clone(), path, version.clone()),
        None => uri.clone().into(),
    })
}

/// The image at `path` in `project`, read through the daemon of its machine. `version` is part of the cache key.
pub fn source(
    backend: Arc<dyn Backend>,
    project: String,
    path: String,
    version: String,
) -> ImageSource {
    let at = ImageAt {
        backend,
        project,
        path,
        version,
    };
    ImageSource::Custom(Arc::new(
        move |window: &mut Window, cx: &mut App| match window.use_asset::<DocImage>(&at, cx)? {
            Ok(image) => image.use_render_image(window, cx).map(Ok),
            Err(why) => Some(Err(ImageCacheError::Asset(why))),
        },
    ))
}

/// The path in the project of an image the document at `doc_path` names, for a relative reference only.
/// A URL with a scheme, an absolute path or one that climbs out of the project gives None. A `doc_path`
/// that starts with `/` (a linked file) gives a path that does too.
fn beside(doc_path: &str, uri: &str) -> Option<String> {
    let reference = uri.split(['#', '?']).next().unwrap_or_default();
    if reference.is_empty()
        || reference.starts_with('/')
        || reference.contains("://")
        || reference.starts_with("data:")
        || reference.starts_with("mailto:")
    {
        return None;
    }
    let rooted = doc_path.starts_with('/');
    let mut parts: Vec<String> = doc_path
        .trim_start_matches('/')
        .split('/')
        .map(str::to_owned)
        .collect();
    parts.pop();
    for segment in reference.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(crate::file_link::decode(name).ok()?),
        }
    }
    (!parts.is_empty()).then(|| format!("{}{}", if rooted { "/" } else { "" }, parts.join("/")))
}

#[derive(Clone)]
struct ImageAt {
    backend: Arc<dyn Backend>,
    project: String,
    path: String,
    version: String,
}

impl Hash for ImageAt {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (&self.project, &self.path, &self.version).hash(state);
    }
}

enum DocImage {}

impl Asset for DocImage {
    type Source = ImageAt;
    type Output = Result<Arc<Image>, SharedString>;

    fn load(at: ImageAt, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let file = at
                .backend
                .file(&at.project, &at.path)
                .map_err(|e| SharedString::from(format!("{}: {e:?}", at.path)))?;
            let format = ImageFormat::from_mime_type(&file.mime).ok_or_else(|| {
                SharedString::from(format!("{} is not an image ({})", at.path, file.mime))
            })?;
            Ok(Arc::new(Image::from_bytes(format, file.bytes)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::beside;

    #[test]
    fn a_relative_image_resolves_beside_its_document() {
        assert_eq!(
            beside("notes/plan.md", "img/a.png").as_deref(),
            Some("notes/img/a.png")
        );
        assert_eq!(
            beside("notes/plan.md", "./a.png?x=1#top").as_deref(),
            Some("notes/a.png")
        );
        assert_eq!(
            beside("notes/plan.md", "../shots/my%20shot.png").as_deref(),
            Some("shots/my shot.png")
        );
        assert_eq!(beside("plan.md", "a.png").as_deref(), Some("a.png"));
        assert_eq!(
            beside("/srv/notes/plan.md", "../shots/a.png").as_deref(),
            Some("/srv/shots/a.png")
        );
    }

    #[test]
    fn a_url_an_absolute_path_or_a_climb_out_keeps_the_text_view_s_handling() {
        for uri in [
            "https://example.com/a.png",
            "data:image/png;base64,AA==",
            "/etc/a.png",
            "../a.png",
            "",
        ] {
            assert_eq!(beside("plan.md", uri), None, "{uri}");
        }
    }
}
