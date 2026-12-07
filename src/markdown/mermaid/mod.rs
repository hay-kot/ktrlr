//! Mermaid text to an SVG that GPUI's own SVG renderer draws, and the cache between the two.
//!
//! merman lays the diagram out in Rust, so nothing here runs JavaScript or needs a web view.
//! `render` is pure and works on any thread. `Diagrams` is the app-wide cache the reader asks
//! for a fence's diagram and its raster.

pub mod card;
pub mod view;

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, EntityId, Global, Hsla, ParsedSvg, RenderImage, Rgba, Size, SvgSize, size};
use serde_json::{Value, json};
use smallvec::SmallVec;

/// A render past this is cancelled: a hostile fence must not hold a background thread.
const RENDER_DEADLINE: Duration = Duration::from_secs(10);
const MAX_RUNNING: usize = 2;
const MAX_ENTRIES: usize = 64;
const MAX_RASTER_BYTES: usize = 96 * 1024 * 1024;
const MAX_RASTER_PIXELS: f32 = 16_700_000.0;
/// Rasters come in 1/4 steps of scale so a small zoom move reuses one.
const SCALE_STEPS_PER_UNIT: f32 = 4.0;
/// GPUI rasterizes `ScaleFactor(s)` at `s * 2` for a smoother result (`SMOOTH_SVG_SCALE_FACTOR`).
const GPUI_SMOOTHING: f32 = 2.0;

#[derive(Clone, Debug)]
pub struct RenderedSvg {
    pub svg: String,
    /// The diagram's own size in px.
    pub size: Size<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RenderError {
    /// Mermaid refused the text: its message and, when it names one, the 1-based line.
    Syntax {
        message: String,
        line: Option<usize>,
    },
    /// The SVG broke a rule `check_svg` enforces, or the renderer failed.
    Failed(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::Syntax { message, .. } | RenderError::Failed(message) => {
                f.write_str(message)
            }
        }
    }
}

type RenderFn = Arc<dyn Fn(&str, &Value) -> Result<RenderedSvg, RenderError> + Send + Sync>;

// ---- theme ----

fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: 1.0,
    }
    .into()
}

/// khroma, which Mermaid uses to derive colors, parses hex but not `hsla()` reliably.
fn hex(color: Hsla) -> String {
    let c = Rgba::from(color);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
}

/// Mermaid's `themeVariables` from ktrlr's theme tokens (`chrome`, `foreground`, `border`,
/// `muted`, `accent`, `danger`). Every color is `#rrggbb`. The font family stays merman's
/// default because its text measurer models that stack, so boxes fit their labels.
pub fn theme_variables(token: &impl Fn(&str) -> Hsla, dark: bool) -> Value {
    let (chrome, foreground, border, muted, accent, danger) = (
        token("chrome"),
        token("foreground"),
        token("border"),
        token("muted"),
        token("accent"),
        token("danger"),
    );
    let node_fill = hex(mix(chrome, foreground, 0.06));
    let node_border = hex(mix(border, foreground, 0.25));
    let text = hex(foreground);
    let line = hex(muted);
    let cluster_fill = hex(mix(chrome, foreground, 0.03));
    let note_fill = hex(mix(chrome, accent, 0.15));
    json!({
        "darkMode": dark,
        "background": hex(chrome),
        "fontSize": "14px",
        "primaryColor": node_fill, "mainBkg": node_fill, "actorBkg": node_fill, "labelBoxBkgColor": node_fill,
        "primaryBorderColor": node_border, "nodeBorder": node_border, "actorBorder": node_border,
        "labelBoxBorderColor": node_border,
        "primaryTextColor": text, "textColor": text, "nodeTextColor": text, "actorTextColor": text,
        "labelTextColor": text, "signalTextColor": text,
        "lineColor": line, "signalColor": line, "arrowheadColor": line,
        "secondaryColor": hex(mix(chrome, foreground, 0.10)),
        "tertiaryColor": cluster_fill, "clusterBkg": cluster_fill,
        "clusterBorder": hex(border),
        "edgeLabelBackground": hex(chrome),
        "noteBkgColor": note_fill, "noteBorderColor": hex(accent), "noteTextColor": text,
        "errorBkgColor": hex(mix(chrome, danger, 0.2)), "errorTextColor": hex(danger),
    })
}

