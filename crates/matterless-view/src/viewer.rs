//! One picture, looked at properly.
//!
//! Clicking a picture in a message should make it bigger. That is the whole
//! feature, and without it a screenshot posted at 320 pixels is a screenshot
//! nobody can read -- and, because Save only ever lived on a file *card*, a
//! picture was also the one attachment that could not be kept at all.
//!
//! The picture is drawn from a texture of its own rather than from the atlas,
//! which is why `Piece::Shown` exists. The atlas is a fixed sheet shared by
//! every glyph and thumbnail on screen, allocated in shelves with no eviction:
//! a two-thousand-pixel photograph in it would push out the faces around it
//! and never give the room back. One picture at a time, in its own texture,
//! dropped when this shuts.
//!
//! Stepping wraps, as the app's does: with three attachments the one after the
//! last is the first, which is what a reader flicking through expects. Only
//! pictures and videos are steppable -- there is nothing to magnify about a
//! file card, so stepping never lands on one.

use matterless_layout::Fonts;
use matterless_layout::row::{RowLayout, Theme};
use matterless_paint::Run;
use matterless_render::Row;
use matterless_ui::input::{Input, Key};
use matterless_ui::{Placed, Rect};
use matterless_widgets::{Canvas, Named};

pub const NAME: &str = "viewer";

/// What this widget's hit boxes are called. The join and its inverse in one
/// place, so the press it answers and the box it registered cannot disagree.
fn named() -> Named {
    Named::new(NAME)
}

/// What the picture keeps clear of the window's edges, so it never reads as
/// the window itself.
const MARGIN: f32 = 48.0;
/// The bar along the bottom: the name on the left, the buttons on the right.
const BAR: f32 = 44.0;
const BUTTON: f32 = 30.0;
/// Between play and the frame steps either side of it, which are one control
/// and sit closer together than the bar's other buttons.
const STEP_GAP: f32 = 4.0;
/// The line a 16-pixel mark's ink is centred on, measured on the bar: on the
/// 18 of a label's line every icon sat two pixels low, on its own line box of
/// 22.4 one pixel high, on 20 one pixel low, and centred on this.
const MARK_LINE: f32 = 21.0;
const GAP: f32 = 8.0;
const PADDING: f32 = 12.0;
/// The message above what is looked at: how far from the top, how wide at
/// most -- past this a line is too long to read in one sweep -- and how many
/// lines of it under its author, which says what it is without taking the
/// picture's room.
const SAID_TOP: f32 = 16.0;
const SAID_WIDTH: f32 = 880.0;
const SAID_LINES: f32 = 4.0;
/// How far a picture can be zoomed past fitting the window.
const MOST_ZOOM: f32 = 16.0;
/// How much one notch of the wheel zooms: a notch is sixty pixels of turn.
const NOTCH_ZOOM: f32 = 1.25;
const NOTCH: f32 = 60.0;

/// The message the attachments came with, shown above them: what is looked at
/// was said in a conversation, and the one dimmed behind is too faint to read.
#[derive(Debug)]
struct Said {
    post_id: String,
    /// Its words and who said them, without what the viewer itself shows.
    post: matterless_render::PostRow,
    theme: Theme,
    custom: std::collections::HashMap<String, String>,
    /// Laid out at a width, and that width.
    laid: Option<(f32, RowLayout)>,
}

/// How wide the message is laid out in this window.
fn said_width(window: Rect) -> f32 {
    (window.width - MARGIN * 2.0 - PADDING * 2.0).clamp(40.0, SAID_WIDTH)
}

/// The most of the message shown: its author and `SAID_LINES` lines.
fn said_cap(theme: &Theme) -> f32 {
    theme.header_height + theme.line_height * SAID_LINES + theme.row_padding * 2.0
}

/// One attachment the viewer can show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looking {
    pub file_id: String,
    pub name: String,
    /// Whether the original is the right rendition: the server re-encodes a
    /// photograph and does not re-encode a GIF or an SVG.
    pub original: bool,
    /// A picture a message links to, from its own host: `file_id` is its URL.
    pub linked: bool,
    /// A video, played rather than looked at.
    pub video: bool,
    /// A text file, read rather than looked at.
    pub text: bool,
    /// A PDF, shown a page at a time.
    pub pdf: bool,
    /// A YouTube video a message links to, played by YouTube's own player
    /// over where a picture would be.
    pub youtube: Option<crate::youtube::Video>,
}

/// How a YouTube video is framed: its usual shape, fitted to the window.
pub const YOUTUBE_SIZE: (u32, u32) = (1280, 720);

/// How many text files are kept once read, so going back to one is instant.
const TEXTS: usize = 8;
/// A line of text, in the monospaced face at the interface's size.
const LINE: f32 = 18.0;

/// A width in characters, and a text's lines cut to it: each row is a line's
/// number and the byte range of the line it shows.
type Rows = (usize, Vec<(usize, usize, usize)>);

/// A text file as it arrived, ready to draw.
#[derive(Debug)]
struct Text {
    file_id: String,
    lines: Vec<String>,
    /// The width of one character of the monospaced face, once measured.
    advance: std::cell::Cell<f32>,
    /// Its lines cut to a width in characters, and that width: each row is a
    /// line's number and the byte range of the line it shows.
    rows: std::cell::RefCell<Rows>,
    /// Each line's colours, once worked out; empty for plain text.
    colours: crate::highlight::Colours,
}

/// A markdown file as a page to read: its HTML in a sheet styled for reading,
/// light or dark as the system is.
fn markdown_page(source: &str) -> String {
    const STYLE: &str = "
:root { color-scheme: light dark; --ink: #1f2328; --soft: #59636e; --ground: #ffffff;
  --raised: #f6f8fa; --rule: #d1d9e0; --link: #0969da; }
@media (prefers-color-scheme: dark) { :root { --ink: #d1d7e0; --soft: #9198a1;
  --ground: #1e2228; --raised: #282d35; --rule: #3d444d; --link: #4493f8; } }
html { background: var(--ground); }
body { color: var(--ink); font: 15px/1.6 'Segoe UI', system-ui, sans-serif;
  max-width: 880px; margin: 0 auto; padding: 24px 32px 48px; }
h1, h2 { border-bottom: 1px solid var(--rule); padding-bottom: .3em; }
h1, h2, h3, h4, h5, h6 { margin: 1.4em 0 .6em; line-height: 1.25; }
a { color: var(--link); text-decoration: none; } a:hover { text-decoration: underline; }
code, pre { font-family: 'Cascadia Mono', Consolas, monospace; font-size: 13px; }
code { background: var(--raised); padding: .15em .35em; border-radius: 4px; }
pre { background: var(--raised); padding: 12px 16px; border-radius: 6px; overflow: auto; }
pre code { background: none; padding: 0; }
blockquote { margin: 0; padding: 0 1em; color: var(--soft); border-left: 4px solid var(--rule); }
table { border-collapse: collapse; margin: 1em 0; display: block; overflow: auto; }
th, td { border: 1px solid var(--rule); padding: 6px 13px; }
tr:nth-child(2n) { background: var(--raised); }
img { max-width: 100%; }
hr { border: 0; border-top: 1px solid var(--rule); margin: 1.5em 0; }
li > input[type=checkbox] { margin-right: .4em; }
";
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>{STYLE}</style></head>\
         <body>{}</body></html>",
        matterless_render::markdown::to_html(source)
    )
}

/// A file's text as the lines the viewer draws: tabs as four spaces, no
/// carriage returns, and no other control character left to draw as nothing.
pub fn lines_of(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| {
            let mut kept = String::with_capacity(line.len());
            for c in line.chars() {
                match c {
                    '\t' => kept.push_str("    "),
                    '\r' => {}
                    c if c.is_control() => kept.push('\u{fffd}'),
                    c => kept.push(c),
                }
            }
            kept
        })
        .collect()
}

impl Text {
    fn new(file_id: &str, lines: Vec<String>) -> Self {
        Self {
            file_id: file_id.to_string(),
            lines,
            advance: std::cell::Cell::new(0.0),
            rows: Default::default(),
            colours: Vec::new(),
        }
    }

    /// Its rows at `columns` characters a row, cut again when that changed.
    fn rows(&self, columns: usize) -> std::cell::Ref<'_, Rows> {
        if self.rows.borrow().0 != columns {
            let mut rows = Vec::with_capacity(self.lines.len());
            for (number, line) in self.lines.iter().enumerate() {
                let mut from = 0;
                let mut count = 0;
                for (at, _) in line.char_indices() {
                    if count == columns {
                        rows.push((number, from, at));
                        from = at;
                        count = 0;
                    }
                    count += 1;
                }
                rows.push((number, from, line.len()));
            }
            *self.rows.borrow_mut() = (columns, rows);
        }
        self.rows.borrow()
    }
}

/// Where a video is, for the bar under it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Playback {
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
}

/// What a page of a PDF is remembered under, beside the pictures.
pub fn sheet_key(file_id: &str, page: usize) -> String {
    format!("{file_id}#{page}")
}

/// What a press on the viewer meant.
#[derive(Debug, Clone, PartialEq)]
pub enum Did {
    /// Shut it.
    Close,
    /// Show a different one; the caller fetches it.
    Show(Looking),
    /// Keep this one, where the reader chooses.
    Save { file_id: String, name: String },
    /// Put this picture on the clipboard.
    Copy { file_id: String },
    /// Open the folder this one was kept in, with it chosen.
    Reveal(std::path::PathBuf),
    /// Play the video, or pause it.
    Toggle,
    /// One frame on, or back, and paused there.
    Step(i32),
    /// Go to this far through the video, from nothing to one.
    Seek(f64),
    /// The same PDF at another page; the caller fetches it. The page showing
    /// stays until the next has arrived, where `Show` drops it at once.
    Turn(Looking),
    /// Open this link in the browser: a YouTube video, on YouTube.
    Browse(String),
    /// Near there, while the track is being dragged: `Seek` follows on release.
    Scrub(f64),
    /// Shut it and go to the message it came with.
    Go(String),
    /// Play the sound this loud from now on.
    Loudness(Loudness),
    /// Zoomed past the copy fitted to the window: fetch this one sharper.
    Sharpen(Looking),
}

/// How loud a video plays: the same for the next one, and kept for the next
/// run by whoever owns the viewer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// From nothing to as recorded.
    pub volume: f32,
    pub muted: bool,
}

impl Default for Loudness {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl Loudness {
    /// Where it is kept.
    pub const SETTING: &str = "video/loudness";

    pub fn stored(&self) -> String {
        format!("{:.3} {}", self.volume, self.muted)
    }

    /// What `stored` wrote, or as recorded when there is nothing readable.
    pub fn read(saved: Option<&str>) -> Self {
        let mut words = saved.unwrap_or_default().split_whitespace();
        match (
            words.next().and_then(|volume| volume.parse::<f32>().ok()),
            words.next().and_then(|muted| muted.parse::<bool>().ok()),
        ) {
            (Some(volume), Some(muted)) => Self {
                volume: volume.clamp(0.0, 1.0),
                muted,
            },
            _ => Self::default(),
        }
    }
}

/// How much decoded picture is kept in memory. A window-sized picture is a few
/// megabytes, so this is the last few dozen opened.
const REMEMBERED_BYTES: usize = 256 * 1024 * 1024;

/// One picture as it was last shown: fitted to `within`, ready for a texture.
#[derive(Debug)]
struct Kept {
    file_id: String,
    within: (u32, u32),
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// The pictures opened lately, decoded and fitted, newest first.
///
/// Opening one again is then a texture upload and nothing else: no disk, no
/// decode, and above all no queue -- the socket thread handles one thing at a
/// time, and a picture asked of it waited behind whatever it was doing.
#[derive(Debug, Default)]
pub struct Remembered {
    kept: std::collections::VecDeque<Kept>,
    bytes: usize,
}

impl Remembered {
    /// Whether a picture is held at this size, without touching its place.
    pub fn holds(&self, file_id: &str, within: (u32, u32)) -> bool {
        self.kept
            .iter()
            .any(|one| one.file_id == file_id && one.within == within)
    }

    /// A picture as fitted to this window's size, if it is held.
    pub fn get(&mut self, file_id: &str, within: (u32, u32)) -> Option<(u32, u32, &[u8])> {
        let at = self
            .kept
            .iter()
            .position(|one| one.file_id == file_id && one.within == within)?;
        let one = self.kept.remove(at)?;
        self.kept.push_front(one);
        let one = self.kept.front()?;
        Some((one.width, one.height, &one.rgba))
    }

    /// Keeps a picture, letting the one shown longest ago go when there is
    /// no room.
    pub fn keep(
        &mut self,
        file_id: &str,
        within: (u32, u32),
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) {
        if let Some(at) = self
            .kept
            .iter()
            .position(|one| one.file_id == file_id && one.within == within)
            && let Some(old) = self.kept.remove(at)
        {
            self.bytes -= old.rgba.len();
        }
        self.bytes += rgba.len();
        self.kept.push_front(Kept {
            file_id: file_id.to_string(),
            within,
            width,
            height,
            rgba,
        });
        while self.bytes > REMEMBERED_BYTES && self.kept.len() > 1 {
            if let Some(old) = self.kept.pop_back() {
                self.bytes -= old.rgba.len();
            }
        }
    }
}

/// The viewer, open or shut.
#[derive(Debug, Default)]
pub struct Viewer {
    /// Every picture on the message it was opened from, in the order they were
    /// attached, and which of them is showing.
    shown: Vec<Looking>,
    at: usize,
    /// The size of what is being drawn, once it has arrived. `None` while it
    /// is still on its way.
    size: Option<(u32, u32)>,
    /// Why there is nothing to look at, when there is nothing.
    failed: String,
    /// Where the video showing is, told each frame by whoever plays it.
    pub playback: Option<Playback>,
    /// The last place asked for while dragging along the track, so holding
    /// still does not ask again every frame.
    sought: Option<f64>,
    /// The text files read lately, newest first.
    texts: std::collections::VecDeque<Text>,
    /// How far down the text showing is, in pixels, and how far it can go as
    /// the last frame drew it.
    scroll: f32,
    reach: std::cell::Cell<f32>,
    /// The bar down its side, which a hand can hold as well as read.
    scrollbar: crate::scrollbar::Scrollbar,
    /// What Save and Copy have done, by file, so their buttons can say so:
    /// a press that answers nothing reads as a press that did nothing.
    saving: std::collections::HashSet<String>,
    kept: std::collections::HashMap<String, std::path::PathBuf>,
    copying: std::collections::HashSet<String>,
    copied: std::collections::HashSet<String>,
    /// An HTML file shown as its source rather than as its page.
    source: bool,
    /// The page of a PDF showing, and how many each PDF has once one of its
    /// pages has arrived.
    sheet: usize,
    sheets: std::collections::HashMap<String, usize>,
    /// The wheel's turn not yet spent on turning a page.
    wheeled: f32,
    /// The message it was opened from, when it was opened from one.
    said: Option<Said>,
    /// How loud videos play.
    pub loudness: Loudness,
    /// How far the picture is zoomed past fitting, one being fitted, and
    /// where its centre sits from the middle of its room.
    zoom: f32,
    pan: (f32, f32),
    /// Where the pointer was last frame while the picture is dragged.
    dragged: Option<(f32, f32)>,
    /// A sharper copy has been asked for the picture showing.
    sharpened: bool,
}

impl Viewer {
    /// A save has been asked for.
    pub fn saving(&mut self, file_id: &str) {
        self.saving.insert(file_id.to_string());
    }

    /// A save landed. One asked for from here gets its button changed to
    /// open where it went.
    pub fn saved(&mut self, file_id: &str, path: &std::path::Path) {
        if self.saving.remove(file_id) {
            self.kept.insert(file_id.to_string(), path.to_path_buf());
        }
    }

    /// A save failed: the button goes back to offering it.
    pub fn not_saved(&mut self, file_id: &str) {
        self.saving.remove(file_id);
    }

    /// A copy has been asked for.
    pub fn copying(&mut self, file_id: &str) {
        self.copied.remove(file_id);
        self.copying.insert(file_id.to_string());
    }

    /// A copy has gone to the clipboard, or not.
    pub fn copied(&mut self, file_id: &str, done: bool) {
        self.copying.remove(file_id);
        if done {
            self.copied.insert(file_id.to_string());
        }
    }

    /// What the Save button says for the one showing, and how wide it is.
    fn save_label(&self) -> (&'static str, f32) {
        let id = self.current().map(|one| one.file_id.as_str()).unwrap_or("");
        if self.kept.contains_key(id) {
            ("Show in folder", 116.0)
        } else if self.saving.contains(id) {
            ("Saving...", 82.0)
        } else {
            ("Save", 62.0)
        }
    }

    /// What the Copy button says for the one showing, and how wide it is.
    fn copy_label(&self) -> (&'static str, f32) {
        let id = self.current().map(|one| one.file_id.as_str()).unwrap_or("");
        if self.copying.contains(id) {
            ("Copying...", 90.0)
        } else if self.copied.contains(id) {
            ("Copied", 72.0)
        } else {
            ("Copy", 62.0)
        }
    }

    /// Whether the one showing is a picture, which is what can be copied.
    fn copyable(&self) -> bool {
        self.current()
            .is_some_and(|one| !one.video && !one.text && !one.pdf && one.youtube.is_none())
    }

    pub fn open(&self) -> bool {
        !self.shown.is_empty()
    }

    /// Opens it on one of a message's pictures.
    pub fn show(&mut self, all: Vec<Looking>, file_id: &str) -> Option<Looking> {
        let at = all.iter().position(|one| one.file_id == file_id)?;
        self.shown = all;
        self.at = at;
        self.size = None;
        self.failed.clear();
        self.scroll = 0.0;
        self.source = false;
        self.sheet = 0;
        self.said = None;
        self.unzoom();
        self.shown.get(at).cloned()
    }

    /// Back to fitting the window.
    fn unzoom(&mut self) {
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.dragged = None;
        self.sharpened = false;
    }

    /// Whether what is showing is a picture that can be zoomed into.
    fn zoomable(&self) -> bool {
        self.current()
            .is_some_and(|one| !one.video && !one.text && !one.pdf && one.youtube.is_none())
    }

    /// How far it is zoomed, one being fitted to the window.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// The size of the copy showing, once it has arrived.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.size
    }

    /// Zooms by `by` about the point `at`, which stays under the pointer.
    fn zoom_about(&mut self, by: f32, at: (f32, f32), window: Rect) -> Option<Did> {
        if !self.zoomable() || self.size.is_none() {
            return None;
        }
        let was = self.zoom.max(1.0);
        self.zoom = (self.zoom * by).clamp(1.0, MOST_ZOOM);
        let room = self.room(window);
        let middle = (room.x + room.width / 2.0, room.y + room.height / 2.0);
        let centre = (middle.0 + self.pan.0, middle.1 + self.pan.1);
        let grown = self.zoom / was;
        let moved = (
            at.0 + (centre.0 - at.0) * grown,
            at.1 + (centre.1 - at.1) * grown,
        );
        self.pan = (moved.0 - middle.0, moved.1 - middle.1);
        self.hold_pan(window);
        if self.zoom > 1.0 && !self.sharpened && !self.plays() {
            self.sharpened = true;
            return self.current().cloned().map(Did::Sharpen);
        }
        None
    }

    /// Keeps a zoomed picture over its room: never dragged past an edge to
    /// show nothing, and centred along a side it does not fill.
    fn hold_pan(&mut self, window: Rect) {
        let (Some(fitted), room) = (self.fitted_rect(window), self.room(window)) else {
            return;
        };
        let (wide, tall) = (fitted.width * self.zoom, fitted.height * self.zoom);
        let most = (
            ((wide - room.width) / 2.0).max(0.0),
            ((tall - room.height) / 2.0).max(0.0),
        );
        self.pan = (
            self.pan.0.clamp(-most.0, most.0),
            self.pan.1.clamp(-most.1, most.1),
        );
    }