/// `theme_variables` for the theme the app shows now.
pub fn app_theme_variables() -> Value {
    let token = |name: &str| match name {
        "danger" => crate::ui::danger(),
        name => crate::settings::color(name),
    };
    theme_variables(&token, crate::settings::get().dark)
}

/// The site config every render starts from. `htmlLabels: false` keeps labels as SVG text (no
/// `foreignObject`, which usvg cannot draw), and `useMaxWidth: false` gives the SVG its real size.
pub fn config(theme_variables: &Value) -> Value {
    json!({
        "theme": "base",
        "themeVariables": theme_variables,
        "look": "classic",
        "htmlLabels": false,
        "securityLevel": "strict",
        "layout": "dagre",
        "flowchart": { "useMaxWidth": false },
        "sequence": { "useMaxWidth": false },
        "er": { "useMaxWidth": false },
        "state": { "useMaxWidth": false },
    })
}

pub fn renderer(config: &Value) -> merman::Renderer {
    merman::Renderer::new().with_presentation_engine(
        merman::MermaidEngine::new()
            .with_site_config(merman::SourcePresentationConfig::from_value(config.clone())),
    )
}

// ---- render ----

pub fn render(renderer: &merman::Renderer, source: &str) -> Result<RenderedSvg, RenderError> {
    let control = merman::OperationControl::new().with_deadline(RENDER_DEADLINE);
    let output = renderer
        .render_svg_with(source, renderer.default_svg_request(), control)
        .map_err(|error| render_error(&error, source))?;
    let svg = output.svg().to_string();
    check_svg(&svg).map_err(RenderError::Failed)?;
    let size =
        svg_size(&svg).ok_or_else(|| RenderError::Failed("the diagram has no size".into()))?;
    Ok(RenderedSvg { svg, size })
}

fn render_error(error: &merman::RenderError, source: &str) -> RenderError {
    match error {
        merman::RenderError::Parse(_) | merman::RenderError::NoDiagram => RenderError::Syntax {
            message: error.to_string(),
            line: error_line(error, source),
        },
        merman::RenderError::Cancelled(_) => RenderError::Failed("Mermaid took too long".into()),
        other => RenderError::Failed(other.to_string()),
    }
}

/// The 1-based line within `source` that a parse error names: from the diagnostic's byte span
/// when it has one, else from a `line N` in its message.
pub fn error_line(error: &merman::RenderError, source: &str) -> Option<usize> {
    let merman::RenderError::Parse(diagnostic) = error else {
        return None;
    };
    let from_span = diagnostic
        .terminal_diagnostic_details()
        .span
        .filter(|span| span.start <= source.len())
        .map(|span| {
            let start = (0..=span.start)
                .rev()
                .find(|&i| source.is_char_boundary(i))
                .unwrap_or(0);
            source[..start].matches('\n').count() + 1
        });
    from_span.or_else(|| line_in_message(&diagnostic.to_string()))
}

fn line_in_message(message: &str) -> Option<usize> {
    let lower = message.to_ascii_lowercase();
    let after = &lower[lower.find("line ")? + "line ".len()..];
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|&line| line > 0)
}

/// The size from the root `viewBox`, else its `width` and `height`.
fn svg_size(svg: &str) -> Option<Size<f32>> {
    let root = &svg[svg.find("<svg")?..];
    let root = &root[..root.find('>')?];
    let attribute = |name: &str| -> Option<&str> {
        let marker = format!(" {name}=\"");
        let start = root.find(&marker)? + marker.len();
        Some(&root[start..start + root[start..].find('"')?])
    };
    let from_view_box = || {
        let numbers: Vec<f32> = attribute("viewBox")?
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse().ok())
            .collect();
        (numbers.len() == 4).then(|| size(numbers[2], numbers[3]))
    };
    let from_dimensions = || {
        let px = |name| attribute(name)?.trim_end_matches("px").parse::<f32>().ok();
        Some(size(px("width")?, px("height")?))
    };
    from_view_box()
        .or_else(from_dimensions)
        .filter(|s| s.width > 0.0 && s.height > 0.0)
}