    /// The message it was opened from, shown above what it holds. Its words
    /// and author only: its attachments are what the viewer is showing.
    pub fn tell(
        &mut self,
        post: &matterless_render::PostRow,
        theme: Theme,
        custom: std::collections::HashMap<String, String>,
    ) {
        let mut post = post.clone();
        post.files.clear();
        post.reactions.clear();
        post.previews.clear();
        post.attachments.clear();
        post.poll_id = None;
        self.said = Some(Said {
            post_id: post.post_id.clone(),
            post,
            theme,
            custom,
            laid: None,
        });
    }

    /// Lays the message out for the window, when its width has changed.
    pub fn measure(&mut self, fonts: &mut Fonts, window: Rect) {
        let width = said_width(window);
        let Some(said) = self.said.as_mut() else {
            return;
        };
        if said.laid.as_ref().is_some_and(|(at, _)| *at == width) {
            return;
        }
        said.theme = Theme {
            width,
            ..said.theme
        };
        let row = Row::Post {
            post: said.post.clone(),
        };
        said.laid = Some((
            width,
            matterless_layout::row::lay_out(fonts, &row, &said.theme),
        ));
    }

    /// The pictures the message needs: its author's face and its emoji.
    pub fn faces(&self) -> Vec<(String, u32, u32)> {
        let Some(said) = self.said.as_ref() else {
            return Vec::new();
        };
        let face = crate::stream::AVATAR as u32;
        let mut wanted = vec![(
            crate::stream::avatar_key(&said.post.author_id, said.post.avatar_at),
            face,
            face,
        )];
        let side = said.theme.emoji_size as u32;
        if let Some((_, laid)) = said.laid.as_ref() {
            for block in &laid.blocks {
                let large = block.emoji_side(&said.theme);
                wanted.extend(
                    block
                        .spans
                        .iter()
                        .filter_map(|span| span.emoji.as_ref())
                        .filter_map(|name| said.custom.get(name))
                        .map(|id| (crate::stream::emoji_sized(id, large, side), large, large)),
                );
            }
        }
        wanted
    }

    /// Where the message is drawn, once it has been laid out.
    fn said_rect(&self, window: Rect) -> Option<Rect> {
        let said = self.said.as_ref()?;
        let (width, laid) = said.laid.as_ref()?;
        let outer = width + PADDING * 2.0;
        Some(Rect::new(
            window.x + (window.width - outer) / 2.0,
            window.y + SAID_TOP,
            outer,
            laid.height.min(said_cap(&said.theme)) + PADDING * 2.0,
        ))
    }

    /// The room left for what is looked at, under the message when there is
    /// one and above the bar.
    fn room(&self, window: Rect) -> Rect {
        let top = self.said_rect(window).map_or(window.y + MARGIN, |said| {
            (said.bottom() + GAP * 2.0).max(window.y + MARGIN)
        });
        Rect::new(
            window.x + MARGIN,
            top,
            (window.width - MARGIN * 2.0).max(1.0),
            (window.bottom() - MARGIN - BAR - top).max(1.0),
        )
    }

    /// Which page of the PDF showing is wanted, from the first at nothing.
    pub fn sheet(&self) -> usize {
        self.sheet
    }

    /// A page of a PDF arrived, and this is how many it has.
    pub fn paged(&mut self, file_id: &str, pages: usize) {
        self.sheets.insert(file_id.to_string(), pages);
    }

    /// How many pages a PDF has, once one of them has arrived.
    pub fn sheets(&self, file_id: &str) -> Option<usize> {
        self.sheets.get(file_id).copied()
    }

    /// Whether the one showing is a PDF of more than one page.
    fn turnable(&self) -> bool {
        self.current().is_some_and(|one| {
            one.pdf
                && self
                    .sheets
                    .get(&one.file_id)
                    .is_some_and(|&pages| pages > 1)
        })
    }

    /// Turns the PDF showing to page `to`, kept within it. Answers nothing
    /// when that is the page already showing.
    fn turn(&mut self, to: isize) -> Option<Did> {
        let one = self.current().filter(|one| one.pdf)?.clone();
        let last = self.sheets.get(&one.file_id).copied().unwrap_or(1).max(1) - 1;
        let to = to.clamp(0, last as isize) as usize;
        if to == self.sheet {
            return None;
        }
        self.sheet = to;
        self.failed.clear();
        Some(Did::Turn(one))
    }

    /// Whether the one showing can be shown as a page: an HTML file as it is,
    /// and a markdown file as what it renders to.
    fn html(&self) -> bool {
        self.current().is_some_and(|one| {
            let name = one.name.to_ascii_lowercase();
            one.text
                && [".html", ".htm", ".md", ".markdown"]
                    .iter()
                    .any(|end| name.ends_with(end))
        })
    }

    /// Whether the one showing is markdown, whose page has to be made.
    fn markdown(&self) -> bool {
        self.current().is_some_and(|one| {
            let name = one.name.to_ascii_lowercase();
            name.ends_with(".md") || name.ends_with(".markdown")
        })
    }

    /// The HTML file showing, to be drawn as its page over the viewer: its
    /// id, its text, and where. `None` once the reader asked for the source,
    /// and until the text has arrived.
    pub fn page(&self, window: Rect) -> Option<(String, String, Rect)> {
        if !self.open() || !self.html() || self.source {
            return None;
        }
        let text = self.reading()?;
        let source = text.lines.join("\n");
        Some((
            text.file_id.clone(),
            match self.markdown() {
                true => markdown_page(&source),
                false => source,
            },
            self.text_rect(window),
        ))
    }

    pub fn hide(&mut self) {
        self.shown.clear();
        self.said = None;
        self.at = 0;
        self.size = None;
        self.failed.clear();
        self.playback = None;
    }

    /// Whether this text file has been read already, so there is nothing to
    /// fetch.
    pub fn holds_text(&self, file_id: &str) -> bool {
        self.texts.iter().any(|text| text.file_id == file_id)
    }

    /// A text file's contents arrived, as `lines_of` gives them.
    pub fn read(&mut self, file_id: &str, lines: Vec<String>) {
        self.texts.retain(|held| held.file_id != file_id);
        self.texts.push_front(Text::new(file_id, lines));
        self.texts.truncate(TEXTS);
        if self.current().is_some_and(|one| one.file_id == file_id) {
            self.failed.clear();
        }
    }

    /// And its colours, worked out after it.
    pub fn colour(&mut self, file_id: &str, colours: crate::highlight::Colours) {
        if let Some(text) = self.texts.iter_mut().find(|held| held.file_id == file_id) {
            text.colours = colours;
        }
    }

    /// The text showing, once it has arrived.
    fn reading(&self) -> Option<&Text> {
        let one = self.current().filter(|one| one.text)?;
        self.texts.iter().find(|text| text.file_id == one.file_id)
    }

    /// Where a text file is drawn: all the room the window leaves.
    fn text_rect(&self, window: Rect) -> Rect {
        self.room(window)
    }

    /// The play button, at the start of the bar, for a video.
    /// Whether what is showing plays: a video, or a GIF that moves -- which
    /// the window says by reporting where it is, as it does for a video.
    fn plays(&self) -> bool {
        self.current()
            .is_some_and(|one| one.video || self.playback.is_some())
    }

    /// The button a frame back, first along the bar.
    fn back_rect(&self, window: Rect) -> Option<Rect> {
        let bar = self.bar_rect(window);
        self.plays().then(|| {
            Rect::new(
                bar.x + PADDING,
                bar.y + (bar.height - BUTTON) / 2.0,
                BUTTON,
                BUTTON,
            )
        })
    }

    /// Play, between a frame back and a frame on.
    fn play_rect(&self, window: Rect) -> Option<Rect> {
        let back = self.back_rect(window)?;
        Some(Rect::new(back.right() + STEP_GAP, back.y, BUTTON, BUTTON))
    }

    /// The button a frame on, after play.
    fn on_rect(&self, window: Rect) -> Option<Rect> {
        let play = self.play_rect(window)?;
        Some(Rect::new(play.right() + STEP_GAP, play.y, BUTTON, BUTTON))
    }

    /// Whether the one showing has a sound: a video does, a GIF does not.
    fn sounds(&self) -> bool {
        self.plays() && self.current().is_some_and(|one| one.video)
    }

    /// The slider for how loud, last along the bar before its buttons.
    fn level_rect(&self, window: Rect) -> Option<Rect> {
        if !self.sounds() {
            return None;
        }
        let bar = self.bar_rect(window);
        let end = self
            .button_rects(window)
            .iter()
            .map(|(_, rect)| rect.x - GAP * 2.0)
            .fold(bar.right() - PADDING, f32::min);
        Some(Rect::new(
            end - LEVEL,
            bar.y + (bar.height - 18.0) / 2.0,
            LEVEL,
            18.0,
        ))
    }

    /// The button that silences it, before the slider.
    fn mute_rect(&self, window: Rect) -> Option<Rect> {
        let level = self.level_rect(window)?;
        let bar = self.bar_rect(window);
        Some(Rect::new(
            level.x - GAP - BUTTON,
            bar.y + (bar.height - BUTTON) / 2.0,
            BUTTON,
            BUTTON,
        ))
    }

    /// How wide the time under a video is: as wide as its length written
    /// twice, so it neither runs into the volume nor leaves a hole before it.
    fn time_width(&self) -> f32 {
        let length = clock(self.playback.map_or(0.0, |playback| playback.duration));
        let digits = length.chars().filter(char::is_ascii_digit).count();
        // Both times, then " / " and the colons, which are much narrower.
        (digits * 2) as f32 * TIME_DIGIT + (length.len() * 2 + 3 - digits * 2) as f32 * TIME_MARK
    }

    /// Silenced, or not. Sound back with the slider at nothing would be no
    /// sound, so it comes back at half.
    fn hush(&mut self) -> Did {
        self.loudness.muted = !self.loudness.muted;
        if !self.loudness.muted && self.loudness.volume < 0.05 {
            self.loudness.volume = 0.5;
        }
        Did::Loudness(self.loudness)
    }

    /// The track a video's position runs along, from the play button to the
    /// time, and tall enough to hit.
    fn track_rect(&self, window: Rect) -> Option<Rect> {
        let play = self.on_rect(window)?;
        let bar = self.bar_rect(window);
        let end = match self.mute_rect(window) {
            Some(mute) => mute.x - GAP * 2.0,
            None => self
                .button_rects(window)
                .iter()
                .map(|(_, rect)| rect.x)
                .fold(bar.right() - PADDING, f32::min),
        } - self.time_width()
            - GAP;
        let x = play.right() + GAP * 2.0;
        Some(Rect::new(
            x,
            bar.y + (bar.height - 18.0) / 2.0,
            (end - x).max(1.0),
            18.0,
        ))
    }

    /// What is on screen, if anything is.
    pub fn current(&self) -> Option<&Looking> {
        self.shown.get(self.at)
    }

    /// Whether what is on screen has arrived.
    pub fn arrived_yet(&self) -> bool {
        self.size.is_some()
    }

    /// The others, nearest first -- next, previous, the one after, the one
    /// before -- which is the order a reader steps to them in.
    pub fn neighbours(&self) -> Vec<Looking> {
        let count = self.shown.len();
        (1..count)
            .flat_map(|step| [self.at + step, self.at.wrapping_sub(step)])
            .filter_map(|at| self.shown.get(at).cloned())
            .collect()
    }

    /// The bytes arrived, and this is how big they turned out to be.
    pub fn arrived(&mut self, file_id: &str, size: (u32, u32)) {
        // Only for the one being looked at: a reader who stepped on while the
        // last one was in flight must not have it land on top of this.
        if self.current().is_some_and(|one| one.file_id == file_id) {
            self.size = Some(size);
            self.failed.clear();
        }
    }

    pub fn gave_up(&mut self, file_id: &str, why: &str) {
        if self.current().is_some_and(|one| one.file_id == file_id) {
            self.size = None;
            self.failed = why.to_string();
        }
    }

    /// Steps by `by`, wrapping. Answers the one to fetch.
    fn step(&mut self, by: isize) -> Option<Looking> {
        if self.shown.len() < 2 {
            return None;
        }
        let count = self.shown.len() as isize;
        self.at = ((self.at as isize + by).rem_euclid(count)) as usize;
        self.size = None;
        self.failed.clear();
        self.scroll = 0.0;
        self.sheet = 0;
        self.unzoom();
        self.current().cloned()
    }

    /// Where the picture is drawn: the window less its margins, with the
    /// picture's own shape kept.
    ///
    /// Never enlarged until the reader zooms. A small picture opened full size
    /// and blown up is worse than the same picture at its own size, and the
    /// reader opened it to see it rather than to see it bigger than it is.
    ///
    /// Zoomed, it is larger than its room, and drawn cut to it.
    pub fn picture_rect(&self, window: Rect) -> Option<Rect> {
        let fitted = self.fitted_rect(window)?;
        if self.zoom <= 1.0 {
            return Some(fitted);
        }
        let room = self.room(window);
        let (wide, tall) = (fitted.width * self.zoom, fitted.height * self.zoom);
        let middle = (room.x + room.width / 2.0, room.y + room.height / 2.0);
        Some(Rect::new(
            middle.0 + self.pan.0 - wide / 2.0,
            middle.1 + self.pan.1 - tall / 2.0,
            wide,
            tall,
        ))
    }

    /// Where the picture is drawn when it is fitted to the window.
    fn fitted_rect(&self, window: Rect) -> Option<Rect> {
        let (width, height) = self.size?;
        let room = self.room(window);
        let scale = (room.width / width as f32)
            .min(room.height / height as f32)
            .min(1.0);
        let (drawn, tall) = (width as f32 * scale, height as f32 * scale);
        Some(Rect::new(
            room.x + (room.width - drawn) / 2.0,
            room.y + (room.height - tall) / 2.0,
            drawn,
            tall,
        ))
    }

    /// The bar under the picture, and the three things on it.
    fn bar_rect(&self, window: Rect) -> Rect {
        Rect::new(
            window.x + MARGIN,
            window.bottom() - MARGIN - BAR,
            (window.width - MARGIN * 2.0).max(1.0),
            BAR,
        )
    }

    fn button_rects(&self, window: Rect) -> Vec<(&'static str, Rect)> {
        let bar = self.bar_rect(window);
        let mut at = bar.right() - PADDING;
        let mut found = Vec::new();
        // A YouTube video has nothing to save: what it offers is YouTube.
        let keep = match self.current().is_some_and(|one| one.youtube.is_some()) {
            true => "browse",
            false => "save",
        };
        for name in [keep, "copy", "html", "next", "back", "page-on", "page-back"] {
            // Only one picture, so there is nowhere to step: a button that
            // does nothing is a button that has to be pressed to find out.
            if (name == "next" || name == "back") && self.shown.len() < 2 {
                continue;
            }
            if name == "copy" && !self.copyable() {
                continue;
            }
            if name == "html" && !self.html() {
                continue;
            }
            if (name == "page-on" || name == "page-back") && !self.turnable() {
                continue;
            }
            let width = match name {
                "save" => self.save_label().1,
                "copy" => self.copy_label().1,
                "html" => 80.0,
                "browse" => 132.0,
                _ => BUTTON,
            };
            at -= width;
            found.push((
                name,
                Rect::new(at, bar.y + (bar.height - BUTTON) / 2.0, width, BUTTON),
            ));
            at -= GAP;
        }
        found
    }

    /// Everything a press can land on, deepest in the window.
    pub fn boxes(&self, window: Rect) -> Vec<Placed> {
        if !self.open() {
            return Vec::new();
        }
        // The whole window first, so a press beside the picture shuts the
        // viewer rather than reaching the conversation it is covering.
        let named = named();
        let mut placed = vec![Placed {
            name: named.whole(),
            rect: window,
            depth: 30,
        }];
        for (name, rect) in self.button_rects(window) {
            placed.push(named.at(name, rect, 31));
        }
        if let (Some(back), Some(play), Some(on), Some(track)) = (
            self.back_rect(window),
            self.play_rect(window),
            self.on_rect(window),
            self.track_rect(window),
        ) {
            placed.push(named.at("frame-back", back, 31));
            placed.push(named.at("play", play, 31));
            placed.push(named.at("frame-on", on, 31));
            placed.push(named.at("seek", track, 31));
        }
        if let (Some(mute), Some(level)) = (self.mute_rect(window), self.level_rect(window)) {
            placed.push(named.at("mute", mute, 31));
            placed.push(named.at("level", level, 31));
        }
        if let Some(said) = self.said_rect(window) {
            placed.push(named.at("said", said, 31));
        }
        // The picture itself catches its own press, so clicking what you are
        // looking at does not shut it.
        if let Some(picture) = self.picture_rect(window) {
            // Only where it shows: zoomed, it runs past its room.
            let room = self.room(window);
            let picture = match self.zoom > 1.0 {
                true => {
                    let (left, top) = (picture.x.max(room.x), picture.y.max(room.y));
                    let right = picture.right().min(room.right());
                    let bottom = picture.bottom().min(room.bottom());
                    Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
                }
                false => picture,
            };
            placed.push(named.at("picture", picture, 31));
        }
        if self.reading().is_some() {
            let room = self.text_rect(window);
            placed.push(named.at("text", room, 31));
            placed.extend(
                self.scrollbar
                    .boxes(&named.of("text"), room, self.reach.get()),
            );
        }
        placed
    }