/// Refuses an SVG GPUI could not draw safely: a `foreignObject` or `script`, or an `href` that
/// is not a `data:` URL or a same-document `#id`. GPUI reads the local file an `<image>` href
/// names (as `refuse_svg_file_references` in ktrlr-shell guards against). A `<style>` sheet is
/// allowed: merman writes one and usvg applies it.
pub fn check_svg(svg: &str) -> Result<(), String> {
    let lower = svg.to_ascii_lowercase();
    for tag in ["<foreignobject", "<script"] {
        if lower.contains(tag) {
            return Err(format!("the diagram contains {}>", &tag));
        }
    }
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("href") {
        rest = &rest[at + "href".len()..];
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            continue;
        };
        let value = &value[1..];
        let value = &value[..value.find(quote).unwrap_or(value.len())];
        if !(value.starts_with("data:") || value.starts_with('#')) {
            return Err(format!("the diagram references \"{value}\""));
        }
    }
    Ok(())
}

// ---- cache ----

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    source: u64,
    theme: u64,
}

#[derive(Clone)]
pub enum Entry {
    Pending,
    Ready {
        svg: Arc<ParsedSvg>,
        size: Size<f32>,
        /// The SVG text, kept so `drive.diagrams --out` can write it.
        text: Arc<str>,
        /// Rasters by scale bucket (quarter steps of scale).
        rasters: SmallVec<[(u32, Arc<RenderImage>); 2]>,
    },
    Failed(RenderError),
}

struct Slot {
    entry: Entry,
    last_used: u64,
    waiting: Vec<EntityId>,
    rasters_pending: HashSet<u32>,
}

struct Job {
    key: Key,
    source: String,
    theme: Value,
}

pub struct Diagrams {
    render: RenderFn,
    theme: Box<dyn Fn() -> Value>,
    slots: HashMap<Key, Slot>,
    queue: VecDeque<Job>,
    running: usize,
    clock: u64,
}

impl Global for Diagrams {}