    /// Applies a frame's input.
    pub fn react(&mut self, input: &Input, window: Rect) -> Option<Did> {
        if !self.open() {
            return None;
        }
        if input.struck(Key::Escape) {
            return Some(Did::Close);
        }
        // A GIF plays as a video does, so the same keys and the same bar.
        let video = self.plays();
        if video && input.struck(Key::Char(' ')) {
            return Some(Did::Toggle);
        }
        // A frame at a time with the keys a video site uses for it: the
        // arrows already go from one picture to the next.
        if video && input.struck(Key::Char(',')) {
            return Some(Did::Step(-1));
        }
        if video && input.struck(Key::Char('.')) {
            return Some(Did::Step(1));
        }
        if self.sounds() && input.struck(Key::Char('m')) {
            return Some(self.hush());
        }
        // Held on the slider: as loud as where the pointer is along it.
        let levelling = named().of("level");
        if input.pressed() == Some(levelling.as_str())
            && let (Some(level), Some((x, _))) = (self.level_rect(window), input.pointer_at())
        {
            let now = Loudness {
                volume: ((x - level.x - KNOB) / (level.width - KNOB * 2.0)).clamp(0.0, 1.0),
                muted: false,
            };
            if now == self.loudness {
                return None;
            }
            self.loudness = now;
            return Some(Did::Loudness(now));
        }
        // Held on the track: wherever the pointer is along it, as it moves.
        let seeking = named().of("seek");
        if video
            && input.pressed() == Some(seeking.as_str())
            && let (Some(track), Some((x, _))) = (self.track_rect(window), input.pointer_at())
        {
            let fraction = ((x - track.x) / track.width).clamp(0.0, 1.0) as f64;
            if self.sought.is_none_or(|was| (was - fraction).abs() > 0.002) {
                self.sought = Some(fraction);
                return Some(Did::Scrub(fraction));
            }
            return None;
        }
        // Let go: exactly where it was let go.
        if let Some(fraction) = self.sought.take() {
            return Some(Did::Seek(fraction));
        }
        // A text file scrolls: the wheel anywhere over the viewer, and the
        // keys an editor scrolls with.
        if self.reading().is_some() {
            let page = (self.text_rect(window).height - LINE).max(LINE);
            let mut scroll = self.scroll;
            let room = self.text_rect(window);
            if let Some(held) =
                self.scrollbar
                    .react(&named().of("text"), input, room, scroll, self.reach.get())
            {
                scroll = held;
            }
            if let Some((_, y)) =
                input.wheel_over(&self.boxes(window), |name| name.starts_with(NAME))
            {
                scroll -= y;
            }
            for (key, by) in [
                (Key::Up, -LINE),
                (Key::Down, LINE),
                (Key::PageUp, -page),
                (Key::PageDown, page),
                (Key::Home, f32::MIN),
                (Key::End, f32::MAX),
            ] {
                if input.struck(key) {
                    scroll += by;
                }
            }
            self.scroll = scroll.clamp(0.0, self.reach.get());
        }
        // A PDF turns a page under the keys a text file scrolls with, and a
        // page for each turn of the wheel: what is left of one when the wheel
        // stops is dropped, so a turn is never two pages.
        if self.current().is_some_and(|one| one.pdf) {
            match input.wheel_over(&self.boxes(window), |name| name.starts_with(NAME)) {
                Some((_, y)) => self.wheeled -= y,
                None => self.wheeled = 0.0,
            }
            if self.wheeled.abs() >= WHEELED {
                let by = self.wheeled.signum() as isize;
                self.wheeled = 0.0;
                return self.turn(self.sheet as isize + by);
            }
            for (key, to) in [
                (Key::Up, self.sheet as isize - 1),
                (Key::PageUp, self.sheet as isize - 1),
                (Key::Down, self.sheet as isize + 1),
                (Key::PageDown, self.sheet as isize + 1),
                (Key::Home, 0),
                (Key::End, isize::MAX),
            ] {
                if input.struck(key) {
                    return self.turn(to);
                }
            }
        }
        // A picture zooms: the wheel about the pointer, the keys about the
        // middle, and a drag moves it while it is bigger than its room.
        if self.zoomable() {
            if let Some((_, y)) =
                input.wheel_over(&self.boxes(window), |name| name.starts_with(NAME))
                && let Some(at) = input.pointer_at()
            {
                return self.zoom_about(NOTCH_ZOOM.powf(y / NOTCH), at, window);
            }
            let room = self.room(window);
            let middle = (room.x + room.width / 2.0, room.y + room.height / 2.0);
            if input.struck(Key::Char('+')) || input.struck(Key::Char('=')) {
                return self.zoom_about(NOTCH_ZOOM, middle, window);
            }
            if input.struck(Key::Char('-')) {
                return self.zoom_about(1.0 / NOTCH_ZOOM, middle, window);
            }
            if input.struck(Key::Char('0')) {
                self.zoom = 1.0;
                self.pan = (0.0, 0.0);
                return None;
            }
            let held = input.pressed() == Some(named().of("picture").as_str()) && self.zoom > 1.0;
            match (held, input.pointer_at()) {
                (true, Some(at)) => {
                    if let Some(was) = self.dragged {
                        self.pan = (self.pan.0 + at.0 - was.0, self.pan.1 + at.1 - was.1);
                        self.hold_pan(window);
                    }
                    self.dragged = Some(at);
                }
                _ => self.dragged = None,
            }
        }
        if input.struck(Key::Left) {
            return self.step(-1).map(Did::Show);
        }
        if input.struck(Key::Right) {
            return self.step(1).map(Did::Show);
        }
        let clicked = input.clicked()?;
        match named().slug(clicked) {
            Some("back") => self.step(-1).map(Did::Show),
            Some("next") => self.step(1).map(Did::Show),
            Some("page-back") => self.turn(self.sheet as isize - 1),
            Some("page-on") => self.turn(self.sheet as isize + 1),
            Some("save") => {
                let one = self.current()?;
                if let Some(path) = self.kept.get(&one.file_id) {
                    return Some(Did::Reveal(path.clone()));
                }
                if self.saving.contains(&one.file_id) {
                    return None;
                }
                Some(Did::Save {
                    file_id: one.file_id.clone(),
                    name: one.name.clone(),
                })
            }
            // Between the page and its source, here: nothing outside the
            // viewer needs telling.
            Some("html") => {
                self.source = !self.source;
                None
            }
            Some("copy") => {
                let one = self.current()?;
                if self.copying.contains(&one.file_id) {
                    return None;
                }
                Some(Did::Copy {
                    file_id: one.file_id.clone(),
                })
            }
            Some("browse") => self
                .current()
                .and_then(|one| one.youtube.as_ref())
                .map(|video| Did::Browse(video.url.clone())),
            Some("play") => Some(Did::Toggle),
            Some("mute") if self.sounds() => Some(self.hush()),
            Some("frame-back") => Some(Did::Step(-1)),
            Some("frame-on") => Some(Did::Step(1)),
            // A video plays or pauses under a click, as every player does. A
            // picture: nothing, which keeps a click on what you are reading
            // from closing it.
            Some("picture") => video.then_some(Did::Toggle),
            Some("said") => self.said.as_ref().map(|said| Did::Go(said.post_id.clone())),
            _ if clicked == NAME => Some(Did::Close),
            _ => None,
        }
    }