fn hash_of(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn raster_bytes(image: &RenderImage) -> usize {
    let size = image.size(0);
    size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
}

impl Diagrams {
    /// The cache the app uses: merman, one renderer per theme.
    pub fn install(cx: &mut App) {
        let renderers: Mutex<HashMap<u64, Arc<merman::Renderer>>> = Mutex::new(HashMap::new());
        let render: RenderFn = Arc::new(move |source, theme_vars| {
            let renderer = {
                let mut renderers = renderers.lock().unwrap_or_else(|e| e.into_inner());
                if renderers.len() > 4 {
                    renderers.clear();
                }
                renderers
                    .entry(hash_of(&theme_vars.to_string()))
                    .or_insert_with(|| Arc::new(renderer(&config(theme_vars))))
                    .clone()
            };
            render(&renderer, source)
        });
        cx.set_global(Self::new(render, Box::new(app_theme_variables)));
    }

    pub fn new(render: RenderFn, theme: Box<dyn Fn() -> Value>) -> Self {
        Self {
            render,
            theme,
            slots: HashMap::new(),
            queue: VecDeque::new(),
            running: 0,
            clock: 0,
        }
    }

    /// The entry for `source` in the current theme. A miss starts a render, and `notify` (the
    /// fence's entity) is woken when it settles.
    pub fn get(cx: &mut App, source: &str, notify: EntityId) -> (Key, Entry) {
        let this = cx.global_mut::<Self>();
        let theme = (this.theme)();
        let key = Key {
            source: hash_of(&source),
            theme: hash_of(&theme.to_string()),
        };
        this.clock += 1;
        let clock = this.clock;
        if let Some(slot) = this.slots.get_mut(&key) {
            slot.last_used = clock;
            if matches!(slot.entry, Entry::Pending) && !slot.waiting.contains(&notify) {
                slot.waiting.push(notify);
            }
            return (key, slot.entry.clone());
        }
        this.slots.insert(
            key,
            Slot {
                entry: Entry::Pending,
                last_used: clock,
                waiting: vec![notify],
                rasters_pending: HashSet::new(),
            },
        );
        this.queue.push_back(Job {
            key,
            source: source.to_string(),
            theme,
        });
        this.trim(key);
        Self::pump(cx);
        (key, Entry::Pending)
    }

    /// The newest raster of `source` under a key other than `current` (another theme), with its
    /// diagram's size: shown faded while the current theme's diagram or raster is on its way.
    pub fn stale(cx: &App, source: &str, current: Key) -> Option<(Size<f32>, Arc<RenderImage>)> {
        let source = hash_of(&source);
        cx.global::<Self>()
            .slots
            .iter()
            .filter(|(key, _)| key.source == source && **key != current)
            .filter_map(|(_, slot)| match &slot.entry {
                Entry::Ready { size, rasters, .. } => rasters
                    .last()
                    .map(|(_, image)| (slot.last_used, *size, image.clone())),
                _ => None,
            })
            .max_by_key(|(last_used, ..)| *last_used)
            .map(|(_, size, image)| (size, image))
    }

    /// A raster at `scale` (device px per diagram px), made on the background executor. Until
    /// that bucket is ready this returns another bucket's raster of the diagram, or `None` when it
    /// has none.
    pub fn raster(
        cx: &mut App,
        key: Key,
        scale: f32,
        notify: EntityId,
    ) -> Option<Arc<RenderImage>> {
        let this = cx.global_mut::<Self>();
        this.clock += 1;
        let clock = this.clock;
        let slot = this.slots.get_mut(&key)?;
        slot.last_used = clock;
        let Entry::Ready {
            svg, size, rasters, ..
        } = &slot.entry
        else {
            return None;
        };
        let bucket = scale_bucket(scale, *size);
        if let Some((_, image)) = rasters.iter().find(|(b, _)| *b == bucket) {
            return Some(image.clone());
        }
        let fallback = rasters
            .iter()
            .min_by_key(|(b, _)| b.abs_diff(bucket))
            .map(|(_, image)| image.clone());
        if !slot.waiting.contains(&notify) {
            slot.waiting.push(notify);
        }
        if slot.rasters_pending.insert(bucket) {
            let (svg, renderer) = (svg.clone(), cx.svg_renderer());
            let scale = bucket as f32 / SCALE_STEPS_PER_UNIT;
            cx.spawn(async move |cx| {
                let image = cx
                    .background_executor()
                    .spawn(async move {
                        renderer
                            .render_parsed(&svg, SvgSize::ScaleFactor(scale))
                            .ok()
                    })
                    .await;
                cx.update(|cx| Self::raster_settled(cx, key, bucket, image));
            })
            .detach();
        }
        fallback
    }

    fn raster_settled(cx: &mut App, key: Key, bucket: u32, image: Option<Arc<RenderImage>>) {
        let this = cx.global_mut::<Self>();
        let Some(slot) = this.slots.get_mut(&key) else {
            return;
        };
        slot.rasters_pending.remove(&bucket);
        if let (Entry::Ready { rasters, .. }, Some(image)) = (&mut slot.entry, image) {
            rasters.push((bucket, image));
        }
        let waiting = std::mem::take(&mut slot.waiting);
        this.trim(key);
        for id in waiting {
            cx.notify(id);
        }
    }

    fn pump(cx: &mut App) {
        loop {
            let this = cx.global_mut::<Self>();
            if this.running >= MAX_RUNNING {
                return;
            }
            let Some(job) = this.queue.pop_front() else {
                return;
            };
            this.running += 1;
            let (render, renderer) = (this.render.clone(), cx.svg_renderer());
            cx.spawn(async move |cx| {
                let key = job.key;
                let settled = cx
                    .background_executor()
                    .spawn(async move {
                        let rendered = render(&job.source, &job.theme)?;
                        let parsed = renderer
                            .parse_svg(rendered.svg.as_bytes())
                            .map_err(|error| RenderError::Failed(error.to_string()))?;
                        Ok::<_, RenderError>((rendered, parsed))
                    })
                    .await;
                cx.update(|cx| Self::settled(cx, key, settled));
            })
            .detach();
        }
    }

    fn settled(cx: &mut App, key: Key, result: Result<(RenderedSvg, ParsedSvg), RenderError>) {
        let this = cx.global_mut::<Self>();
        this.running -= 1;
        let mut waiting = Vec::new();
        if let Some(slot) = this.slots.get_mut(&key) {
            slot.entry = match result {
                Ok((rendered, parsed)) => Entry::Ready {
                    svg: Arc::new(parsed),
                    size: rendered.size,
                    text: rendered.svg.into(),
                    rasters: SmallVec::new(),
                },
                Err(error) => Entry::Failed(error),
            };
            waiting = std::mem::take(&mut slot.waiting);
        }
        this.trim(key);
        Self::pump(cx);
        for id in waiting {
            cx.notify(id);
        }
    }

    /// Drops the least recently used entries past `MAX_ENTRIES`, then the least recently used
    /// rasters past `MAX_RASTER_BYTES`. `keep` and in-flight renders stay.
    fn trim(&mut self, keep: Key) {
        while self.slots.len() > MAX_ENTRIES {
            let oldest = self
                .slots
                .iter()
                .filter(|(key, slot)| **key != keep && !matches!(slot.entry, Entry::Pending))
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(key, _)| *key);
            let Some(oldest) = oldest else { break };
            self.slots.remove(&oldest);
        }
        let bytes = |slots: &HashMap<Key, Slot>| -> usize {
            slots
                .values()
                .map(|slot| match &slot.entry {
                    Entry::Ready { rasters, .. } => {
                        rasters.iter().map(|(_, image)| raster_bytes(image)).sum()
                    }
                    _ => 0,
                })
                .sum()
        };
        while bytes(&self.slots) > MAX_RASTER_BYTES {
            let oldest = self
                .slots
                .iter()
                .filter(|(key, slot)| {
                    **key != keep && matches!(&slot.entry, Entry::Ready { rasters, .. } if !rasters.is_empty())
                })
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(key, _)| *key);
            let Some(oldest) = oldest else { break };
            if let Some(Entry::Ready { rasters, .. }) =
                self.slots.get_mut(&oldest).map(|slot| &mut slot.entry)
            {
                rasters.clear();
            }
        }
    }
}