    pub fn draw(&self, into: &mut Canvas<'_>, input: &Input, window: Rect) {
        if !self.open() {
            return;
        }
        let picture = self.picture_rect(window);
        let bar = self.bar_rect(window);
        let buttons = self.button_rects(window);
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        // The window behind it, dimmed rather than hidden: what a reader is
        // looking at came from a conversation, and covering it entirely loses
        // where they are.
        scene.fill(
            window.x,
            window.y,
            window.width,
            window.height,
            [0, 0, 0, 216],
        );
        if let (Some(said), Some(band)) = (self.said.as_ref(), self.said_rect(window))
            && let Some((_, laid)) = said.laid.as_ref()
        {
            // Lit under the pointer: pressing it goes to the message.
            let ground = match input.hovered() == Some(named().of("said").as_str()) {
                true => palette.raised,
                false => palette.ground,
            };
            scene.rounded(band.x, band.y, band.width, band.height, ground, 8.0);
            let inner = Rect::new(
                band.x + PADDING,
                band.y + PADDING,
                band.width - PADDING * 2.0,
                band.height - PADDING * 2.0,
            );
            scene.clip_to(inner.x, inner.y, inner.width, inner.height);
            let pieces =
                painter.pieces_of(fonts, laid, inner.y, &said.theme, palette, &said.custom);
            // What the stream keeps for selecting and pressing words: the
            // whole band is one press here.
            scene.extend(
                pieces
                    .into_iter()
                    .filter(|piece| {
                        !matches!(
                            piece,
                            matterless_paint::Piece::Letters { .. }
                                | matterless_paint::Piece::Press { .. }
                        )
                    })
                    .map(|piece| crate::stream::shift(piece, inner.x)),
            );
            // The face in the gutter, as the stream draws it.
            let face = crate::stream::AVATAR;
            scene.rounded(
                inner.x + 2.0,
                inner.y + 4.0,
                face,
                face,
                palette.raised,
                face / 2.0,
            );
            scene.extend([matterless_paint::Piece::Image {
                x: inner.x + 2.0,
                y: inner.y + crate::stream::AVATAR_TOP,
                width: face,
                height: face,
                key: crate::stream::avatar_key(&said.post.author_id, said.post.avatar_at),
                radius: face / 2.0,
            }]);
            scene.clip_to(window.x, window.y, window.width, window.height);
            // Cut short: says there is more, which pressing it shows.
            if laid.height > inner.height + 0.5 {
                let glyphs = painter.run(
                    fonts,
                    "…",
                    inner.right() - 12.0,
                    inner.bottom() - said.theme.line_height,
                    Run::label(f32::MAX),
                );
                scene.glyphs(glyphs, palette.soft, palette.faint);
            }
        }
        let youtube = self.current().is_some_and(|one| one.youtube.is_some());
        match (picture, self.reading()) {
            // Black where YouTube's player sits: it is a window of its own over
            // this rect, and black is what shows while it loads.
            (Some(at), _) if youtube => {
                scene.fill(at.x, at.y, at.width, at.height, [0, 0, 0, 255]);
            }
            // Zoomed: cut to its room, and no edge, since it has none there.
            (Some(at), _) if self.zoom > 1.0 => {
                let room = self.room(window);
                scene.clip_to(room.x, room.y, room.width, room.height);
                scene.extend([matterless_paint::Piece::Shown {
                    x: at.x,
                    y: at.y,
                    width: at.width,
                    height: at.height,
                }]);
                scene.clip_to(window.x, window.y, window.width, window.height);
            }
            (Some(at), _) => {
                scene.extend([matterless_paint::Piece::Shown {
                    x: at.x,
                    y: at.y,
                    width: at.width,
                    height: at.height,
                }]);
                // A hairline just outside it, or a dark picture has no edge on
                // the dimmed window. Four sides rather than a fill behind, which
                // would show through a transparent one.
                let rule = palette.rule;
                scene.fill(at.x - 1.0, at.y - 1.0, at.width + 2.0, 1.0, rule);
                scene.fill(at.x - 1.0, at.bottom(), at.width + 2.0, 1.0, rule);
                scene.fill(at.x - 1.0, at.y, 1.0, at.height, rule);
                scene.fill(at.right(), at.y, 1.0, at.height, rule);
            }
            // A text file: numbered lines, cut to the width rather than run
            // off it, in the face code is set in.
            (None, Some(text)) => {
                let room = self.text_rect(window);
                scene.rounded(room.x, room.y, room.width, room.height, palette.ground, 8.0);
                if text.advance.get() <= 0.0 {
                    let style = matterless_layout::Style {
                        size: 13.0,
                        line_height: LINE,
                        bold: false,
                        italic: false,
                        mono: true,
                    };
                    let ten = matterless_layout::extent_of(fonts, "0000000000", f32::MAX, style);
                    text.advance.set((ten.width / 10.0).max(1.0));
                }
                let advance = text.advance.get();
                let digits = text.lines.len().max(1).to_string().len();
                let left = room.x + PADDING + digits as f32 * advance + PADDING * 1.5;
                let columns = ((room.right() - PADDING - left) / advance).floor().max(8.0) as usize;
                let rows = text.rows(columns);
                let reach = (rows.1.len() as f32 * LINE + PADDING * 2.0 - room.height).max(0.0);
                self.reach.set(reach);
                let scroll = self.scroll.min(reach);
                let first = ((scroll - PADDING) / LINE).floor().max(0.0) as usize;
                let seen = (room.height / LINE).ceil() as usize + 2;
                scene.clip_to(room.x, room.y, room.width, room.height);
                for (at, &(number, from, to)) in rows.1.iter().enumerate().skip(first).take(seen) {
                    let y = room.y + PADDING + at as f32 * LINE - scroll;
                    // The number on a line's first row only: the rows after it
                    // are the same line, cut.
                    if from == 0 {
                        let glyphs = painter.run(
                            fonts,
                            &format!("{:>digits$}", number + 1),
                            room.x + PADDING,
                            y,
                            Run::label(f32::MAX).mono(),
                        );
                        scene.glyphs(glyphs, palette.faint, palette.faint);
                    }
                    let whole = &text.lines[number];
                    // Each coloured run the row holds, set as many characters
                    // in as it starts: the face is monospaced.
                    let runs: Vec<(usize, usize, [u8; 3])> = match text.colours.get(number) {
                        Some(runs) if !runs.is_empty() => runs
                            .iter()
                            .filter(|run| run.0 < to && run.1 > from)
                            .map(|run| (run.0.max(from), run.1.min(to), run.2))
                            .collect(),
                        _ => vec![(from, to, palette.ink)],
                    };
                    for (start, end, colour) in runs {
                        let piece = &whole[start..end];
                        if piece.trim().is_empty() {
                            continue;
                        }
                        let x = left + whole[from..start].chars().count() as f32 * advance;
                        let glyphs = painter.run(fonts, piece, x, y, Run::label(f32::MAX).mono());
                        scene.glyphs(glyphs, colour, palette.faint);
                    }
                }
                scene.clip_to(window.x, window.y, window.width, window.height);
                // Where in it the reader is, down the right edge, and a handle
                // to move it: the same bar as everywhere else in the window.
                let mut canvas = Canvas {
                    scene,
                    painter,
                    fonts,
                    palette,
                };
                self.scrollbar
                    .draw(&mut canvas, &named().of("text"), input, room, scroll, reach);
            }
            (None, None) => {
                // Something to look at while it arrives, and something to read
                // if it never does.
                let said = if self.failed.is_empty() {
                    "opening\u{2026}".to_string()
                } else if self.current().is_some_and(|one| one.text || one.pdf) {
                    format!("this file could not be opened: {}", self.failed)
                } else {
                    format!("this picture could not be opened: {}", self.failed)
                };
                let glyphs = painter.run(
                    fonts,
                    &said,
                    window.x + window.width / 2.0 - 80.0,
                    window.y + window.height / 2.0,
                    Run::label(f32::MAX),
                );
                scene.glyphs(glyphs, palette.soft, palette.faint);
            }
        }

        // A video's bar: play, where it is along the track, and the time.
        if let (Some(back), Some(play), Some(on), Some(track)) = (
            self.back_rect(window),
            self.play_rect(window),
            self.on_rect(window),
            self.track_rect(window),
        ) {
            for (rect, mark) in [
                (back, matterless_layout::marks::STEP_BACK),
                (on, matterless_layout::marks::STEP_FORWARD),
            ] {
                scene.rounded(rect.x, rect.y, rect.width, rect.height, palette.raised, 6.0);
                let glyphs = painter.run(
                    fonts,
                    mark,
                    rect.x + (rect.width - 15.0) / 2.0,
                    rect.y + (rect.height - MARK_LINE) / 2.0,
                    Run::mark(16.0),
                );
                scene.glyphs(glyphs, palette.ink, palette.faint);
            }
            let playback = self.playback.unwrap_or(Playback {
                playing: false,
                position: 0.0,
                duration: 0.0,
            });
            scene.rounded(play.x, play.y, play.width, play.height, palette.raised, 6.0);
            let glyphs = painter.run(
                fonts,
                match playback.playing {
                    true => matterless_layout::marks::PAUSE,
                    false => matterless_layout::marks::PLAY,
                },
                play.x + (play.width - 15.0) / 2.0,
                play.y + (play.height - MARK_LINE) / 2.0,
                Run::mark(16.0),
            );
            scene.glyphs(glyphs, palette.ink, palette.faint);
            let groove = track.y + track.height / 2.0 - 2.0;
            scene.rounded(track.x, groove, track.width, 4.0, palette.raised, 2.0);
            // Under the hand while dragged: where the picture landed is the
            // keyframe before it, and a knob that jumped between keyframes
            // would fight the pointer.
            let through = match (self.sought, playback.duration > 0.0) {
                (Some(held), _) => held as f32,
                (None, true) => (playback.position / playback.duration).clamp(0.0, 1.0) as f32,
                (None, false) => 0.0,
            };
            let reached = track.width * through;
            let lit = [palette.signal[0], palette.signal[1], palette.signal[2], 255];
            scene.rounded(track.x, groove, reached.max(4.0), 4.0, lit, 2.0);
            scene.rounded(
                track.x + reached - 6.0,
                track.y + track.height / 2.0 - 6.0,
                12.0,
                12.0,
                [palette.ink[0], palette.ink[1], palette.ink[2], 255],
                6.0,
            );
            let time = format!(
                "{} / {}",
                clock(playback.position),
                clock(playback.duration)
            );
            let glyphs = painter.run(
                fonts,
                &time,
                track.right() + GAP,
                bar.y + (bar.height - 18.0) / 2.0,
                Run::label(f32::MAX),
            );
            scene.glyphs(glyphs, palette.soft, palette.faint);
            // How loud: a speaker that silences it, and a slider.
            if let (Some(mute), Some(level)) = (self.mute_rect(window), self.level_rect(window)) {
                let Loudness { volume, muted } = self.loudness;
                scene.rounded(mute.x, mute.y, mute.width, mute.height, palette.raised, 6.0);
                let mark = match (muted || volume <= 0.0, volume < 0.5) {
                    (true, _) => matterless_layout::marks::VOLUME_OFF,
                    (false, true) => matterless_layout::marks::VOLUME_LOW,
                    (false, false) => matterless_layout::marks::VOLUME,
                };
                let glyphs = painter.run(
                    fonts,
                    mark,
                    mute.x + (mute.width - 15.0) / 2.0,
                    mute.y + (mute.height - MARK_LINE) / 2.0,
                    Run::mark(16.0),
                );
                scene.glyphs(glyphs, palette.ink, palette.faint);
                // The knob's travel stops short of the ends so that it stays
                // inside the slider, off the buttons beside it.
                let (rail, along) = (level.x + KNOB, level.width - KNOB * 2.0);
                let groove = level.y + level.height / 2.0 - 2.0;
                scene.rounded(rail, groove, along, 4.0, palette.raised, 2.0);
                let reached = along * if muted { 0.0 } else { volume };
                scene.rounded(rail, groove, reached.max(4.0), 4.0, lit, 2.0);
                scene.rounded(
                    rail + reached - KNOB,
                    level.y + level.height / 2.0 - 6.0,
                    12.0,
                    12.0,
                    [palette.ink[0], palette.ink[1], palette.ink[2], 255],
                    6.0,
                );
            }
        }

        // What it is called, and which of them this is. A video's bar is its
        // controls instead.
        if let Some(one) = self.current().filter(|_| !self.plays()) {
            let mut said = if self.shown.len() > 1 {
                format!("{} ({} of {})", one.name, self.at + 1, self.shown.len())
            } else {
                one.name.clone()
            };
            if let Some(pages) = self.sheets.get(&one.file_id).filter(|_| one.pdf) {
                said = format!("{said}  \u{b7}  page {} of {pages}", self.sheet + 1);
            }
            let room = buttons
                .iter()
                .map(|(_, rect)| rect.x)
                .fold(bar.right(), f32::min)
                - bar.x
                - PADDING * 2.0;
            let said = matterless_layout::elided(
                fonts,
                &said,
                room,
                matterless_layout::Style {
                    size: 13.0,
                    line_height: 18.0,
                    bold: false,
                    italic: false,
                    mono: false,
                },
            );
            let glyphs = painter.run(
                fonts,
                &said,
                bar.x + PADDING,
                bar.y + (bar.height - 18.0) / 2.0,
                Run::label(f32::MAX),
            );
            scene.glyphs(glyphs, palette.ink, palette.faint);
        }

        for (name, rect) in buttons {
            let under = named().under(input, name);
            scene.rounded(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                if under {
                    palette.raised
                } else {
                    [palette.raised[0], palette.raised[1], palette.raised[2], 160]
                },
                6.0,
            );
            let said = match name {
                "save" => self.save_label().0,
                "copy" => self.copy_label().0,
                "html" => match self.source {
                    true => "Page",
                    false => "Source",
                },
                "browse" => "Open in YouTube",
                "back" => matterless_layout::marks::BACK,
                "page-back" => matterless_layout::marks::CHEVRON_UP,
                "page-on" => matterless_layout::marks::CHEVRON_DOWN,
                _ => matterless_layout::marks::NEXT,
            };
            // The arrows are marks and "Save" is a word, so they are neither
            // the same size nor from the same family, and only the word can be
            // measured with the text metrics.
            let mark = matches!(name, "back" | "next" | "page-back" | "page-on");
            let wide = if mark {
                15.0
            } else {
                matterless_layout::extent_of(
                    fonts,
                    said,
                    f32::MAX,
                    matterless_layout::Style {
                        size: 13.0,
                        line_height: 18.0,
                        bold: false,
                        italic: false,
                        mono: false,
                    },
                )
                .width
            };
            let glyphs = painter.run(
                fonts,
                said,
                rect.x + (rect.width - wide) / 2.0,
                rect.y + (rect.height - if mark { MARK_LINE } else { 18.0 }) / 2.0,
                if mark {
                    Run::mark(16.0)
                } else {
                    Run::label(f32::MAX)
                },
            );
            scene.glyphs(glyphs, palette.ink, palette.faint);
        }
    }
}

/// How far the wheel goes to turn a page: less than one notch of it, which
/// the window delivers over a few frames.
const WHEELED: f32 = 40.0;

/// How wide a digit of the time under a video is, and its other characters.
const TIME_DIGIT: f32 = 7.0;
const TIME_MARK: f32 = 3.6;

/// Half a slider knob: how far it reaches either side of where it stands.
const KNOB: f32 = 6.0;

/// How long the slider for a video's loudness is.
const LEVEL: f32 = 72.0;

/// Seconds as a player writes them: `m:ss`, or `h:mm:ss` past an hour.
fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (whole / 3600, whole / 60 % 60, whole % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn three() -> Vec<Looking> {
        (0..3)
            .map(|at| Looking {
                file_id: format!("f{at}"),
                name: format!("shot{at}.png"),
                original: false,
                linked: false,
                video: false,
                text: false,
                pdf: false,
                youtube: None,
            })
            .collect()
    }

    #[test]
    fn neighbours_come_nearest_first() {
        let five: Vec<Looking> = (0..5)
            .map(|at| Looking {
                file_id: format!("f{at}"),
                ..three()[0].clone()
            })
            .collect();
        let mut viewer = Viewer::default();
        viewer.show(five, "f1");
        let order: Vec<String> = viewer
            .neighbours()
            .into_iter()
            .map(|one| one.file_id)
            .collect();
        assert_eq!(order, ["f2", "f0", "f3", "f4"]);
    }

    fn window() -> Rect {
        Rect::new(0.0, 0.0, 1000.0, 700.0)
    }

    /// A frame's input: the pointer here, and whatever else happened.
    fn frame(viewer: &Viewer, at: (f32, f32), events: &[matterless_ui::input::Event]) -> Input {
        let placed = viewer.boxes(window());
        let mut input = Input::default();
        input.apply(
            matterless_ui::input::Event::PointerMoved { x: at.0, y: at.1 },
            &placed,
        );
        for event in events {
            input.apply(event.clone(), &placed);
        }
        input
    }

    /// The wheel zooms a picture about the pointer: the spot under it stays
    /// under it. The first zoom asks for a sharper copy, and only the first.
    #[test]
    fn the_wheel_zooms_about_the_pointer() {
        use matterless_ui::input::Event;
        let mut viewer = Viewer::default();
        viewer.show(three(), "f0");
        viewer.arrived("f0", (4000, 3000));
        let fitted = viewer.picture_rect(window()).expect("a picture");
        let at = (
            fitted.x + fitted.width * 0.45,
            fitted.y + fitted.height * 0.7,
        );
        let spot = |picture: Rect| {
            (
                (at.0 - picture.x) / picture.width,
                (at.1 - picture.y) / picture.height,
            )
        };
        let before = spot(fitted);

        let did = viewer.react(
            &frame(&viewer, at, &[Event::Wheel { x: 0.0, y: NOTCH }]),
            window(),
        );
        assert!(
            matches!(did, Some(Did::Sharpen(ref one)) if one.file_id == "f0"),
            "{did:?}"
        );
        assert!((viewer.zoom() - NOTCH_ZOOM).abs() < 0.001);
        let zoomed = viewer.picture_rect(window()).expect("a picture");
        assert!(zoomed.width > fitted.width);
        let after = spot(zoomed);
        assert!(
            (before.0 - after.0).abs() < 0.001 && (before.1 - after.1).abs() < 0.001,
            "the spot moved from {before:?} to {after:?}"
        );

        let did = viewer.react(
            &frame(&viewer, at, &[Event::Wheel { x: 0.0, y: NOTCH }]),
            window(),
        );
        assert_eq!(did, None, "a sharper copy was asked for twice");

        // Never smaller than fitted.
        viewer.react(
            &frame(
                &viewer,
                at,
                &[Event::Wheel {
                    x: 0.0,
                    y: -NOTCH * 20.0,
                }],
            ),
            window(),
        );
        assert_eq!(viewer.zoom(), 1.0);
        assert_eq!(viewer.picture_rect(window()), Some(fitted));
    }

    /// Dragged while zoomed, the picture moves under the hand but never far
    /// enough to show nothing along a side it fills.
    #[test]
    fn a_zoomed_picture_is_dragged_but_kept_over_its_room() {
        use matterless_ui::input::Event;
        let mut viewer = Viewer::default();
        viewer.show(three(), "f0");
        viewer.arrived("f0", (4000, 3000));
        let room = viewer.room(window());
        let middle = (room.x + room.width / 2.0, room.y + room.height / 2.0);
        for _ in 0..8 {
            viewer.react(
                &frame(
                    &viewer,
                    middle,
                    &[Event::Key {
                        key: Key::Char('+'),
                        down: true,
                    }],
                ),
                window(),
            );
        }
        let zoomed = viewer.picture_rect(window()).expect("a picture");

        let mut input = frame(&viewer, middle, &[Event::PointerPressed]);
        viewer.react(&input, window());
        input.apply(
            Event::PointerMoved {
                x: middle.0 + 40.0,
                y: middle.1 + 25.0,
            },
            &viewer.boxes(window()),
        );
        viewer.react(&input, window());
        let moved = viewer.picture_rect(window()).expect("a picture");
        assert!(
            (moved.x - zoomed.x - 40.0).abs() < 0.01 && (moved.y - zoomed.y - 25.0).abs() < 0.01
        );

        input.apply(
            Event::PointerMoved {
                x: middle.0 + 5000.0,
                y: middle.1 + 5000.0,
            },
            &viewer.boxes(window()),
        );
        viewer.react(&input, window());
        let held = viewer.picture_rect(window()).expect("a picture");
        assert!(
            held.x <= room.x + 0.01 && held.y <= room.y + 0.01,
            "{held:?} left a gap in {room:?}"
        );
        assert!(held.right() >= room.right() - 0.01 && held.bottom() >= room.bottom() - 0.01);

        // Zero puts it back, and so does stepping to the next one.
        viewer.react(
            &frame(
                &viewer,
                middle,
                &[Event::Key {
                    key: Key::Char('0'),
                    down: true,
                }],
            ),
            window(),
        );
        assert_eq!(viewer.zoom(), 1.0);
        viewer.react(
            &frame(
                &viewer,
                middle,
                &[Event::Key {
                    key: Key::Char('+'),
                    down: true,
                }],
            ),
            window(),
        );
        viewer.react(
            &frame(
                &viewer,
                middle,
                &[Event::Key {
                    key: Key::Right,
                    down: true,
                }],
            ),
            window(),
        );
        assert_eq!(viewer.zoom(), 1.0);
    }

    /// Only a picture zooms: the wheel still turns a PDF's pages.
    #[test]
    fn only_a_picture_zooms() {
        use matterless_ui::input::Event;
        let mut viewer = Viewer::default();
        let pdf = vec![Looking {
            pdf: true,
            ..three()[0].clone()
        }];
        viewer.show(pdf, "f0");
        viewer.arrived("f0", (800, 1100));
        let room = viewer.room(window());
        viewer.react(
            &frame(
                &viewer,
                (room.x + 10.0, room.y + 10.0),
                &[Event::Wheel { x: 0.0, y: NOTCH }],
            ),
            window(),
        );
        assert_eq!(viewer.zoom(), 1.0);
    }

    /// The message the pictures came with sits above them, takes its room from
    /// the picture rather than covering it, and leads back to it when pressed.
    #[test]
    fn the_message_sits_above_and_leads_back() {
        use matterless_render::markdown::Node;
        let mut fonts = Fonts::new();
        let mut viewer = Viewer::default();
        viewer.show(three(), "f0");
        viewer.arrived("f0", (4000, 4000));
        let alone = viewer.picture_rect(window()).expect("a picture");

        let post = matterless_render::PostRow {
            post_id: "p1".into(),
            root_id: String::new(),
            author_id: "u1".into(),
            author_name: "someone".into(),
            create_at: 0,
            update_at: 0,
            edited: false,
            nodes: std::sync::Arc::new(vec![Node::Paragraph {
                children: vec![Node::Text {
                    value: "the wind, drafted".into(),
                }],
            }]),
            reactions: Vec::new(),
            files: Vec::new(),
            attachments: Vec::new(),
            avatar_at: 0,
            bot: false,
            poll_id: None,
            body_is_attachment_only: false,
            pending: false,
            failed: false,
            pinned: false,
            saved: false,
            following: false,
            previews: Vec::new(),
        };
        viewer.tell(&post, Theme::default(), Default::default());
        viewer.measure(&mut fonts, window());
        let said = viewer.said_rect(window()).expect("the message");
        let picture = viewer.picture_rect(window()).expect("a picture");
        assert!(picture.y >= said.bottom(), "{said:?} over {picture:?}");
        assert!(picture.height < alone.height, "the room is the picture's");
        assert_eq!(viewer.faces().len(), 1, "the author's face");

        let placed = viewer.boxes(window());
        let mut input = Input::default();
        input.apply(
            matterless_ui::input::Event::PointerMoved {
                x: said.x + said.width / 2.0,
                y: said.y + said.height / 2.0,
            },
            &placed,
        );
        input.apply(matterless_ui::input::Event::PointerPressed, &placed);
        input.apply(matterless_ui::input::Event::PointerReleased, &placed);
        assert_eq!(viewer.react(&input, window()), Some(Did::Go("p1".into())));

        // Opened on something else, it is gone.
        viewer.show(three(), "f1");
        assert!(viewer.said_rect(window()).is_none());
    }

    /// A long line is cut into rows of the width, each knowing which line it
    /// is; an empty line is still a row; tabs are four spaces and a Windows
    /// line end leaves nothing behind.
    #[test]
    fn text_is_cut_into_rows_of_the_width() {
        let text = Text::new("t", lines_of("abcdefghij\r\n\n\tx"));
        assert_eq!(text.lines, ["abcdefghij", "", "    x"]);
        let rows = text.rows(4);
        assert_eq!(
            rows.1,
            [
                (0, 0, 4),
                (0, 4, 8),
                (0, 8, 10),
                (1, 0, 0),
                (2, 0, 4),
                (2, 4, 5)
            ]
        );
        drop(rows);
        assert_eq!(text.rows(20).1.len(), 3, "cut again at a new width");
    }

    /// A markdown file is shown as its page, rendered, and still offers its
    /// source; a plain text file is neither.
    #[test]
    fn a_markdown_file_is_shown_as_its_page() {
        let mut viewer = Viewer::default();
        let mut notes = three().remove(0);
        notes.text = true;
        notes.name = "README.md".to_string();
        viewer.show(vec![notes], "f0");
        viewer.read(
            "f0",
            lines_of("# Title\n\n- [x] done\n\n| a | b |\n|---|---|\n| 1 | 2 |"),
        );
        let (_, page, _) = viewer.page(window()).expect("a page for a markdown file");
        assert!(page.contains("<h1>Title</h1>"), "{page}");
        assert!(page.contains("<table>"), "{page}");
        assert!(page.contains("checkbox"), "{page}");
        assert!(viewer.html(), "no Source button for it");

        viewer.source = true;
        assert!(viewer.page(window()).is_none(), "the source was asked for");

        let mut log = three().remove(0);
        log.text = true;
        log.name = "build.log".to_string();
        viewer.show(vec![log], "f0");
        viewer.source = false;
        assert!(viewer.page(window()).is_none(), "a log is not a page");
    }

    /// The wheel over a text file scrolls it, as far as there is to scroll.
    #[test]
    fn the_wheel_scrolls_a_text_file() {
        let mut viewer = Viewer::default();
        let mut log = three().remove(0);
        log.text = true;
        viewer.show(vec![log], "f0");
        viewer.read("f0", lines_of("one\ntwo\nthree"));
        viewer.reach.set(100.0);
        let placed = viewer.boxes(window());
        let mut input = Input::default();
        input.apply(
            matterless_ui::input::Event::PointerMoved { x: 500.0, y: 300.0 },
            &placed,
        );
        input.apply(
            matterless_ui::input::Event::Wheel { x: 0.0, y: -40.0 },
            &placed,
        );
        viewer.react(&input, window());
        assert_eq!(viewer.scroll, 40.0);
        input.apply(
            matterless_ui::input::Event::Wheel { x: 0.0, y: -400.0 },
            &placed,
        );
        viewer.react(&input, window());
        assert_eq!(viewer.scroll, 100.0, "no further than the end");
    }

    /// The bar beside a text file can be held and dragged, as every other bar
    /// in the window can: down to the bottom is the end of the file.
    #[test]
    fn the_bar_beside_a_text_file_drags() {
        use matterless_ui::input::Event;
        let mut viewer = Viewer::default();
        let mut log = three().remove(0);
        log.text = true;
        viewer.show(vec![log], "f0");
        viewer.read("f0", lines_of("one\ntwo\nthree"));
        viewer.reach.set(1000.0);
        let placed = viewer.boxes(window());
        let bar = placed
            .iter()
            .find(|placed| placed.name.ends_with("/scrollbar"))
            .expect("a bar to hold")
            .rect;
        let mut input = Input::default();
        let x = bar.x + bar.width / 2.0;
        input.apply(Event::PointerMoved { x, y: bar.y + 2.0 }, &placed);
        input.apply(Event::PointerPressed, &placed);
        viewer.react(&input, window());
        input.apply(
            Event::PointerMoved {
                x,
                y: bar.bottom() + 50.0,
            },
            &placed,
        );
        viewer.react(&input, window());
        assert_eq!(viewer.scroll, 1000.0);
        input.apply(Event::PointerReleased, &placed);
        assert_eq!(
            viewer.react(&input, window()),
            None,
            "letting go shuts nothing"
        );
        assert!(viewer.open());
    }

    /// Opening lands on the one that was pressed, not on the first.
    #[test]
    fn it_opens_on_the_picture_that_was_pressed() {
        let mut viewer = Viewer::default();
        let opened = viewer.show(three(), "f2").expect("f2 is on the message");
        assert_eq!(opened.file_id, "f2");
        assert_eq!(viewer.current().map(|one| one.file_id.as_str()), Some("f2"));
        // And a file that is not on it opens nothing at all.
        let mut other = Viewer::default();
        assert!(other.show(three(), "nope").is_none());
        assert!(!other.open());
    }

    /// Stepping wraps both ways: with three pictures the one after the last is
    /// the first, which is what a reader flicking through expects.
    #[test]
    fn stepping_wraps_in_both_directions() {
        let mut viewer = Viewer::default();
        viewer.show(three(), "f2");
        assert_eq!(
            viewer.step(1).map(|one| one.file_id),
            Some("f0".to_string())
        );
        assert_eq!(
            viewer.step(-1).map(|one| one.file_id),
            Some("f2".to_string())
        );
        // One picture has nowhere to step, and says so rather than fetching
        // the same one again.
        let mut alone = Viewer::default();
        alone.show(vec![three().remove(0)], "f0");
        assert!(alone.step(1).is_none());
    }

    /// A picture that arrives after the reader has stepped on is dropped.
    ///
    /// Two fetches can be in flight at once -- a reader flicking through
    /// outruns the network -- and the one that lands is not necessarily the
    /// one being looked at.
    #[test]
    fn a_late_picture_does_not_land_on_the_one_being_looked_at() {
        let mut viewer = Viewer::default();
        viewer.show(three(), "f0");
        viewer.step(1);
        viewer.arrived("f0", (800, 600));
        assert!(
            viewer.picture_rect(window()).is_none(),
            "f0 arrived while f1 was open"
        );
        viewer.arrived("f1", (800, 600));
        assert!(viewer.picture_rect(window()).is_some());
    }

    /// A picture larger than the window is fitted into it, and a small one is
    /// left at its own size rather than blown up.
    #[test]
    fn the_picture_is_fitted_and_never_enlarged() {
        let mut viewer = Viewer::default();
        viewer.show(three(), "f0");
        viewer.arrived("f0", (4000, 1000));
        let at = viewer.picture_rect(window()).expect("it is drawn");
        assert!(at.width <= window().width - MARGIN * 2.0 + 0.5);
        assert!(
            (at.width / at.height - 4.0).abs() < 0.01,
            "the shape is kept"
        );

        viewer.arrived("f0", (40, 30));
        let small = viewer.picture_rect(window()).expect("it is drawn");
        assert_eq!((small.width, small.height), (40.0, 30.0));
    }

    /// A press beside the picture shuts it; a press on the picture does not.
    #[test]
    fn pressing_beside_the_picture_shuts_it_and_pressing_it_does_not() {
        let mut viewer = Viewer::default();
        viewer.show(three(), "f0");
        viewer.arrived("f0", (200, 200));
        let placed = viewer.boxes(window());
        let picture = viewer.picture_rect(window()).expect("it is drawn");

        let mut input = Input::default();
        input.apply(
            matterless_ui::input::Event::PointerMoved {
                x: picture.x + 4.0,
                y: picture.y + 4.0,
            },
            &placed,
        );
        input.apply(matterless_ui::input::Event::PointerPressed, &placed);
        input.apply(matterless_ui::input::Event::PointerReleased, &placed);
        assert_eq!(viewer.react(&input, window()), None);

        let mut beside = Input::default();
        beside.apply(
            matterless_ui::input::Event::PointerMoved { x: 4.0, y: 4.0 },
            &placed,
        );
        beside.apply(matterless_ui::input::Event::PointerPressed, &placed);
        beside.apply(matterless_ui::input::Event::PointerReleased, &placed);
        assert_eq!(viewer.react(&beside, window()), Some(Did::Close));
    }

    /// A PDF turns a page at a time under the keys and the wheel, never past
    /// its first or its last, and keeps the page showing until the next one
    /// arrives; stepping to another attachment starts that at its first page.
    #[test]
    fn a_pdf_turns_within_its_pages() {
        use matterless_ui::input::Event;
        let key = |viewer: &mut Viewer, key: Key| {
            let mut input = Input::default();
            input.apply(Event::Key { key, down: true }, &[]);
            viewer.react(&input, window())
        };
        let mut all = three();
        all[0].name = "notes.pdf".into();
        all[0].pdf = true;
        let mut viewer = Viewer::default();
        viewer.show(all, "f0");
        assert_eq!(key(&mut viewer, Key::Down), None, "no count yet");
        viewer.paged("f0", 3);
        viewer.arrived("f0", (600, 800));

        assert!(matches!(key(&mut viewer, Key::Down), Some(Did::Turn(one)) if one.file_id == "f0"));
        assert_eq!(viewer.sheet(), 1);
        assert!(
            viewer.arrived_yet(),
            "the last page stays until this one lands"
        );
        assert!(key(&mut viewer, Key::End).is_some());
        assert_eq!(viewer.sheet(), 2);
        assert_eq!(
            key(&mut viewer, Key::PageDown),
            None,
            "no further than the last"
        );
        assert!(key(&mut viewer, Key::Home).is_some());
        assert_eq!(key(&mut viewer, Key::Up), None, "nor before the first");

        let placed = viewer.boxes(window());
        let mut input = Input::default();
        input.apply(Event::PointerMoved { x: 500.0, y: 300.0 }, &placed);
        input.apply(Event::Wheel { x: 0.0, y: -60.0 }, &placed);
        assert!(viewer.react(&input, window()).is_some());
        assert_eq!(viewer.sheet(), 1, "a notch is one page");

        assert!(matches!(key(&mut viewer, Key::Right), Some(Did::Show(_))));
        assert_eq!(viewer.sheet(), 0);
        assert_eq!(key(&mut viewer, Key::Down), None, "a picture has no pages");
    }

    /// A shut viewer answers nothing and places nothing.
    #[test]
    fn a_shut_viewer_answers_nothing() {
        let mut viewer = Viewer::default();
        assert!(viewer.boxes(window()).is_empty());
        assert_eq!(viewer.react(&Input::default(), window()), None);
    }
}

#[cfg(test)]
mod remembering {
    use super::*;