/// `scale` rounded up to the next quarter step, held under `MAX_RASTER_PIXELS` device pixels.
fn scale_bucket(scale: f32, size: Size<f32>) -> u32 {
    let wanted = (scale * SCALE_STEPS_PER_UNIT).ceil().max(1.0);
    let area = (size.width * size.height).max(1.0);
    let cap = ((MAX_RASTER_PIXELS / area).sqrt() / GPUI_SMOOTHING * SCALE_STEPS_PER_UNIT).floor();
    wanted.min(cap.max(1.0)) as u32
}

/// A cache with a fake render function, for the tests of what draws the diagrams.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub const TINY_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" height=\"100\" viewBox=\"0 0 200 100\"><rect width=\"200\" height=\"100\" fill=\"red\"/></svg>";

    /// Installs the cache. The returned counter is the theme: a new value is a theme change.
    pub fn install(
        cx: &mut App,
        render: impl Fn(&str) -> Result<RenderedSvg, RenderError> + Send + Sync + 'static,
    ) -> Arc<std::sync::atomic::AtomicUsize> {
        let render: RenderFn = Arc::new(move |source, _| render(source));
        let theme = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let current = theme.clone();
        cx.set_global(Diagrams::new(
            render,
            Box::new(move || json!({ "t": current.load(std::sync::atomic::Ordering::SeqCst) })),
        ));
        theme
    }

    pub fn tiny() -> Result<RenderedSvg, RenderError> {
        Ok(RenderedSvg {
            svg: TINY_SVG.into(),
            size: size(200.0, 100.0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, hsla};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn merman_render(source: &str) -> Result<RenderedSvg, RenderError> {
        render(&renderer(&config(&app_like_theme(true))), source)
    }

    fn app_like_theme(dark: bool) -> Value {
        theme_variables(&token_set(dark), dark)
    }

    fn token_set(dark: bool) -> impl Fn(&str) -> Hsla {
        move |name| {
            let (l_dark, l_light) = match name {
                "chrome" => (0.1, 0.96),
                "foreground" => (0.9, 0.1),
                "border" => (0.2, 0.9),
                "muted" => (0.55, 0.35),
                "accent" => (0.6, 0.5),
                _ => (0.6, 0.6),
            };
            hsla(0.6, 0.3, if dark { l_dark } else { l_light }, 1.0)
        }
    }

    #[test]
    fn diagram_families_render_to_a_checked_svg_with_a_size() {
        for source in [
            "flowchart TD\n  A[Start] --> B{Ok?}\n  B -->|yes| C[Done]\n  B -->|no| A",
            "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-->>Alice: Hi",
            "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Busy: go\n  Busy --> [*]",
            "erDiagram\n  CUSTOMER ||--o{ ORDER : places\n  ORDER { int id }",
            "classDiagram\n  class Animal {\n    +String name\n    +eat()\n  }\n  Animal <|-- Dog",
        ] {
            let rendered = merman_render(source).unwrap_or_else(|e| panic!("{source}: {e}"));
            assert!(check_svg(&rendered.svg).is_ok(), "{source}");
            assert!(
                rendered.size.width > 0.0 && rendered.size.height > 0.0,
                "{source}"
            );
        }
    }

    #[test]
    fn multi_line_labels_render_as_svg_text() {
        let rendered =
            merman_render("flowchart LR\n  A[\"one\\ntwo\"] --> B[\"x<br/>y\"]").unwrap();
        assert!(!rendered.svg.contains("foreignObject"));
        assert!(rendered.svg.contains("two") && rendered.svg.contains('y'));
    }

    #[test]
    fn broken_source_is_a_syntax_error_with_its_line() {
        let error = merman_render("flowchart TD\n  A --> B\n  B --> [oops\n  C --> D").unwrap_err();
        let RenderError::Syntax { line, .. } = error else {
            panic!("{error:?}")
        };
        assert_eq!(line, Some(3));
    }

    #[test]
    fn text_without_a_diagram_header_is_a_syntax_error() {
        let error = merman_render("just some words").unwrap_err();
        assert!(matches!(error, RenderError::Syntax { .. }), "{error:?}");
    }

    #[test]
    fn line_in_message_reads_line_numbers() {
        assert_eq!(line_in_message("Parse error on line 7:\n..."), Some(7));
        assert_eq!(line_in_message("no position"), None);
        assert_eq!(line_in_message("line 0"), None);
    }

    #[test]
    fn check_svg_refuses_what_gpui_could_not_draw_safely() {
        for svg in [
            "<svg><foreignObject><p>x</p></foreignObject></svg>",
            "<svg><script>alert(1)</script></svg>",
            "<svg><image href=\"file:///etc/hosts\"/></svg>",
            "<svg><image xlink:href='https://example.com/a.png'/></svg>",
            "<svg><image HREF=\"a.png\"/></svg>",
        ] {
            assert!(check_svg(svg).is_err(), "{svg}");
        }
        for svg in [
            "<svg><style>.a{fill:red}</style><rect class=\"a\"/></svg>",
            "<svg><image href=\"data:image/png;base64,AAAA\"/></svg>",
            "<svg><use xlink:href=\"#shape\"/></svg>",
        ] {
            assert!(check_svg(svg).is_ok(), "{svg}");
        }
    }

    #[test]
    fn theme_variables_are_hex_and_follow_dark_mode() {
        for dark in [true, false] {
            let vars = theme_variables(&token_set(dark), dark);
            assert_eq!(vars["darkMode"], json!(dark));
            for (name, value) in vars.as_object().unwrap() {
                let Some(text) = value.as_str() else { continue };
                if name == "fontSize" {
                    continue;
                }
                assert!(
                    text.len() == 7
                        && text.starts_with('#')
                        && text[1..].chars().all(|c| c.is_ascii_hexdigit()),
                    "{name}: {text}"
                );
            }
            assert!(vars.get("fontFamily").is_none());
        }
    }

    #[test]
    fn theme_key_changes_with_the_theme_only() {
        let key = |dark| hash_of(&app_like_theme(dark).to_string());
        assert_ne!(key(true), key(false));
        assert_eq!(key(true), key(true));
    }

    #[test]
    fn merman_svg_rasterizes_through_gpui() {
        let rendered = merman_render("flowchart LR\n  A[Start] --> B[End]").unwrap();
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        let parsed = renderer.parse_svg(rendered.svg.as_bytes()).unwrap();
        let image = renderer
            .render_parsed(&parsed, SvgSize::ScaleFactor(1.0))
            .unwrap();
        let pixels = image.as_bytes(0).unwrap();
        assert!(pixels.chunks_exact(4).any(|px| px[3] != 0));
    }

    #[test]
    fn scale_bucket_rounds_up_and_caps_pixels() {
        let small = size(100.0, 100.0);
        assert_eq!(scale_bucket(1.0, small), 4);
        assert_eq!(scale_bucket(1.01, small), 5);
        assert_eq!(scale_bucket(0.0, small), 1);
        let huge = size(20_000.0, 20_000.0);
        let bucket = scale_bucket(4.0, huge);
        let pixels = 20_000.0 * 20_000.0 * (bucket as f32 / 4.0 * 2.0).powi(2);
        assert!(bucket == 1 || pixels <= MAX_RASTER_PIXELS);
    }

    const TINY_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\" viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\" fill=\"red\"/></svg>";

    struct Fake {
        requests: Arc<Mutex<Vec<String>>>,
        theme: Arc<AtomicUsize>,
    }

    fn install_fake(cx: &mut TestAppContext) -> Fake {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let theme = Arc::new(AtomicUsize::new(0));
        let log = requests.clone();
        let render: RenderFn = Arc::new(move |source, _| {
            log.lock().unwrap().push(source.to_string());
            if source.starts_with("bad") {
                Err(RenderError::Syntax {
                    message: "bad".into(),
                    line: Some(1),
                })
            } else {
                Ok(RenderedSvg {
                    svg: TINY_SVG.into(),
                    size: size(10.0, 10.0),
                })
            }
        });
        let current = theme.clone();
        cx.update(|cx| {
            cx.set_global(Diagrams::new(
                render,
                Box::new(move || json!({ "t": current.load(Ordering::SeqCst) })),
            ))
        });
        Fake { requests, theme }
    }

    fn lookup(cx: &mut TestAppContext, source: &str) -> (Key, Entry) {
        cx.update(|cx| Diagrams::get(cx, source, EntityId::from(1u64)))
    }

    fn is_ready(entry: &Entry) -> bool {
        matches!(entry, Entry::Ready { .. })
    }

    #[gpui::test]
    fn cache_dedupes_requests_and_renders_a_new_theme_again(cx: &mut TestAppContext) {
        let fake = install_fake(cx);
        assert!(matches!(lookup(cx, "a").1, Entry::Pending));
        assert!(matches!(lookup(cx, "a").1, Entry::Pending));
        cx.run_until_parked();
        assert!(is_ready(&lookup(cx, "a").1));
        assert_eq!(fake.requests.lock().unwrap().len(), 1);

        let (old, _) = lookup(cx, "a");
        cx.update(|cx| Diagrams::raster(cx, old, 1.0, EntityId::from(1u64)));
        cx.run_until_parked();

        fake.theme.store(1, Ordering::SeqCst);
        let (new, entry) = lookup(cx, "a");
        assert!(matches!(entry, Entry::Pending));
        assert!(
            cx.update(|cx| Diagrams::stale(cx, "a", new).is_some()),
            "the old theme's raster stands in"
        );
        assert!(
            cx.update(|cx| Diagrams::stale(cx, "a", old).is_none()),
            "a key is never its own stand-in"
        );
        cx.run_until_parked();
        assert!(is_ready(&lookup(cx, "a").1));
        assert_eq!(fake.requests.lock().unwrap().len(), 2);
    }

    #[gpui::test]
    fn cache_keeps_a_failure(cx: &mut TestAppContext) {
        let fake = install_fake(cx);
        lookup(cx, "bad one");
        cx.run_until_parked();
        assert!(matches!(
            lookup(cx, "bad one").1,
            Entry::Failed(RenderError::Syntax { .. })
        ));
        assert_eq!(fake.requests.lock().unwrap().len(), 1);
    }

    #[gpui::test]
    fn cache_drops_the_least_recently_used_past_its_limit(cx: &mut TestAppContext) {
        let fake = install_fake(cx);
        for n in 0..MAX_ENTRIES {
            lookup(cx, &format!("d{n}"));
            cx.run_until_parked();
        }
        lookup(cx, "d0");
        lookup(cx, "extra");
        cx.run_until_parked();
        let before = fake.requests.lock().unwrap().len();
        assert!(is_ready(&lookup(cx, "d0").1));
        assert_eq!(fake.requests.lock().unwrap().len(), before);
        assert!(matches!(lookup(cx, "d1").1, Entry::Pending));
    }

    #[gpui::test]
    fn cache_rasters_once_per_bucket(cx: &mut TestAppContext) {
        install_fake(cx);
        let (key, _) = lookup(cx, "a");
        cx.run_until_parked();
        assert!(
            cx.update(|cx| Diagrams::raster(cx, key, 1.0, EntityId::from(1u64)))
                .is_none()
        );
        cx.run_until_parked();
        let image = cx
            .update(|cx| Diagrams::raster(cx, key, 1.0, EntityId::from(1u64)))
            .expect("raster");
        assert!(
            image
                .as_bytes(0)
                .unwrap()
                .chunks_exact(4)
                .any(|px| px[3] != 0)
        );
        let same = cx
            .update(|cx| Diagrams::raster(cx, key, 0.9, EntityId::from(1u64)))
            .expect("raster");
        assert!(Arc::ptr_eq(&image, &same));
    }

    /// Renders every Mermaid fence under `$KTRLR_MERMAID_VAULT` and prints the counts.
    #[test]
    #[ignore]
    fn vault_fences() {
        let Ok(root) = std::env::var("KTRLR_MERMAID_VAULT") else {
            panic!("set KTRLR_MERMAID_VAULT to a folder of Markdown files");
        };
        let renderer = renderer(&config(&app_like_theme(true)));
        let (mut ok, mut syntax, mut failed) = (0, 0, 0);
        let mut stack = vec![std::path::PathBuf::from(root)];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(
                    std::fs::read_dir(&path)
                        .unwrap()
                        .flatten()
                        .map(|e| e.path()),
                );
                continue;
            }
            if path.extension().is_none_or(|e| e != "md") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut body: Option<String> = None;
            for line in text.lines() {
                match &mut body {
                    None if line.trim_end() == "```mermaid" => body = Some(String::new()),
                    Some(b) if line.trim_end() == "```" => {
                        match render(&renderer, b) {
                            Ok(_) => ok += 1,
                            Err(RenderError::Syntax { message, line }) => {
                                syntax += 1;
                                println!("syntax {} line {line:?}: {message}", path.display());
                            }
                            Err(RenderError::Failed(message)) => {
                                failed += 1;
                                println!("failed {}: {message}", path.display());
                            }
                        }
                        body = None;
                    }
                    Some(b) => {
                        b.push_str(line);
                        b.push('\n');
                    }
                    None => {}
                }
            }
        }
        println!("mermaid vault: ok {ok}, syntax {syntax}, failed {failed}");
    }
}