    /// A picture opened again comes back as it was, and only at the size it
    /// was fitted to: a window that has grown wants it fitted again.
    #[test]
    fn a_picture_opened_again_comes_from_memory() {
        let mut held = Remembered::default();
        held.keep("f1", (800, 600), 2, 1, vec![1; 8]);
        let (width, height, rgba) = held.get("f1", (800, 600)).expect("held");
        assert_eq!((width, height, rgba.len()), (2, 1, 8));
        assert!(held.get("f1", (1000, 700)).is_none(), "another size");
        assert!(held.get("f2", (800, 600)).is_none());
    }

    /// Past the budget, the one shown longest ago goes -- not the one shown
    /// first, since showing one again makes it new.
    #[test]
    fn the_one_shown_longest_ago_goes_first() {
        let mut held = Remembered::default();
        let third = REMEMBERED_BYTES / 3 + 1;
        held.keep("a", (1, 1), 1, 1, vec![0; third]);
        held.keep("b", (1, 1), 1, 1, vec![0; third]);
        assert!(held.get("a", (1, 1)).is_some());
        held.keep("c", (1, 1), 1, 1, vec![0; third]);
        assert!(held.get("b", (1, 1)).is_none(), "b was shown longest ago");
        assert!(held.get("a", (1, 1)).is_some());
        assert!(held.get("c", (1, 1)).is_some());
    }
}
