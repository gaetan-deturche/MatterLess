//! Where a message is written.
//!
//! The first widget in this port that has to hold state between frames, and the
//! reason the input model grew modifiers. A caret is not a character offset: it
//! is a position inside a *shaped* run, which is what makes an accented letter
//! one step rather than two and what puts the caret in the right place in a
//! line that has been laid out with kerning.
//!
//! So the shaping is not redone from a string each frame -- `cosmic-text`'s own
//! editor owns the buffer and the cursor together, and moves them together.
//! Hand-rolling that would mean re-deriving grapheme clusters, word boundaries
//! and bidirectional runs, all of which it already has right.

use cosmic_text::{
    Action, Attrs, Buffer, Change, Cursor, Edit, Editor, Metrics, Motion, Selection, Shaping,
};
use matterless_layout::Fonts;
use matterless_paint::Run;
use matterless_ui::input::{Input, Key};
use matterless_ui::{Placed, Rect};
use matterless_widgets::{Canvas, Panel};

/// The text being written, and where the caret is in it.
pub struct Composer {
    editor: Editor<'static>,
    /// What this box answers to. A name rather than a constant because the
    /// channel and the thread each have one, and a click has to land in the
    /// right one.
    pub name: String,
    /// Drawn when there is nothing written, so the box says what it is for.
    pub placeholder: String,
    /// What the row along the bottom offers.
    pub tools_for: Tools,
    /// What is attached and waiting to go with the next message.
    ///
    /// Set by the window, which is what holds the uploads and decides which
    /// conversation they belong to. The box only has to say they are there
    /// and offer to take one off -- a file waiting invisibly is worse than
    /// one sent by accident, because nobody can undo what they cannot see.
    pub waiting: Vec<Waiting>,
    /// Set by the window while the server cannot be reached: Enter keeps what
    /// is written rather than sending it into nothing.
    pub held: bool,
    /// True once anything has been typed, so an empty buffer can be told from
    /// one the reader has emptied on purpose.
    pub touched: bool,
    /// How far the text is scrolled inside the box, in pixels.
    ///
    /// A box that stops growing at `MAX_LINES` and holds more than that is
    /// showing a window onto its text, and four things have to agree about
    /// which window: the glyphs, the selection behind them, the caret, and the
    /// press that puts the caret somewhere. Before this there was no window at
    /// all -- the text ran on past the bottom edge and was drawn over whatever
    /// happened to be under the box.
    scroll: f32,
    /// The width the text was last wrapped at, so a layout at the same width
    /// leaves the window where the wheel put it.
    wrapped_at: f32,
    /// The caret moved since the last layout, which is when the window has to
    /// follow it -- once the text is shaped, so the caret's line is known.
    caret_moved: bool,
    /// The bar down the side of the text, and what drags it.
    ///
    /// The same one the conversation and the lists use: a box holding more
    /// than it shows has to say so, and say how much more.
    bar: crate::scrollbar::Scrollbar,
    /// What has been done, and what has been undone, so both can be walked.
    ///
    /// Changes rather than copies of the text: `cosmic-text` hands back what
    /// an edit *was* and can reverse one, so a stack of those is exact and
    /// costs the words that moved rather than the whole message each time.
    ///
    /// Redo is emptied by any fresh edit, which is what every editor does: a
    /// reader who undid something and then typed has chosen a different
    /// future, and offering to redo the one they left would be offering to
    /// throw away what they just wrote.
    done: Vec<Change>,
    undone: Vec<Change>,
    /// Where the spinner on a file still going up has got to, in turns.
    ///
    /// Set by the window, which owns the clock. A widget that read one would
    /// draw a different frame every time it was asked, and this one is asked
    /// more than once for a single frame.
    pub spinning: f32,
    /// A field, not a message box: no paperclip, no Send, and none of the
    /// height they take.
    ///
    /// The query boxes -- search, the switcher, the emoji picker -- are all
    /// this. They were message composers, which meant each of them offered to
    /// attach a file to a search and reserved 34 pixels to do it in.
    pub plain: bool,
}

/// What a box's row of buttons is for.
///
/// The row is the same shape either way -- a strip along the bottom of the
/// box with something on each end -- and what is on it depends on whether the
/// words in the box are on their way out or already said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tools {
    /// A paperclip and Send: a message being written.
    Writing,
    /// Save and Cancel: a message being changed.
    Editing,
}

/// A way of marking a message up, as the strip under the box offers them.
///
/// Markdown is what the server stores and what this window already draws, so
/// a button here is a text edit and nothing more -- there is no second
/// representation of a message to keep in step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Bold,
    Italic,
    Strike,
    Code,
    Link,
    Quote,
    Bullets,
    Numbers,
}

impl Format {
    /// Every one, in the order the official client puts them.
    pub const EVERY: [Format; 8] = [
        Format::Bold,
        Format::Italic,
        Format::Strike,
        Format::Code,
        Format::Link,
        Format::Quote,
        Format::Bullets,
        Format::Numbers,
    ];

    /// What goes either side of the words, for the ones that wrap them.
    ///
    /// `None` for the ones that mark a *line* rather than a run of words: a
    /// quote and a list are prefixes, and wrapping them would put the marks
    /// where they mean nothing.
    fn around(self) -> Option<(&'static str, &'static str)> {
        match self {
            Format::Bold => Some(("**", "**")),
            Format::Italic => Some(("*", "*")),
            Format::Strike => Some(("~~", "~~")),
            Format::Code => Some(("`", "`")),
            // Its own case in `mark_up`: what goes after the words is a
            // place for an address, not a closing mark.
            Format::Link | Format::Quote | Format::Bullets | Format::Numbers => None,
        }
    }

    /// What goes in front of the line, given the line above it.
    ///
    /// The number is counted from the line before rather than fixed at one: a
    /// numbered list whose every item says `1.` is what the button did when
    /// it was first written, and it is what the reader reported.
    /// A number goes in as one and is corrected by `renumber`, which is the
    /// one place that knows how a count works across nesting: two pieces of
    /// arithmetic for the same question is how the button came to write `1.`
    /// under `1.` in the first place.
    fn in_front(self) -> &'static str {
        match self {
            Format::Quote => "> ",
            Format::Bullets => "- ",
            Format::Numbers => "1. ",
            _ => "",
        }
    }

    /// How many characters of this line are already this mark, if it is.
    ///
    /// So a second press takes it off again rather than laying a second
    /// marker over the first -- `- - ` is not a list of anything, and the
    /// official client toggles.
    fn already_on(self, line: &str) -> Option<usize> {
        let marker = carries_a_list(line)?;
        let mine = match self {
            Format::Quote => marker.body == "> ",
            Format::Bullets => marker.number.is_none() && marker.body != "> ",
            Format::Numbers => marker.number.is_some(),
            _ => false,
        };
        mine.then(|| marker.whole().chars().count() - marker.indent.chars().count())
    }

    /// The mark drawn on its button.
    pub fn glyph(self) -> &'static str {
        use matterless_layout::marks;
        match self {
            Format::Bold => marks::BOLD,
            Format::Italic => marks::ITALIC,
            Format::Strike => marks::STRIKE,
            Format::Code => marks::CODE,
            Format::Link => marks::LINK,
            Format::Quote => marks::QUOTE,
            Format::Bullets => marks::BULLETS,
            Format::Numbers => marks::NUMBERS,
        }
    }

    /// What it is called, for the tooltip.
    pub fn said(self) -> &'static str {
        match self {
            Format::Bold => "Bold  (Ctrl+B)",
            Format::Italic => "Italic  (Ctrl+I)",
            Format::Strike => "Strikethrough",
            Format::Code => "Code  (Ctrl+K)",
            Format::Link => "Link  (Ctrl+Alt+K)",
            Format::Quote => "Quote",
            Format::Bullets => "Bulleted list",
            Format::Numbers => "Numbered list",
        }
    }

    /// The slug it is named by in a hit box.
    fn slug(self) -> &'static str {
        match self {
            Format::Bold => "bold",
            Format::Italic => "italic",
            Format::Strike => "strike",
            Format::Code => "code",
            Format::Link => "link",
            Format::Quote => "quote",
            Format::Bullets => "bullets",
            Format::Numbers => "numbers",
        }
    }

    fn from_slug(slug: &str) -> Option<Format> {
        Format::EVERY.into_iter().find(|one| one.slug() == slug)
    }

    /// The tooltip for a formatting button's hit box, in whichever box.
    pub fn explains(name: &str) -> Option<&'static str> {
        let (_, slug) = name.split_once("/mark/")?;
        Format::from_slug(slug).map(Format::said)
    }
}

/// The list marker a line carries, and how far in it sits.
///
/// Its own type because three things ask the same question -- continuing a
/// list on a new line, counting the next number, and taking a marker off --
/// and each answered it slightly differently while it was three pieces of
/// arithmetic in three places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// The spaces in front of it, which are what makes a list nested.
    pub indent: String,
    /// The number, for an ordered item. `None` for a bullet or a quote.
    pub number: Option<u32>,
    /// What the mark itself is: `- `, `> `, or the `. ` after a number.
    pub body: String,
}

impl Marker {
    /// The whole marker as it appears, indent included.
    pub fn whole(&self) -> String {
        match self.number {
            Some(number) => format!("{}{number}{}", self.indent, self.body),
            None => format!("{}{}", self.indent, self.body),
        }
    }

    /// The marker the next line of this list wants.
    pub fn next(&self) -> String {
        match self.number {
            Some(number) => format!("{}{}{}", self.indent, number + 1, self.body),
            None => self.whole(),
        }
    }
}

/// The list marker a line begins with, if it begins with one.
///
/// Quotes count: a quoted paragraph carries on the same way, and the reader
/// pressing return inside one is still inside it.
pub fn carries_a_list(line: &str) -> Option<Marker> {
    let indent: String = line.chars().take_while(|one| *one == ' ').collect();
    let rest = &line[indent.len()..];
    for mark in ["- ", "* ", "> "] {
        if rest.starts_with(mark) {
            return Some(Marker {
                indent,
                number: None,
                body: mark.to_string(),
            });
        }
    }
    let digits: String = rest
        .chars()
        .take_while(|one| one.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    let after = &rest[digits.len()..];
    for mark in [". ", ") "] {
        if after.starts_with(mark) {
            return Some(Marker {
                indent,
                number: digits.parse().ok(),
                body: mark.to_string(),
            });
        }
    }
    None
}

/// A button inside the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// Pick a file, for a reader who would rather not drag one.
    Attach,
    /// Keep the change, for a reader editing a message.
    Save,
    /// Drop it, which is the button this box was missing: Escape cancels and
    /// nothing on screen said so.
    Cancel,
    /// Send what is typed, for a reader who would rather not press return.
    Send,
    /// Take one of the waiting attachments off again.
    Unattach(usize),
    /// Mark the selection up, or open the marks to type between.
    Mark(Format),
    /// Pick an emoji to put in at the caret.
    Emoji,
}

/// What the channel's own composer is called.
pub const NAME: &str = "composer";

/// A message box writes at the size messages are read at, so what is
/// written looks like what is sent; a one-line field keeps the smaller size
/// its strip was laid out for.
const SIZE: f32 = 15.0;
const LINE: f32 = 22.0;
const FIELD_SIZE: f32 = 14.0;
const FIELD_LINE: f32 = 20.0;

/// A wavy line `width` long, as short steps up and down: the scene draws
/// rectangles, and a run of them offset by turns reads as a wave at this size.
fn squiggle(scene: &mut matterless_paint::Scene, x: f32, y: f32, width: f32, colour: [u8; 4]) {
    const STEP: f32 = 2.0;
    let mut at = 0.0;
    let mut up = false;
    while at < width {
        let step = STEP.min(width - at);
        scene.fill(x + at, if up { y } else { y + 1.5 }, step, 1.5, colour);
        up = !up;
        at += STEP;
    }
}
const PADDING: f32 = 10.0;
/// The same two on a field, which the app sets tighter: `input { padding: 6px
/// 8px }` inside a `header { padding: 8px 10px }`, which is a 46px strip.
const FIELD_PADDING: f32 = 6.0;
const FIELD_MARGIN: f32 = 7.0;
/// The margin outside the box, matching the stream's own gutter.
const MARGIN: f32 = 12.0;
/// How tall it is allowed to grow before the text scrolls inside it. Eight
/// lines is a long message; past that the composer would be eating the
/// conversation it is a reply to.
const MAX_LINES: usize = 8;
/// What the stylesheet cuts the box's corners by.
const BOX: f32 = 8.0;
/// The buttons inside the box: one to attach, one to send.
const BUTTON: f32 = 26.0;
const SEND: f32 = 52.0;
/// The way out of an edit, which is a word rather than a mark.
///
/// Wider than Send because "Cancel" is a longer word, and there is nothing
/// gained by making two buttons the same width when the words in them differ.
const CANCEL: f32 = 60.0;
/// The row they sit on, along the bottom of the box.
const TOOLS: f32 = 34.0;
/// Draws lucide's `loader` at a turn of `phase`, out of what the renderer has.
///
/// Eight spokes, brightest at the head and fading behind it, which is the
/// mark's own shape. Dots rather than the glyph itself because nothing here
/// can rotate: every quad and every texture lookup is axis-aligned, so
/// spinning a glyph would mean a transform in the shader. A ring of rounded
/// fills with a travelling brightness is the same picture with none of that.
///
/// The phase is turns, not radians, so the window can hand over a clock
/// without either side agreeing about pi.
fn spinner(
    scene: &mut matterless_paint::Scene,
    x: f32,
    y: f32,
    phase: f32,
    palette: &matterless_paint::Palette,
) {
    const SPOKES: usize = 8;
    const RING: f32 = 9.0;
    const DOT: f32 = 2.6;
    let turn = std::f32::consts::TAU;
    for spoke in 0..SPOKES {
        let along = spoke as f32 / SPOKES as f32;
        // How far behind the head this spoke is, as a fraction of a turn.
        let behind = (along - phase).rem_euclid(1.0);
        // Brightest at the head, down to a quarter at the tail: the eye reads
        // the gradient as the direction of travel.
        let lit = 1.0 - behind * 0.75;
        let angle = along * turn;
        let ink = palette.soft;
        scene.rounded(
            x + angle.cos() * RING - DOT,
            y + angle.sin() * RING - DOT,
            DOT * 2.0,
            DOT * 2.0,
            [ink[0], ink[1], ink[2], (255.0 * lit) as u8],
            DOT,
        );
    }
}

/// One thing waiting to go with the next message.
///
/// A name is enough for a document and not enough for a picture: somebody who
/// has just pasted three screenshots is choosing between `image.png`,
/// `image (1).png` and `image (2).png`, which is no choice at all.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Waiting {
    pub name: String,
    /// What the atlas calls its picture, when it has one.
    ///
    /// Decided by the same `FileRef` the conversation uses, so the tray and
    /// the message it becomes never disagree about which rendition a file has
    /// -- the doc on `FileRef::from_info` has asked for this since it was
    /// written.
    pub picture: Option<String>,
    /// The box the server's own numbers give it, for keeping the tile's shape.
    pub shape: (f32, f32),
    /// Still going up: the tile is on screen and the file is not there yet.
    ///
    /// A drop used to show nothing at all until the upload answered and its
    /// thumbnail came back -- several seconds of a window that had visibly
    /// done nothing with what was dropped on it. The tile goes up first and
    /// fills in afterwards.
    pub on_its_way: bool,
    /// Did not go up, and why in a few words. Drawn on the tile in place of
    /// the spinner, which stays until the reader takes it off.
    pub refused: Option<String>,
}

impl Waiting {
    /// Wide over tall, and 1.0 for anything that did not say.
    fn aspect(&self) -> f32 {
        let (wide, tall) = self.shape;
        match wide > 0.0 && tall > 0.0 {
            true => wide / tall,
            false => 1.0,
        }
    }

    /// Whether it gets a tile rather than a chip.
    ///
    /// A file on its way gets one before anybody knows whether it is a
    /// picture: the tile is the feedback, and a row that changed height when
    /// the answer came back would move the whole box under the reader.
    fn tiled(&self) -> bool {
        self.picture.is_some() || self.on_its_way || self.refused.is_some()
    }
}

/// The row of waiting attachments, and the widest one of them.
const WAITING: f32 = 26.0;
/// The row when one of them is a picture: the picture, and its name under it.
///
/// Both, because either alone fails somewhere. Three files called
/// `image.png`, `image (1).png` and `image (2).png` cannot be told apart by
/// name; two screenshots of the same window cannot be told apart by a
/// sixty-pixel preview.
const TILE: f32 = 80.0;
/// The line under a picture that says what it is called.
const TILE_NAME: f32 = 16.0;
/// Narrow enough for a tall picture, wide enough for a few characters of its
/// name: a portrait screenshot would otherwise be a slot with one letter in it.
const TILE_NARROWEST: f32 = 64.0;
const CHIP: f32 = 180.0;
/// What is kept clear at the ends of that row, and between two of them.
const CHIP_MARGIN: f32 = 6.0;
const CHIP_GAP: f32 = 4.0;
/// Between two marking-up buttons.
const MARK_GAP: f32 = 2.0;
/// What the attach button shows.
///
/// A sheet of paper rather than the paperclip every client uses, because there
/// is no paperclip in line art: the fonts here have one glyph for it and it is
/// a coloured bitmap. A control is not content, and a coloured one reads as
/// something somebody sent rather than as something to press.
const CLIP: &str = matterless_layout::marks::ATTACH;

/// Whether an edit carries straight on from the one before it.
///
/// A run of typing is one step to undo rather than one step per letter: a
/// reader who typed a word and pressed undo wants the word gone, not its last
/// character. Only insertions, and only where the new one begins exactly where
/// the last one ended -- a caret moved elsewhere starts a step of its own.
///
/// The run ends *after* whitespace rather than before it, so a step is a word
/// and the space that follows it. Ending before would leave the space as a
/// step of its own, which is an undo that visibly does nothing.
fn carries_on(last: &Change, next: &Change) -> bool {
    let (Some(ended), Some(starts)) = (last.items.last(), next.items.first()) else {
        return false;
    };
    ended.insert
        && ended.end == starts.start
        && !ended.text.chars().any(char::is_whitespace)
        && next.items.iter().all(|item| item.insert)
}

impl Default for Composer {
    fn default() -> Self {
        Self::new(NAME)
    }
}

impl Composer {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            editor: Editor::new(Buffer::new_empty(Metrics::new(SIZE, LINE))),
            name: name.into(),
            placeholder: "Write a message... (Enter to send, Shift+Enter for a new line)"
                .to_string(),
            tools_for: Tools::Writing,
            waiting: Vec::new(),
            held: false,
            spinning: 0.0,
            touched: false,
            scroll: 0.0,
            wrapped_at: 0.0,
            caret_moved: false,
            bar: crate::scrollbar::Scrollbar::default(),
            done: Vec::new(),
            undone: Vec::new(),
            plain: false,
        }
    }

    /// The size its words are set at, and their line.
    fn size(&self) -> f32 {
        if self.plain { FIELD_SIZE } else { SIZE }
    }

    fn line(&self) -> f32 {
        if self.plain { FIELD_LINE } else { LINE }
    }

    /// The same box as a field: no paperclip, no Send, and none of their room.
    pub fn plain(mut self) -> Self {
        self.plain = true;
        self.editor = Editor::new(Buffer::new_empty(Metrics::new(FIELD_SIZE, FIELD_LINE)));
        self
    }

    /// The `@name` being typed at the caret, if one is.
    ///
    /// Answers the sigil that opened it and what has been typed after it, so
    /// a caller can offer the people it might mean. `None` the moment the run
    /// stops being one: a space ends it, moving the caret out of it ends it,
    /// and so does deleting back past the sigil.
    ///
    /// The run is read *back* from the caret rather than forward from the
    /// sigil, because that is the question being asked -- "what is being
    /// typed here" -- and reading forward would offer names while the caret
    /// sat at the far end of the line.
    ///
    /// A sigil needs whitespace before it or nothing at all. Without that,
    /// an email address offers a list of people halfway through it, and so
    /// does every `a@b` anybody writes.
    pub fn being_named(&self, sigils: &[char]) -> Option<(char, String)> {
        let cursor = self.editor.cursor();
        let line = self.editor.with_buffer(|buffer| {
            buffer
                .lines
                .get(cursor.line)
                .map(|line| line.text().to_string())
        })?;
        let before = line.get(..cursor.index)?;
        // Back to the first character that cannot be part of a name.
        let (at, sigil) = before
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace() || sigils.contains(c))?;
        if !sigils.contains(&sigil) {
            return None;
        }
        // What sits in front of the sigil decides whether it opens anything.
        let opens = before[..at]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        if !opens {
            return None;
        }
        Some((sigil, before[at + sigil.len_utf8()..].to_string()))
    }

    /// The slash command being typed: what follows a `/` that opens the
    /// message, while the caret is still in that first word.
    pub fn being_commanded(&self) -> Option<String> {
        let cursor = self.editor.cursor();
        if cursor.line != 0 {
            return None;
        }
        let line = self
            .editor
            .with_buffer(|buffer| buffer.lines.first().map(|line| line.text().to_string()))?;
        let typed = line.get(..cursor.index)?.strip_prefix('/')?;
        if typed.contains(|c: char| c.is_whitespace() || c == '/') {
            return None;
        }
        Some(typed.to_string())
    }

    /// Where the run `being_named` answered about begins, across the window:
    /// the left of its sigil, which is where the list of what it could mean
    /// hangs. The caret when the sigil's glyph cannot be found.
    pub fn named_from(&self, within: Rect, sigil: char, said: &str) -> Option<f32> {
        self.typed_from(within, said.len() + sigil.len_utf8())
    }

    /// The value of a search modifier being typed at the caret -- the
    /// `gae` of `from:gae` -- and the sigil its tag stands for, as
    /// `being_named` answers for a sigil. `None` once a space ends the word.
    pub fn being_tagged(&self, tags: &[(&str, char)]) -> Option<(char, String)> {
        let cursor = self.editor.cursor();
        let line = self.editor.with_buffer(|buffer| {
            buffer
                .lines
                .get(cursor.line)
                .map(|line| line.text().to_string())
        })?;
        let before = line.get(..cursor.index)?;
        let word = before.rsplit(char::is_whitespace).next()?;
        tags.iter().find_map(|(tag, sigil)| {
            let head = word.get(..tag.len())?;
            head.eq_ignore_ascii_case(tag)
                .then(|| (*sigil, word[tag.len()..].to_string()))
        })
    }

    /// Where the text `back` bytes behind the caret begins, across the window.
    pub fn typed_from(&self, within: Rect, back: usize) -> Option<f32> {
        let cursor = self.editor.cursor();
        let start = cursor.index.checked_sub(back)?;
        let inner = self.inner(within);
        let found = self.editor.with_buffer(|buffer| {
            buffer
                .layout_runs()
                .filter(|run| run.line_i == cursor.line)
                .flat_map(|run| run.glyphs.iter())
                .find(|glyph| glyph.start == start)
                .map(|glyph| glyph.x)
        });
        match found {
            Some(x) => Some(inner.x + x),
            None => self.caret(within).map(|(x, _)| x),
        }
    }

    /// Puts `name` in place of the run `being_named` answered about.
    ///
    /// The whole run including its sigil, and a space after, because a name
    /// chosen is a name finished -- and a caller that had to add the space
    /// itself would be a caller that could forget.
    pub fn name_it(&mut self, fonts: &mut Fonts, sigil: char, said: &str, name: &str) {
        // Once per character of what was typed, plus the sigil, which is what
        // the editor offers: it owns the undo history, and a text set behind
        // its back is a step that cannot be reversed.
        self.typed_over(fonts, said.chars().count() + 1, &format!("{sigil}{name} "));
    }

    /// Puts `name` in place of the value `being_tagged` answered about,
    /// keeping its tag, with a space after as `name_it` has.
    pub fn tag_it(&mut self, fonts: &mut Fonts, said: &str, name: &str) {
        self.typed_over(fonts, said.chars().count(), &format!("{name} "));
    }

    fn typed_over(&mut self, fonts: &mut Fonts, back: usize, with: &str) {
        for _ in 0..back {
            self.act(fonts, Action::Backspace);
        }
        for character in with.chars() {
            self.act(fonts, Action::Insert(character));
        }
        self.touched = true;
        self.editor.shape_as_needed(fonts.system_mut(), false);
        self.follow_caret();
    }

    /// Types `text` in at the caret, through the editor so it can be undone.
    pub fn insert(&mut self, fonts: &mut Fonts, text: &str) {
        for character in text.chars() {
            self.act(fonts, Action::Insert(character));
        }
        self.touched = true;
        self.editor.shape_as_needed(fonts.system_mut(), false);
        self.follow_caret();
    }

    /// The text as it stands.
    pub fn text(&self) -> String {
        self.editor.with_buffer(|buffer| {
            buffer
                .lines
                .iter()
                .map(|line| line.text())
                .collect::<Vec<&str>>()
                .join("\n")
        })
    }

    fn is_empty(&self) -> bool {
        self.editor
            .with_buffer(|buffer| buffer.lines.iter().all(|line| line.text().is_empty()))
    }

    /// Shapes the text for this width. Must run before the height is asked for
    /// or the box is drawn, because both are answers about the shaping.
    pub fn lay_out(&mut self, fonts: &mut Fonts, width: f32) {
        // A caret is a place in a laid-out line, and `new` builds the buffer
        // with no lines at all -- so a box nobody had typed in yet had nowhere
        // to put one, and showed none until the first keystroke made a line.
        // Which is the one moment a reader does not need telling the box is
        // theirs: they have just written in it.
        //
        // Only when there are none. Setting the text every time would empty
        // the box on every layout, which is every frame of a window resize.
        if self.editor.with_buffer(|buffer| buffer.lines.is_empty()) {
            self.editor.with_buffer_mut(|buffer| {
                buffer.set_text("", &Attrs::new(), Shaping::Advanced, None);
            });
        }
        let inner = (width - self.margin() * 2.0 - self.padding() * 2.0).max(1.0);
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_size(Some(inner), None);
        });
        self.editor.shape_as_needed(fonts.system_mut(), false);
        // The width just changed, which re-wraps: a caret that was on the last
        // line of the window can be two lines below it now, with nobody having
        // touched the keyboard. Only then: this runs after every event, and
        // following the caret on each one pulled the box back from wherever
        // the wheel had scrolled it.
        if inner != self.wrapped_at || self.caret_moved {
            self.wrapped_at = inner;
            self.caret_moved = false;
            self.follow_caret();
        } else {
            self.scroll = self.scroll.clamp(0.0, self.reach());
        }
    }

    /// The placeholder, cut to the room there is.
    ///
    /// Left to the clip it ended mid-letter: opening a thread narrows this box
    /// and the hint read "Shift+Enter for a ne", which is not a shorter
    /// sentence but a broken one. An ellipsis says the words go on.
    fn hint(&self, fonts: &mut Fonts, width: f32) -> String {
        matterless_layout::elided(
            fonts,
            &self.placeholder,
            width,
            matterless_layout::Style {
                size: self.size(),
                line_height: self.line(),
                bold: false,
                italic: false,
                mono: false,
            },
        )
    }

    /// Inside the box, where the words go: what the caret is placed against,
    /// what a click is measured from, and what the text is drawn at.
    fn inner(&self, within: Rect) -> Rect {
        self.box_of(within).inset(self.padding())
    }

    /// What to hand `draw` and `react` so the box they paint lands exactly on
    /// `field`.
    ///
    /// A field paints itself *inside* what it is given, with room left over
    /// round it. Everywhere else that room is part of the panel the field sits
    /// in, and the caller can hand over the whole strip. The app's header has
    /// no room to spare -- it is 44 tall and a field wants 46 -- so there the
    /// caller says where the box goes and this works back to the rect that
    /// puts it there. Handing the box's own rect over instead squeezed
    /// everything inside it: measured, a 240x28 field came out as a 226x14
    /// border with two pixels of room for a twenty-pixel line, so the words
    /// sat across the bottom edge.
    pub fn around(&self, field: Rect) -> Rect {
        let margin = self.margin();
        Rect::new(
            field.x - margin,
            field.y - margin,
            field.width + margin * 2.0,
            field.height + margin * 2.0,
        )
    }

    /// How tall a box this field paints, given the room to paint it in.
    ///
    /// The inverse of `around`, for a caller that has to reserve the room
    /// before it knows where the box goes.
    pub fn box_height(&self) -> f32 {
        self.height() - self.margin() * 2.0
    }

    /// Where the caret sits inside the box, if it has one to show.
    ///
    /// Answered here rather than worked out while drawing, so a test can ask.
    /// `None` when the editor has no laid-out line to put it on, which is what
    /// a field that has never been laid out looks like.
    pub fn caret(&self, within: Rect) -> Option<(f32, f32)> {
        let inner = self.inner(within);
        let (x, y) = self.editor.cursor_position()?;
        Some((inner.x + x as f32, inner.y + y as f32 - self.scroll))
    }

    /// How many lines the text occupies, capped at what the box will show.
    fn lines(&self) -> usize {
        self.written().clamp(1, MAX_LINES)
    }

    /// Every line the text takes, which past `MAX_LINES` is not the number
    /// shown.
    fn written(&self) -> usize {
        self.editor
            .with_buffer(|buffer| buffer.layout_runs().count())
            .max(1)
    }

    /// How far the text can be scrolled inside the box.
    fn reach(&self) -> f32 {
        ((self.written() - self.lines()) as f32 * self.line()).max(0.0)
    }

    /// Every run, for a test that has to see how the text is broken up.
    #[cfg(test)]
    pub fn runs(&self) -> Vec<(usize, f32, usize, String)> {
        self.editor.with_buffer(|buffer| {
            buffer
                .layout_runs()
                .map(|run| {
                    (
                        run.line_i,
                        run.line_top,
                        run.glyphs.len(),
                        run.text.chars().take(24).collect::<String>(),
                    )
                })
                .collect()
        })
    }

    /// What is selected in the box, for a right-click to offer to copy.
    pub fn selected_text(&self) -> Option<String> {
        self.editor.copy_selection().filter(|said| !said.is_empty())
    }

    /// The selection's own bounds, for a test that has to see them.
    #[cfg(test)]
    pub fn bounds(&self) -> Option<((usize, usize), (usize, usize))> {
        let (start, end) = self.editor.selection_bounds()?;
        Some(((start.line, start.index), (end.line, end.index)))
    }

    /// Every rectangle the selection is drawn as: `(x, y, width)`, each one
    /// line tall.
    ///
    /// Worked out here rather than in `draw` so that what a test reads is
    /// what the window paints. The line filter below is the whole reason it
    /// is worth having in one place.
    pub fn selection_marks(&self, within: Rect) -> Vec<(f32, f32, f32)> {
        let inner = self.inner(within);
        let scroll = self.scroll;
        let mut out = Vec::new();
        if let Some((start, end)) = self.editor.selection_bounds() {
            self.editor.with_buffer(|buffer| {
                for run in buffer.layout_runs() {
                    // `highlight` only knows about the two lines a selection
                    // ends on: for any other line both of its tests
                    // short-circuit and every character comes back selected.
                    // Which lines are in range at all is the caller's to
                    // know, so a box of one line was right and a box of
                    // several lit up every line but the one being worked on.
                    if run.line_i < start.line || run.line_i > end.line {
                        continue;
                    }
                    for (x, width) in run.highlight(start, end) {
                        out.push((inner.x + x, inner.y + run.line_top - scroll, width));
                    }
                }
            });
        }
        out
    }

    /// Every misspelled word, as the rectangles it occupies: `(x, y, width)`,
    /// each one line tall -- worked out the way the selection is, so the line
    /// under a word lands under that word however the box has wrapped.
    ///
    /// Not the word being typed: one that touches the caret is still being
    /// written, and underlining every half-finished word as it goes by is
    /// how a spell checker becomes noise. It is judged once the caret leaves.
    pub fn spelling_marks(&self, within: Rect) -> Vec<(f32, f32, f32)> {
        self.misspelled_spans(within)
            .into_iter()
            .map(|(_, _, x, y, width)| (x, y, width))
            .collect()
    }

    /// The misspelled word under a point, if there is one: its line, where it
    /// is in that line, the word, and the whole line -- which is what a
    /// suggestion needs to know which language it is being written in.
    pub fn misspelled_at(
        &self,
        within: Rect,
        x: f32,
        y: f32,
    ) -> Option<(usize, std::ops::Range<usize>, String, String)> {
        let (line, range, ..) =
            self.misspelled_spans(within)
                .into_iter()
                .find(|(_, _, left, top, width)| {
                    x >= *left && x <= left + width && y >= *top && y <= top + self.line()
                })?;
        self.editor.with_buffer(|buffer| {
            let text = buffer.lines.get(line)?.text();
            Some((
                line,
                range.clone(),
                text.get(range)?.to_string(),
                text.to_string(),
            ))
        })
    }

    /// Puts `with` where a word was, as an edit the reader can undo like any
    /// other.
    pub fn replace_word(
        &mut self,
        fonts: &mut Fonts,
        line: usize,
        range: std::ops::Range<usize>,
        with: &str,
    ) {
        self.editor.set_cursor(Cursor::new(line, range.end));
        self.editor
            .set_selection(Selection::Normal(Cursor::new(line, range.start)));
        for character in with.chars() {
            self.act(fonts, Action::Insert(character));
        }
        self.touched = true;
    }

    /// Every misspelled word with where it is drawn: line, range, and the
    /// rectangles `spelling_marks` hands out.
    fn misspelled_spans(
        &self,
        within: Rect,
    ) -> Vec<(usize, std::ops::Range<usize>, f32, f32, f32)> {
        let Some(speller) = crate::spell::speller() else {
            return Vec::new();
        };
        let inner = self.inner(within);
        let scroll = self.scroll;
        let caret = self.editor.cursor();
        let mut out = Vec::new();
        self.editor.with_buffer(|buffer| {
            let found: Vec<(usize, std::ops::Range<usize>)> = buffer
                .lines
                .iter()
                .enumerate()
                .flat_map(|(line, text)| {
                    speller
                        .misspelled(text.text())
                        .into_iter()
                        .map(move |range| (line, range))
                })
                .filter(|(line, range)| {
                    !(*line == caret.line && range.start <= caret.index && caret.index <= range.end)
                })
                .collect();
            if found.is_empty() {
                return;
            }
            for run in buffer.layout_runs() {
                for (line, range) in found.iter().filter(|(line, _)| *line == run.line_i) {
                    let from = Cursor::new(*line, range.start);
                    let to = Cursor::new(*line, range.end);
                    for (x, width) in run.highlight(from, to) {
                        out.push((
                            *line,
                            range.clone(),
                            inner.x + x,
                            inner.y + run.line_top - scroll,
                            width,
                        ));
                    }
                }
            }
        });
        out
    }

    /// What is selected, as text. `None` when nothing is.
    pub fn selection(&self) -> Option<String> {
        self.editor.copy_selection()
    }

    /// A drag of the bar down the side of the text.
    ///
    /// Apart from the wheel because the two arrive through different doors: a
    /// drag is a pointer move with something held, which the window answers
    /// by reacting to the frame; a wheel turn is an event of its own with a
    /// path of its own. One method answering both was applied twice whenever
    /// that path reacted as well, and scrolled at double speed.
    ///
    /// Only the message boxes call either: a field is one line and has
    /// nowhere to scroll to.
    pub fn dragged(&mut self, input: &Input, within: Rect) {
        let reach = self.reach();
        let over = self.over(within);
        if let Some(scroll) = self.bar.react(&self.name, input, over, self.scroll, reach) {
            self.scroll = scroll.clamp(0.0, reach);
        }
    }

    /// A turn of the wheel over the box.
    ///
    /// The frame's boxes, because a wheel is answered by whichever panel the
    /// pointer is over and only they can say which that is -- the same
    /// question the conversation and the lists ask.
    /// Says whether it took the turn: over the box, with more in it than it
    /// shows.
    pub fn wheeled(&mut self, input: &Input, placed: &[Placed], within: Rect) -> bool {
        let _ = within;
        let reach = self.reach();
        match input.wheel_over(placed, |name| name == self.name) {
            Some((_, y)) if reach > 0.0 => {
                self.scroll = (self.scroll - y).clamp(0.0, reach);
                true
            }
            _ => false,
        }
    }

    /// The parts of a box that answer to where the pointer is: the bar down
    /// the side of the text, and what is waiting to be sent with it.
    ///
    /// Their own call rather than part of `draw`, because `draw` has no input
    /// to hand and six of the eight boxes in this window are one-line fields
    /// with nothing to scroll and nothing attached. The two that can have
    /// either ask for it.
    pub fn draw_over(&self, into: &mut Canvas<'_>, input: &Input, within: Rect) {
        let reach = self.reach();
        if self.bar.needed(reach) {
            self.bar.draw(
                into,
                &self.name,
                input,
                self.over(within),
                self.scroll,
                reach,
            );
        }
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        // What the box can do to a message, between the paperclip and Send.
        // Quiet until the pointer is on one: seven marks at full ink under
        // every conversation is a row of buttons shouting over the words
        // above them.
        for (how, rect) in self.marks(within) {
            let under =
                input.hovered() == Some(format!("{}/mark/{}", self.name, how.slug()).as_str());
            if under {
                scene.rounded(rect.x, rect.y, rect.width, rect.height, palette.raised, 5.0);
            }
            let mark = painter.run(
                fonts,
                how.glyph(),
                rect.x + 5.0,
                rect.y + 2.0,
                Run::mark(15.0),
            );
            scene.glyphs(
                mark,
                if under { palette.ink } else { palette.soft },
                palette.faint,
            );
        }

        // The way to an emoji without knowing its name.
        if !self.plain && self.tools_for == Tools::Writing {
            let rect = self.emoji(within);
            let under = input.hovered() == Some(format!("{}/emoji", self.name).as_str());
            if under {
                scene.rounded(rect.x, rect.y, rect.width, rect.height, palette.raised, 5.0);
            }
            let mark = painter.run(
                fonts,
                matterless_layout::marks::REACT,
                rect.x + 5.0,
                rect.y + 2.0,
                Run::mark(15.0),
            );
            scene.glyphs(
                mark,
                if under { palette.ink } else { palette.soft },
                palette.faint,
            );
        }

        // What is waiting to go with this message, above the tools. A press
        // takes one off: the window holds the uploads, so this only says
        // which one was pressed.
        for (at, chip) in self.tray(within).into_iter().enumerate() {
            let under = input.hovered() == Some(format!("{}/unattach/{at}", self.name).as_str());
            scene.rounded(
                chip.x,
                chip.y,
                chip.width,
                chip.height,
                if under { palette.hover } else { palette.raised },
                5.0,
            );
            // A picture is shown rather than named. Nothing is drawn until the
            // bytes arrive, which leaves the plate above standing in for it --
            // the same rule the conversation follows, and the reason the tray
            // does not change size when one lands.
            if self.waiting[at].tiled() {
                let shown = chip.height - TILE_NAME;
                // On `on_its_way`, not on "is there a picture": a key is
                // chosen the moment the upload answers and the bytes are a
                // fetch behind it, so matching on the key drew an image the
                // atlas could not draw and no spinner either -- a dark square
                // with nothing happening on it.
                match self.waiting[at]
                    .picture
                    .clone()
                    .filter(|_| !self.waiting[at].on_its_way)
                {
                    Some(key) => scene.extend([matterless_paint::Piece::Image {
                        x: chip.x,
                        y: chip.y,
                        width: chip.width,
                        height: shown,
                        key,
                        radius: 5.0,
                    }]),
                    // Nothing to draw yet, so the plate and a spinner on it.
                    // A dark tile alone says "something is here" and not
                    // "something is happening", and what is being waited
                    // through is seconds of upload.
                    None => {
                        scene.rounded(chip.x, chip.y, chip.width, shown, palette.ground, 5.0);
                        match self.waiting[at].refused.as_deref() {
                            Some(why) => {
                                let glyphs = painter.run(
                                    fonts,
                                    why,
                                    chip.x + 5.0,
                                    chip.y + 20.0,
                                    Run {
                                        size: 11.0,
                                        line_height: 13.0,
                                        wrap: (chip.width - 10.0).max(8.0),
                                        ..Run::label(f32::MAX)
                                    },
                                );
                                scene.glyphs(glyphs, palette.danger, palette.faint);
                            }
                            None => spinner(
                                scene,
                                chip.x + chip.width / 2.0,
                                chip.y + shown / 2.0,
                                self.spinning,
                                palette,
                            ),
                        }
                    }
                }
                // Its name under it. A preview alone is not enough -- two
                // screenshots of the same window look alike at this size --
                // and a name alone is not either, which is what the tray used
                // to be.
                let said = matterless_layout::elided(
                    fonts,
                    &self.waiting[at].name,
                    (chip.width - 8.0).max(8.0),
                    matterless_layout::Style {
                        size: 11.0,
                        line_height: 14.0,
                        bold: false,
                        italic: false,
                        mono: false,
                    },
                );
                let glyphs = painter.run(
                    fonts,
                    &said,
                    chip.x + 4.0,
                    chip.y + shown + 1.0,
                    Run {
                        size: 11.0,
                        line_height: 14.0,
                        wrap: f32::MAX,
                        ..Run::label(f32::MAX)
                    },
                );
                scene.glyphs(glyphs, palette.soft, palette.faint);
                // Over the picture, and always readable: the corner it sits in
                // belongs to whatever was photographed.
                scene.rounded(
                    chip.right() - 19.0,
                    chip.y + 3.0,
                    16.0,
                    16.0,
                    palette.ground,
                    8.0,
                );
                let cross = painter.run(
                    fonts,
                    matterless_layout::marks::CLOSE,
                    chip.right() - 16.0,
                    chip.y + 4.0,
                    Run::mark(11.0),
                );
                scene.glyphs(
                    cross,
                    if under { palette.ink } else { palette.soft },
                    palette.faint,
                );
                continue;
            }
            let room = (chip.width - 22.0).max(10.0);
            let said = matterless_layout::elided(
                fonts,
                &self.waiting[at].name,
                room,
                matterless_layout::Style {
                    size: 12.0,
                    line_height: 16.0,
                    bold: false,
                    italic: false,
                    mono: false,
                },
            );
            let glyphs = painter.run(
                fonts,
                &said,
                chip.x + 7.0,
                chip.y + (chip.height - 16.0) / 2.0,
                Run::label(f32::MAX),
            );
            scene.glyphs(glyphs, palette.soft, palette.faint);
            // The way to take it off, on its own end of the chip.
            let cross = painter.run(
                fonts,
                matterless_layout::marks::CLOSE,
                chip.right() - 15.0,
                chip.y + (chip.height - 14.0) / 2.0,
                Run::mark(11.0),
            );
            scene.glyphs(
                cross,
                if under { palette.ink } else { palette.faint },
                palette.faint,
            );
        }
    }

    /// The window the text is shown through: the lines on screen, and nothing
    /// of the paperclip and Send below them.
    fn over(&self, within: Rect) -> Rect {
        let inner = self.inner(within);
        Rect::new(
            inner.x,
            inner.y,
            inner.width,
            self.lines() as f32 * self.line(),
        )
    }

    /// Keeps the caret inside the window the box shows.
    ///
    /// Called wherever the text or the caret can have moved, rather than only
    /// on a keystroke: a caret nobody can see is a box being typed into
    /// blind, and re-wrapping at a new width moves one without anybody
    /// touching the keyboard.
    fn follow_caret(&mut self) {
        let shown = self.lines() as f32 * self.line();
        let Some((_, y)) = self.editor.cursor_position() else {
            self.scroll = self.scroll.clamp(0.0, self.reach());
            return;
        };
        let top = y as f32;
        if top < self.scroll {
            self.scroll = top;
        } else if top + self.line() > self.scroll + shown {
            self.scroll = top + self.line() - shown;
        }
        self.scroll = self.scroll.clamp(0.0, self.reach());
    }

    /// The height the strip needs, which grows with the message.
    pub fn height(&self) -> f32 {
        let tools = if self.plain { 0.0 } else { TOOLS };
        self.lines() as f32 * self.line()
            + self.padding() * 2.0
            + self.margin() * 2.0
            + tools
            + self.held()
    }

    /// The room the waiting attachments take, which is a row or nothing.
    ///
    /// One row however many there are: they are names on a line and they run
    /// out of width long before they run out of box, which is what the
    /// eliding is for. A picture among them makes the row deep enough to see
    /// one in -- all of them, because a row of two heights reads as two rows.
    fn held(&self) -> f32 {
        if self.plain || self.waiting.is_empty() {
            return 0.0;
        }
        match self.waiting.iter().any(|held| held.tiled()) {
            true => TILE,
            false => WAITING,
        }
    }

    /// Where the waiting attachments sit: between the words and the tools.
    fn shelf(&self, within: Rect) -> Rect {
        let tools = self.tools(within);
        Rect::new(tools.x, tools.y - self.held(), tools.width, self.held())
    }

    /// Where every one of them sits on that shelf.
    ///
    /// Laid out in one place and indexed by `waiting_at`, because the drawing,
    /// the hit boxes and the press all have to agree about it -- and with
    /// pictures in the row the widths are no longer all the same, so "the nth
    /// of n equal shares" stopped being an answer.
    ///
    /// The gaps and the margins come out of the width before it is shared, so
    /// that however many are waiting the last one ends inside the box: a chip
    /// drawn past the edge can be neither read nor pressed off again.
    fn tray(&self, within: Rect) -> Vec<Rect> {
        let shelf = self.shelf(within);
        let count = self.waiting.len();
        if shelf.height <= 0.0 || count == 0 {
            return Vec::new();
        }
        let tall = shelf.height - 6.0;
        let room = (shelf.width - CHIP_MARGIN * 2.0 - CHIP_GAP * (count - 1) as f32).max(0.0);
        let share = (room / count as f32).min(CHIP);
        let mut at = shelf.x + CHIP_MARGIN;
        let mut places = Vec::with_capacity(count);
        for held in &self.waiting {
            // A picture keeps its own shape, so a tall screenshot is not
            // stretched into a wide box -- measured against the picture's own
            // part of the tile, not the name's. Never wider than its share:
            // the row has to end inside the box whatever is in it.
            let wide = match held.tiled() {
                true => {
                    ((tall - TILE_NAME) * held.aspect()).clamp(TILE_NARROWEST.min(share), share)
                }
                false => share,
            };
            places.push(Rect::new(at, shelf.y + 3.0, wide, tall));
            at += wide + CHIP_GAP;
        }
        places
    }

    /// Where one of them sits, for the boxes and the drawing.
    fn waiting_at(&self, within: Rect, at: usize) -> Option<Rect> {
        self.tray(within).get(at).copied()
    }

    /// The pictures the tray needs before it can show anything.
    ///
    /// The same shape every other widget answers with, so the window gathers
    /// them all the same way: what to fetch, and how big it will be drawn.
    pub fn wants(&self) -> Vec<(String, u32, u32)> {
        self.waiting
            .iter()
            .filter_map(|held| {
                let key = held.picture.clone()?;
                let (wide, tall) = held.shape;
                Some((key, wide.max(1.0) as u32, tall.max(1.0) as u32))
            })
            .collect()
    }

    /// Inside the box, and around it. Tighter on a field than on a message.
    fn padding(&self) -> f32 {
        if self.plain { FIELD_PADDING } else { PADDING }
    }

    /// The clear room between the box and the edges of its strip.
    ///
    /// Public because it is blank ground somebody else can use: the typing
    /// pill sits in the band above the box, which belongs to the strip and
    /// has nothing drawn in it.
    pub fn margin(&self) -> f32 {
        if self.plain { FIELD_MARGIN } else { MARGIN }
    }

    /// The row of buttons along the bottom of the box, and the room it takes.
    ///
    /// Its own row rather than beside the text: a button level with the first
    /// line would be somewhere different once the box had grown to eight, and
    /// a reader should not have to find it again after typing.
    fn tools(&self, within: Rect) -> Rect {
        let outer = self.box_of(within);
        Rect::new(outer.x, outer.bottom() - TOOLS, outer.width, TOOLS)
    }

    /// The strip at the bottom of a panel, and what is left above it.
    /// Where the attach button sits, inside the box on the left.
    pub fn attach(&self, within: Rect) -> Rect {
        let tools = self.tools(within);
        Rect::new(tools.x + 6.0, tools.y + 4.0, BUTTON, BUTTON)
    }

    /// Where the send button sits, inside the box on the right.
    ///
    /// The same place Save takes when the box is changing a message rather
    /// than writing one: the button that does the thing is on the right in
    /// both, so the reader does not have to look for it twice.
    pub fn send(&self, within: Rect) -> Rect {
        let tools = self.tools(within);
        let width = match self.tools_for {
            Tools::Writing => SEND,
            Tools::Editing => SEND,
        };
        Rect::new(tools.right() - width - 6.0, tools.y + 4.0, width, BUTTON)
    }

    /// Where the emoji button sits: beside Send, as in the official client.
    pub fn emoji(&self, within: Rect) -> Rect {
        let send = self.send(within);
        Rect::new(send.x - MARK_GAP * 2.0 - BUTTON, send.y, BUTTON, BUTTON)
    }

    /// Where the marking-up buttons sit, left to right after the paperclip.
    ///
    /// Empty when the strip is too narrow for them. The same rule the
    /// header's search field follows: a row of buttons squeezed into a column
    /// that cannot hold them is worse than a row that is not there, and the
    /// chords still work either way.
    pub fn marks(&self, within: Rect) -> Vec<(Format, Rect)> {
        if self.plain {
            return Vec::new();
        }
        let tools = self.tools(within);
        let from = self.attach(within).right() + MARK_GAP * 2.0;
        let to = match self.cancel(within) {
            Some(cancel) => cancel.x,
            None if self.tools_for == Tools::Writing => self.emoji(within).x,
            None => self.send(within).x,
        };
        let each = BUTTON + MARK_GAP;
        let room = to - from - MARK_GAP * 2.0;
        if room < each * Format::EVERY.len() as f32 {
            return Vec::new();
        }
        Format::EVERY
            .into_iter()
            .enumerate()
            .map(|(at, how)| {
                (
                    how,
                    Rect::new(from + at as f32 * each, tools.y + 4.0, BUTTON, BUTTON),
                )
            })
            .collect()
    }

    /// Where the way out sits: left of Save, and only while editing.
    ///
    /// `None` for a box a message is being written in. Nothing is being
    /// abandoned there -- the words have not been said yet -- and a Cancel
    /// beside Send would read as a way to unsay them.
    pub fn cancel(&self, within: Rect) -> Option<Rect> {
        if self.tools_for != Tools::Editing {
            return None;
        }
        let send = self.send(within);
        Some(Rect::new(
            send.x - CHIP_GAP - CANCEL,
            send.y,
            CANCEL,
            send.height,
        ))
    }

    /// The two buttons, so a pointer can land on them.
    pub fn boxes_in(&self, within: Rect) -> Vec<Placed> {
        if self.plain {
            return Vec::new();
        }
        let mut placed = self.bar.boxes(&self.name, self.over(within), self.reach());
        for at in 0..self.waiting.len() {
            if let Some(chip) = self.waiting_at(within, at) {
                placed.push(Placed {
                    name: format!("{}/unattach/{at}", self.name),
                    rect: chip,
                    depth: 4,
                });
            }
        }
        // The paperclip belongs to a message being written: there is
        // nothing to attach to a message that has already been said.
        if self.tools_for == Tools::Writing {
            placed.push(Placed {
                name: format!("{}/attach", self.name),
                rect: self.attach(within),
                depth: 3,
            });
            placed.push(Placed {
                name: format!("{}/emoji", self.name),
                rect: self.emoji(within),
                depth: 3,
            });
        }
        for (how, rect) in self.marks(within) {
            placed.push(Placed {
                name: format!("{}/mark/{}", self.name, how.slug()),
                rect,
                depth: 3,
            });
        }
        if let Some(cancel) = self.cancel(within) {
            placed.push(Placed {
                name: format!("{}/cancel", self.name),
                rect: cancel,
                depth: 3,
            });
        }
        placed.push(Placed {
            name: format!("{}/send", self.name),
            rect: self.send(within),
            depth: 3,
        });
        placed
    }

    /// What a press on one of them means, if it landed on one.
    pub fn pressed(&self, input: &Input) -> Option<Button> {
        let clicked = input.clicked()?;
        match clicked.strip_prefix(&format!("{}/", self.name))? {
            "attach" => Some(Button::Attach),
            "emoji" => Some(Button::Emoji),
            "cancel" => Some(Button::Cancel),
            // One name for the button on the right, because it is one button
            // in one place -- what it means is the box's business, not the hit
            // test's.
            "send" => Some(match self.tools_for {
                Tools::Writing => Button::Send,
                Tools::Editing => Button::Save,
            }),
            other => match other.strip_prefix("mark/") {
                Some(slug) => Format::from_slug(slug).map(Button::Mark),
                None => other
                    .strip_prefix("unattach/")
                    .and_then(|at| at.parse().ok())
                    .map(Button::Unattach),
            },
        }
    }

    pub fn strip(&self, within: Rect) -> Rect {
        let height = self.height().min(within.height);
        Rect::new(within.x, within.bottom() - height, within.width, height)
    }

    pub fn above(&self, within: Rect) -> Rect {
        let height = self.height().min(within.height);
        Rect::new(
            within.x,
            within.y,
            within.width,
            (within.height - height).max(0.0),
        )
    }

    /// The box itself, inside the strip's margin.
    fn box_of(&self, within: Rect) -> Rect {
        let strip = self.strip(within);
        Rect::new(
            strip.x + self.margin(),
            strip.y + self.margin(),
            (strip.width - self.margin() * 2.0).max(0.0),
            (strip.height - self.margin() * 2.0).max(0.0),
        )
    }

    /// The box as a hit target, so a click lands on it and the wheel over it
    /// does not scroll the conversation behind.
    pub fn boxes(&self, within: Rect) -> Vec<Placed> {
        vec![Placed {
            name: self.name.clone(),
            rect: self.strip(within),
            depth: 1,
        }]
    }

    /// Applies a frame's input. Answers the message when the reader sent one.
    ///
    /// Enter sends and Shift+Enter breaks the line, which is the convention
    /// every chat client shares and the opposite of what a text area does by
    /// default -- so it is decided here rather than left to the editor.
    pub fn react(
        &mut self,
        fonts: &mut Fonts,
        input: &Input,
        within: Rect,
        clipboard: &mut String,
    ) -> Option<String> {
        let inner = self.inner(within);
        let focused = input.focus() == Some(self.name.as_str());
        let caret_was = (self.editor.cursor(), self.editor.selection());

        // The pointer puts the caret where it was clicked, and dragging from
        // there selects. Coordinates are the buffer's own, so the box's origin
        // comes off first.
        if let Some((x, y)) = input.pointer_at()
            && input.pressed() == Some(self.name.as_str())
        {
            // Through the scroll: the point is where the pointer is on
            // screen and the buffer counts from the first line of the text,
            // not from the first line on show.
            let at = ((x - inner.x) as i32, (y - inner.y + self.scroll) as i32);
            // The frame the button went down places the caret; every frame
            // after that drags a selection from it.
            // Two presses take the word under the pointer and three take the
            // line, which is what every other text box does.
            let action = match input.pressed_now() == Some(self.name.as_str()) {
                true => match input.clicks() {
                    // Shift reaches from where the caret already is: a drag
                    // keeps the selection's anchor, or takes the caret as one.
                    1 if input.mods().shift => Action::Drag { x: at.0, y: at.1 },
                    1 => Action::Click { x: at.0, y: at.1 },
                    2 => Action::DoubleClick { x: at.0, y: at.1 },
                    _ => Action::TripleClick { x: at.0, y: at.1 },
                },
                false => Action::Drag { x: at.0, y: at.1 },
            };
            let system = fonts.system_mut();
            self.editor.action(system, action);
        }

        if !focused {
            return None;
        }

        let mods = input.mods();
        let mut sent = None;
        for key in input.keys() {
            match key {
                Key::Enter if mods.shift => self.new_line(fonts),
                // Tab nests a list item, and only a list item. A box is not a
                // form and there is nowhere for a tab to take the caret, so
                // outside a list it is left alone rather than inserting one:
                // a literal tab in a message means nothing to markdown.
                Key::Tab if self.nesting(mods.shift, fonts) => {}
                Key::Enter if self.held => {}
                Key::Enter => {
                    let text = self.text();
                    // An empty box with a file waiting in it is still worth
                    // sending: the file is the message, and refusing it
                    // strands the attachment with no way to get it out.
                    if !text.trim().is_empty() || !self.waiting.is_empty() {
                        sent = Some(text);
                    }
                }
                // A word at a time, which is what every other text box does
                // and what a mistyped `@name` wants.
                Key::Backspace if mods.command => self.rub_out(fonts, Motion::LeftWord),
                Key::Delete if mods.command => self.rub_out(fonts, Motion::RightWord),
                Key::Backspace => self.act(fonts, Action::Backspace),
                Key::Delete => self.act(fonts, Action::Delete),
                Key::Escape => self.editor.set_selection(Selection::None),
                Key::Left if mods.command => self.motion(fonts, Motion::LeftWord, mods.shift),
                Key::Right if mods.command => self.motion(fonts, Motion::RightWord, mods.shift),
                Key::Left => self.motion(fonts, Motion::Left, mods.shift),
                Key::Right => self.motion(fonts, Motion::Right, mods.shift),
                Key::Up => self.motion(fonts, Motion::Up, mods.shift),
                Key::Down => self.motion(fonts, Motion::Down, mods.shift),
                // The ends of the whole message rather than of the line, which
                // in a box that grows to eight lines is a different place.
                Key::Home if mods.command => self.motion(fonts, Motion::BufferStart, mods.shift),
                Key::End if mods.command => self.motion(fonts, Motion::BufferEnd, mods.shift),
                Key::Home => self.along_the_row(fonts, false, mods.shift),
                Key::End => self.along_the_row(fonts, true, mods.shift),
                _ => {}
            }
        }

        // Back a step, and forward again. Both spellings of redo, because both
        // are in use and a reader has one of them in their fingers.
        if input.chord(Key::Char('z')) && !mods.shift {
            self.walk(fonts, true);
        }
        if (input.chord(Key::Char('z')) && mods.shift) || input.chord(Key::Char('y')) {
            self.walk(fonts, false);
        }
        if input.chord(Key::Char('a')) {
            // Anchored at the start and moved to the end, which is what a
            // selection *is* here: there is no "select everything" action.
            self.editor.set_cursor(Cursor::new(0, 0));
            self.editor
                .set_selection(Selection::Normal(self.editor.cursor()));
            self.motion(fonts, Motion::BufferEnd, true);
        }
        if input.chord(Key::Char('c'))
            && let Some(text) = self.editor.copy_selection()
        {
            *clipboard = text;
        }
        if input.chord(Key::Char('x'))
            && let Some(text) = self.editor.copy_selection()
        {
            *clipboard = text;
            self.editor.start_change();
            self.editor.delete_selection();
            self.remember();
            self.touched = true;
        }
        // The chords everybody arrives with. Taken before the paste, and
        // before typed text is folded in, so a platform reporting the chord
        // *and* the letter does not also type a b. Not in a field: a query is
        // not markdown, and Ctrl+K, which opens the switcher, put a backquote
        // into the switcher's own box.
        for (key, how) in [
            (Key::Char('b'), Format::Bold),
            (Key::Char('i'), Format::Italic),
            (Key::Char('k'), Format::Code),
        ] {
            if !self.plain && input.chord(key) {
                self.mark_up(how, fonts);
            }
        }
        // The official client's chord for a link.
        if !self.plain && mods.command && mods.alt && !mods.shift && input.struck(Key::Char('k')) {
            self.mark_up(Format::Link, fonts);
        }
        if input.chord(Key::Char('v')) && !clipboard.is_empty() {
            let pasted = clipboard.clone();
            // Remembered like any edit: a paste left out of the history made
            // the next undo reach past it, against a text that had moved.
            self.editor.start_change();
            self.editor.insert_string(&pasted, None);
            self.remember();
            self.touched = true;
        }

        // Typed text last, and only when no chord claimed the frame: a platform
        // that reports `Ctrl+V` as both a chord and the letter "v" would
        // otherwise paste and then type a v.
        if !input.typed().is_empty() && !mods.command {
            for character in input.typed().chars() {
                // Control characters are not text. A newline arrives as Enter,
                // which has already been decided above.
                if !character.is_control() {
                    self.act(fonts, Action::Insert(character));
                    self.touched = true;
                }
            }
        }

        if sent.is_some() {
            self.clear(fonts);
        }
        // Last, after every way the text or the caret can have moved this
        // frame: typing, deleting, pasting, undoing, or walking with the
        // arrows. And only when it did: a frame of the pointer moving over a
        // box scrolled by the wheel snapped it back to the caret, and the two
        // fought for as long as the wheel turned.
        if (self.editor.cursor(), self.editor.selection()) != caret_was {
            self.caret_moved = true;
            self.follow_caret();
        } else {
            self.scroll = self.scroll.clamp(0.0, self.reach());
        }
        sent
    }

    /// Marks the selection up, or opens the marks for words to be typed.
    ///
    /// One change around the whole operation, not one per action: undo steps
    /// back "I made that bold" rather than three quarters of it.
    ///
    /// Nothing clever about already-marked text. Pressing bold twice gives
    /// `****`, which is what the official client does and is honest about
    /// what the button is -- markdown typed for you, not a style applied to a
    /// range that something has to keep track of.
    pub fn mark_up(&mut self, how: Format, fonts: &mut Fonts) {
        self.editor.start_change();
        if how == Format::Link {
            self.link(fonts);
            self.remember();
            self.touched = true;
            self.follow_caret();
            return;
        }
        match how.around() {
            Some((before, after)) => match self.editor.copy_selection() {
                Some(chosen) => {
                    self.editor.delete_selection();
                    self.editor
                        .insert_string(&format!("{before}{chosen}{after}"), None);
                }
                None => {
                    self.editor.insert_string(&format!("{before}{after}"), None);
                    // Between the marks, so whatever is typed next lands
                    // inside them. A caret left after the closing pair means
                    // typing outside what was just opened.
                    for _ in 0..after.chars().count() {
                        let system = fonts.system_mut();
                        self.editor.action(system, Action::Motion(Motion::Previous));
                    }
                }
            },
            // A prefix belongs at the start of the line, whatever the caret
            // is in the middle of. `Motion::Home` is the logical line here,
            // which is what a list marker wants -- a wrapped paragraph is one
            // line as far as markdown is concerned.
            None => {
                // Read before anything moves: which line the caret is on, and
                // what that line and the one above already say.
                let held = self.text();
                let lines: Vec<&str> = held.lines().collect();
                let was = self.editor.cursor();
                let at = was.line;
                let this = lines.get(at).copied().unwrap_or_default();

                let system = fonts.system_mut();
                self.editor.action(system, Action::Motion(Motion::Home));
                match how.already_on(this) {
                    // A second press takes it off again.
                    Some(width) => {
                        for _ in 0..width {
                            let system = fonts.system_mut();
                            self.editor.action(system, Action::Delete);
                        }
                    }
                    None => {
                        self.editor.insert_string(how.in_front(), None);
                        // Which number it actually is, counted at its own
                        // level of nesting rather than from whatever line
                        // happens to be above.
                        if how == Format::Numbers {
                            self.renumber(at, fonts);
                        }
                        self.after_the_marker(at, was, 0);
                    }
                }
            }
        }
        self.remember();
        self.touched = true;
        self.follow_caret();
    }

    /// `[words](url)` around the selection, as the official client writes it,
    /// with `url` chosen so the address is typed or pasted over it. A chosen
    /// address becomes the target instead, and with nothing chosen the caret
    /// waits between the brackets for the words.
    fn link(&mut self, fonts: &mut Fonts) {
        let chosen = self.editor.copy_selection().unwrap_or_default();
        self.editor.delete_selection();
        let back = |editor: &mut Editor<'static>, fonts: &mut Fonts, by: usize| {
            for _ in 0..by {
                let system = fonts.system_mut();
                editor.action(system, Action::Motion(Motion::Previous));
            }
        };
        let address = chosen.starts_with("https://") || chosen.starts_with("http://");
        if address && !chosen.contains(char::is_whitespace) {
            self.editor.insert_string(&format!("[]({chosen})"), None);
            back(&mut self.editor, fonts, chosen.chars().count() + 3);
            return;
        }
        if chosen.is_empty() {
            self.editor.insert_string("[](url)", None);
            back(&mut self.editor, fonts, "](url)".len());
            return;
        }
        self.editor.insert_string(&format!("[{chosen}](url)"), None);
        back(&mut self.editor, fonts, 1);
        let end = self.editor.cursor();
        back(&mut self.editor, fonts, "url".len());
        self.editor.set_selection(Selection::Normal(end));
    }

    /// Puts the caret at the start of one line, for a test that has to press
    /// a button on a particular one.
    ///
    /// Nothing in the window needs this -- a reader puts the caret there by
    /// pressing -- but a list marker is about a line, and a test that could
    /// only ever act on the first line would not have caught the counting.
    #[cfg(test)]
    fn put_caret_on_line_for_test(&mut self, line: usize, fonts: &mut Fonts) {
        let system = fonts.system_mut();
        self.editor
            .action(system, Action::Motion(Motion::BufferStart));
        for _ in 0..line {
            let system = fonts.system_mut();
            self.editor.action(system, Action::Motion(Motion::Down));
        }
        let system = fonts.system_mut();
        self.editor.action(system, Action::Motion(Motion::Home));
    }

    /// A new line, carrying the list on if the caret is in one.
    ///
    /// What every editor does and what the reader asked for: a line begun
    /// under `- one` starts `- `, a line under `3. three` starts `4. `, and
    /// pressing it again on an item with nothing in it leaves the list rather
    /// than adding an empty bullet for ever.
    ///
    /// The indent is carried too, which is the whole of nesting: an item two
    /// spaces in continues two spaces in, and Tab takes an item further in.
    fn new_line(&mut self, fonts: &mut Fonts) {
        let held = self.text();
        let lines: Vec<&str> = held.lines().collect();
        let at = self.editor.cursor().line;
        let this = lines.get(at).copied().unwrap_or_default();
        let Some(marker) = carries_a_list(this) else {
            return self.act(fonts, Action::Enter);
        };
        // An item with nothing in it: the reader has pressed it twice, which
        // means they are done with the list. Take the marker off and leave a
        // plain line rather than starting another empty item.
        if this.trim_end() == marker.whole().trim_end() {
            self.editor.start_change();
            let system = fonts.system_mut();
            self.editor.action(system, Action::Motion(Motion::Home));
            for _ in 0..marker.whole().chars().count() {
                let system = fonts.system_mut();
                self.editor.action(system, Action::Delete);
            }
            let system = fonts.system_mut();
            self.editor.action(system, Action::Motion(Motion::End));
            self.remember();
            self.touched = true;
            self.follow_caret();
            return;
        }
        self.editor.start_change();
        let system = fonts.system_mut();
        self.editor.action(system, Action::Enter);
        self.editor.insert_string(&marker.next(), None);
        self.remember();
        self.touched = true;
        self.follow_caret();
    }

    /// Takes a list item one level in, or back out. Answers whether it did.
    ///
    /// Two spaces, because that is what the markdown this window parses reads
    /// as a nested list -- the indent is the nesting, and there is nothing
    /// else to record it in.
    fn nesting(&mut self, back_out: bool, fonts: &mut Fonts) -> bool {
        const STEP: &str = "  ";
        let held = self.text();
        let lines: Vec<&str> = held.lines().collect();
        let at = self.editor.cursor().line;
        let this = lines.get(at).copied().unwrap_or_default();
        let Some(marker) = carries_a_list(this) else {
            return false;
        };
        if back_out && marker.indent.is_empty() {
            return false;
        }
        // Where the reader actually is, so they are still there afterwards.
        // Editing the marker moves the caret to the middle of it, and the
        // next thing typed then lands inside the marker instead of in the
        // words -- which is what the nesting test caught.
        let was = self.editor.cursor();
        self.editor.start_change();
        let system = fonts.system_mut();
        self.editor.action(system, Action::Motion(Motion::Home));
        match back_out {
            true => {
                for _ in 0..STEP.len().min(marker.indent.len()) {
                    let system = fonts.system_mut();
                    self.editor.action(system, Action::Delete);
                }
            }
            false => self.editor.insert_string(STEP, None),
        }
        // A nested item starts its own count, and an item brought back out
        // rejoins the one it is returning to.
        if marker.number.is_some() {
            self.renumber(at, fonts);
        }
        self.after_the_marker(at, was, marker.whole().len());
        self.remember();
        self.touched = true;
        self.follow_caret();
        true
    }

    /// Puts the caret back where it was, moved by however much the marker
    /// in front of it changed.
    ///
    /// Byte indices, which is what `cosmic-text` counts in. A marker is ASCII
    /// so the arithmetic is the same either way, but the cursor is not the
    /// place to start assuming that.
    fn after_the_marker(&mut self, line: usize, was: Cursor, before: usize) {
        let held = self.text();
        let after = held
            .lines()
            .nth(line)
            .and_then(carries_a_list)
            .map_or(0, |marker| marker.whole().len());
        let index = (was.index + after).saturating_sub(before);
        self.editor.set_cursor(Cursor::new(line, index));
    }

    /// Sets one ordered item's number from the item above it at its own level.
    fn renumber(&mut self, at: usize, fonts: &mut Fonts) {
        let held = self.text();
        let lines: Vec<&str> = held.lines().collect();
        let Some(marker) = lines.get(at).copied().and_then(carries_a_list) else {
            return;
        };
        let Some(number) = marker.number else { return };
        // The nearest line above at the same indent, stopping at anything
        // shallower: that is where this level's count lives.
        let mut wanted = 1;
        for above in lines[..at].iter().rev() {
            let Some(other) = carries_a_list(above) else {
                break;
            };
            if other.indent.len() < marker.indent.len() {
                break;
            }
            if other.indent.len() == marker.indent.len() {
                wanted = other.number.map_or(1, |was| was + 1);
                break;
            }
        }
        if wanted == number {
            return;
        }
        let system = fonts.system_mut();
        self.editor.action(system, Action::Motion(Motion::Home));
        for _ in 0..marker.indent.chars().count() {
            let system = fonts.system_mut();
            self.editor.action(system, Action::Motion(Motion::Next));
        }
        for _ in 0..number.to_string().len() {
            let system = fonts.system_mut();
            self.editor.action(system, Action::Delete);
        }
        self.editor.insert_string(&wanted.to_string(), None);
    }

    /// Closes the change opened around an edit and puts it on the undo stack.
    fn remember(&mut self) {
        let Some(change) = self
            .editor
            .finish_change()
            .filter(|one| !one.items.is_empty())
        else {
            return;
        };
        self.undone.clear();
        self.done.push(change);
    }

    /// Does one thing to the text, and remembers that it did.
    ///
    /// The change is opened and closed around every edit rather than around a
    /// run of them, so undo steps back one action: a reader who typed a word
    /// and pressed undo expects the word gone, not the sentence. An action
    /// that changed nothing -- a motion, an escape -- hands back no change and
    /// leaves the stacks alone.
    fn act(&mut self, fonts: &mut Fonts, action: Action) {
        let system = fonts.system_mut();
        self.editor.start_change();
        self.editor.action(system, action);
        let Some(change) = self
            .editor
            .finish_change()
            .filter(|one| !one.items.is_empty())
        else {
            return;
        };
        // A different future has been chosen: what was undone before it cannot
        // be redone without throwing this away.
        self.undone.clear();
        match self
            .done
            .last_mut()
            .filter(|last| carries_on(last, &change))
        {
            Some(last) => last.items.extend(change.items),
            None => self.done.push(change),
        }
    }

    /// Steps back one edit, or forward again.
    ///
    /// Reversing a change and applying it is what undoing one *is* here --
    /// `cosmic-text` hands back what an edit was and can turn it round, so
    /// nothing has to be kept but the changes themselves.
    fn walk(&mut self, fonts: &mut Fonts, back: bool) {
        let from = match back {
            true => &mut self.done,
            false => &mut self.undone,
        };
        let Some(change) = from.pop() else {
            return;
        };
        // Both stacks hold changes the way they were made, and only undoing
        // turns one round. Reversing on the way forward as well applies the
        // undo a second time instead of redoing it -- which walks the cursors
        // off the text they were recorded against, and lands inside a letter
        // rather than between two.
        let mut applied = change.clone();
        if back {
            applied.reverse();
        }
        self.editor.apply_change(&applied);
        self.editor.shape_as_needed(fonts.system_mut(), false);
        match back {
            true => self.undone.push(change),
            false => self.done.push(change),
        }
    }

    /// Moves the caret, extending the selection when shift is held.
    ///
    /// The anchor is the caller's to manage: the editor moves a cursor, and
    /// whether that drags a selection behind it is a decision above it.
    /// Rubs out as far as one motion reaches.
    ///
    /// There is no "delete a word" action: a selection out to the word
    /// boundary and then a backspace is what one is. Anything already selected
    /// goes instead, which is what a reader who selected something and pressed
    /// it meant.
    fn rub_out(&mut self, fonts: &mut Fonts, motion: Motion) {
        if self.editor.selection() == Selection::None {
            self.motion(fonts, motion, true);
        }
        self.act(fonts, Action::Backspace);
    }

    /// The start or end of the row the caret is on, rather than of the whole
    /// paragraph it belongs to.
    ///
    /// `Motion::Home` reads as the one and is the other. Its body is
    /// `cursor.index = 0` on the *logical* line -- byte for byte what
    /// `ParagraphStart` does -- so on a soft-wrapped paragraph it leaves the
    /// row the reader is on. Measured on a long message: Home moved the caret
    /// four rows up the box, which reads as the text having jumped rather than
    /// the caret having gone home.
    ///
    /// Every other editor puts Home at the start of the row under the caret.
    /// Reaching the whole message is what Ctrl+Home and Ctrl+End are for, and
    /// those already do it.
    fn along_the_row(&mut self, fonts: &mut Fonts, end: bool, extend: bool) {
        let cursor = self.editor.cursor();
        let system = fonts.system_mut();
        let Some(mut at) = self
            .editor
            .with_buffer_mut(|buffer| buffer.layout_cursor(system, cursor))
        else {
            return;
        };
        // Past the last glyph is the end of the row: `LayoutCursor` falls back
        // to the row's own end when the index is not a glyph it holds.
        at.glyph = match end {
            true => usize::MAX,
            false => 0,
        };
        self.motion(fonts, Motion::LayoutCursor(at), extend);
    }

    fn motion(&mut self, fonts: &mut Fonts, motion: Motion, extend: bool) {
        if extend {
            if self.editor.selection() == Selection::None {
                self.editor
                    .set_selection(Selection::Normal(self.editor.cursor()));
            }
        } else {
            self.editor.set_selection(Selection::None);
        }
        self.act(fonts, Action::Motion(motion));
    }

    /// Empties it, as sending does.
    pub fn clear(&mut self, fonts: &mut Fonts) {
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_text("", &Attrs::new(), Shaping::Advanced, None);
        });
        self.editor.set_cursor(Cursor::new(0, 0));
        self.editor.set_selection(Selection::None);
        // Reshaped now, or the next height would still be the sent message's
        // and the box would stay tall with nothing in it.
        self.editor.shape_as_needed(fonts.system_mut(), false);
        self.touched = false;
        self.scroll = 0.0;
        self.forget();
    }

    /// Puts text in it, with the caret at the end.
    ///
    /// At the end rather than the start, because the reason to open a box that
    /// already has words in it is to change what they say, and the end is where
    /// somebody rereading their own sentence stops.
    pub fn fill(&mut self, text: &str, fonts: &mut Fonts) {
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_text(text, &Attrs::new(), Shaping::Advanced, None);
        });
        self.editor.shape_as_needed(fonts.system_mut(), false);
        let end = self.editor.with_buffer(|buffer| {
            let line = buffer.lines.len().saturating_sub(1);
            Cursor::new(line, buffer.lines[line].text().len())
        });
        self.editor.set_cursor(end);
        self.editor.set_selection(Selection::None);
        // A draft comes back with the caret at its end, so the window on it
        // has to be at the end too.
        self.scroll = 0.0;
        self.follow_caret();
        // Already said something, so an empty box reads as emptied on purpose
        // rather than never filled.
        self.touched = true;
        self.forget();
    }

    /// Drops the history, for a text that was replaced rather than edited.
    ///
    /// The changes are positions in the old text. Kept, an undo replayed them
    /// against a sent message's empty box or another conversation's draft,
    /// and the editor panicked on a place that was not in the text.
    fn forget(&mut self) {
        self.done.clear();
        self.undone.clear();
    }

    /// Draws the box, the text, the selection and the caret.
    pub fn draw(&self, into: &mut Canvas<'_>, within: Rect, focused: bool) {
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        let strip = self.strip(within);
        let outer = self.box_of(within);
        let inner = self.inner(within);

        // The strip a message box sits on, which is the foot of the panel and
        // its own surface. A field has none: the app's `header` carries no
        // background of its own, and filling one here draws a band across the
        // pane that stops short of the button beside it.
        if !self.plain {
            scene.fill(strip.x, strip.y, strip.width, strip.height, palette.ground);
        }
        // The border is one rectangle behind another, which is the only
        // outline this renderer draws -- and a focused box has to be visibly
        // different from an unfocused one.
        //
        // Behind rather than four bars along the edges: a bar has square ends,
        // so four of them around a rounded box leave the corners open.
        let edge: [u8; 4] = if focused {
            [palette.signal[0], palette.signal[1], palette.signal[2], 200]
        } else {
            palette.rule
        };
        // Flat, like any field: the border says where it is and which box has
        // the keyboard, and it stays put rather than floating over anything.
        Panel::flat(outer, BOX)
            .edge(edge)
            .fill(palette.surface)
            .draw(scene);

        if self.is_empty() {
            let said = self.hint(fonts, inner.width);
            let glyphs = painter.run(
                fonts,
                &said,
                inner.x,
                inner.y,
                matterless_paint::Run {
                    size: self.size(),
                    line_height: self.line(),
                    bold: false,
                    mono: false,
                    wrap: f32::MAX,
                    icon: false,
                    smooth: false,
                },
            );
            scene.glyphs(glyphs, palette.faint, palette.faint);
        }

        // Everything below is a window onto the text rather than the whole
        // of it: a box of eight lines holding twenty has lines above and
        // below, and nothing else says where the window ends.
        scene.clip_to(
            inner.x,
            inner.y,
            inner.width,
            self.lines() as f32 * self.line(),
        );

        // The selection goes down first, or it would cover the letters it is
        // meant to be behind.
        let scroll = self.scroll;
        for (x, y, width) in self.selection_marks(within) {
            scene.fill(
                x,
                y,
                width,
                self.line(),
                [palette.ink[0], palette.ink[1], palette.ink[2], 60],
            );
        }

        self.editor.with_buffer(|buffer| {
            let glyphs = matterless_paint::placed_glyphs(buffer, inner.x, inner.y - scroll);
            scene.glyphs(glyphs, palette.ink, palette.faint);
        });

        // A misspelled word gets the wavy line every editor draws under one,
        // at the foot of its line and in the colour for something wrong.
        let wrong = [palette.danger[0], palette.danger[1], palette.danger[2], 255];
        for (x, y, width) in self.spelling_marks(within) {
            squiggle(scene, x, y + self.line() - 4.0, width, wrong);
        }

        // Blinking while the window has the keyboard, so the reader can see
        // where what they type will go.
        if focused
            && crate::caret::shown(std::time::Instant::now())
            && let Some((x, y)) = self.caret(within)
        {
            scene.fill(
                x,
                y,
                1.5,
                self.line(),
                [palette.ink[0], palette.ink[1], palette.ink[2], 255],
            );
        }

        // Back to the box itself, which is what the caller clipped to and
        // what the marks below are drawn in.
        scene.clip_to(strip.x, strip.y, strip.width, strip.height);

        // A paperclip and a Send, for the readers who would rather press a
        // button than learn that Enter sends and a drop attaches. Nothing here
        // can be reached any other way than by the keyboard otherwise.
        //
        // Not on a field: there is nothing to attach to a query, and a Send
        // beside one says the wrong thing about what return does.
        if self.plain {
            return;
        }
        if self.tools_for == Tools::Writing {
            let attach = self.attach(within);
            let clip = painter.run(
                fonts,
                CLIP,
                attach.x + 5.0,
                attach.y + 2.0,
                // Larger than the words: a mark is a picture, and the font
                // rasterises one at about two thirds of the size asked for.
                Run::mark(16.0),
            );
            scene.glyphs(clip, palette.soft, palette.faint);
        }

        // The way out, beside the way on. Quiet, because it is the one of the
        // two that undoes something, and a way out drawn as loudly as the way
        // on is an invitation to press the wrong one.
        if let Some(cancel) = self.cancel(within) {
            scene.rounded(
                cancel.x,
                cancel.y,
                cancel.width,
                cancel.height,
                palette.raised,
                5.0,
            );
            let label = painter.run(
                fonts,
                "Cancel",
                cancel.x + 9.0,
                cancel.y + 4.0,
                Run::label(f32::MAX),
            );
            scene.glyphs(label, palette.soft, palette.faint);
        }

        // Lit only when there is something to send: a button that does nothing
        // is a button that has to be tried to find out.
        let send = self.send(within);
        let ready = !self.is_empty();
        scene.rounded(
            send.x,
            send.y,
            send.width,
            send.height,
            if ready {
                [palette.signal[0], palette.signal[1], palette.signal[2], 255]
            } else {
                palette.raised
            },
            5.0,
        );
        let label = painter.run(
            fonts,
            match self.tools_for {
                Tools::Writing => "Send",
                Tools::Editing => "Save",
            },
            send.x + 12.0,
            send.y + 4.0,
            Run::label(f32::MAX),
        );
        scene.glyphs(
            label,
            if ready {
                [palette.ground[0], palette.ground[1], palette.ground[2]]
            } else {
                palette.faint
            },
            palette.faint,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{Composer, Rect, Waiting};
    use matterless_layout::Fonts;
    /// The hint fits the box it is drawn in, at every width the box gets.
    ///
    /// Reported as the placeholder "not cropped properly at the new width".
    /// Measured at five: it does fit. The first measurement said it did not,
    /// because the probe asked at fifteen points where the box sets its
    /// words at fourteen -- so the style is taken from the box's own
    /// constants here rather than written out a second time.
    #[test]
    fn the_hint_fits_the_box_at_every_width() {
        let mut fonts = Fonts::new();
        let style = matterless_layout::Style {
            size: super::SIZE,
            line_height: super::LINE,
            bold: false,
            italic: false,
            mono: false,
        };
        for width in [900.0_f32, 620.0, 400.0, 300.0, 200.0] {
            let mut composer = Composer::new("composer");
            composer.lay_out(&mut fonts, width);
            let room = composer.inner(Rect::new(0.0, 0.0, width, 800.0)).width;
            let said = composer.hint(&mut fonts, room);
            let drawn = matterless_layout::extent_of(&mut fonts, &said, f32::MAX, style).width;
            assert!(
                drawn <= room,
                "at {width} the hint is {drawn:.1} wide in {room:.1} of room: {said:?}"
            );
        }
    }

    /// A box narrowed is a box re-wrapped, and as tall as that makes it.
    ///
    /// The other half of the same report: the box "does not scale properly
    /// when the window is resized or the thread pane opens". What that would
    /// look like is a box still shaped for the width it used to have, so it
    /// is compared against one built at the new width and nothing else.
    #[test]
    fn narrowing_the_box_reshapes_it_to_the_width_it_has_now() {
        let mut fonts = Fonts::new();
        let long = "the quick brown fox jumps over the lazy dog and keeps on going \
                    well past the end of any one line in this box";

        let mut narrowed = Composer::new("composer");
        narrowed.lay_out(&mut fonts, 900.0);
        narrowed.fill(long, &mut fonts);
        narrowed.lay_out(&mut fonts, 900.0);
        let wide_lines = narrowed.lines();
        narrowed.lay_out(&mut fonts, 400.0);

        let mut fresh = Composer::new("composer");
        fresh.lay_out(&mut fonts, 400.0);
        fresh.fill(long, &mut fonts);
        fresh.lay_out(&mut fonts, 400.0);

        assert!(
            narrowed.lines() > wide_lines,
            "narrowing did not re-wrap: {wide_lines} lines before and after"
        );
        assert_eq!(
            (narrowed.lines(), narrowed.height()),
            (fresh.lines(), fresh.height()),
            "a box narrowed is not the box it would have been built as"
        );
    }

    /// A file waiting by name alone, which is what a document is.
    fn named(name: &str) -> Waiting {
        Waiting {
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// A picture waiting, which is what is shown rather than named.
    fn pictured(name: &str, wide: f32, tall: f32) -> Waiting {
        Waiting {
            name: name.to_string(),
            picture: Some(format!("thumb/{name}")),
            shape: (wide, tall),
            on_its_way: false,
            refused: None,
        }
    }

    /// A file dropped a moment ago and not yet on the server.
    fn going_up(name: &str) -> Waiting {
        Waiting {
            name: name.to_string(),
            on_its_way: true,
            ..Default::default()
        }
    }

    /// A picture waiting is shown rather than named, at its own shape.
    ///
    /// Reported against the official client: the tray listed `image.png`,
    /// `image (1).png` and `image (2).png`, which is no way to tell three
    /// screenshots apart.
    #[test]
    fn a_waiting_picture_is_shown_at_its_own_shape() {
        let mut composer = Composer::new("composer");
        composer.waiting = vec![named("map.pdf")];
        let by_name = composer.height();
        composer.waiting = vec![pictured("holiday.png", 120.0, 60.0)];
        let shown = composer.height();
        assert!(
            shown > by_name,
            "{shown} leaves no more room for a picture than {by_name} does for a name"
        );

        let within = Rect::new(0.0, 0.0, 600.0, composer.height());
        let tile = composer.waiting_at(within, 0).expect("a tile");
        // Against the picture's own part of the tile: the name under it is
        // the tray's, not the picture's, and measuring the shape against the
        // whole tile would squash every preview by a line.
        let shown = tile.height - super::TILE_NAME;
        assert!(
            (tile.width / shown - 2.0).abs() < 0.1,
            "{tile:?} is not the shape the server gave it"
        );
        // And it asks for exactly the rendition the conversation would.
        assert_eq!(
            composer.wants(),
            vec![("thumb/holiday.png".to_string(), 120, 60)]
        );
    }

    /// Pictures and names in one tray still make one row, inside the box.
    #[test]
    fn a_mixed_tray_stays_on_one_shelf() {
        let mut composer = Composer::new("composer");
        composer.waiting = vec![
            pictured("a.png", 100.0, 100.0),
            named("b.pdf"),
            pictured("tall.png", 40.0, 120.0),
        ];
        let within = Rect::new(0.0, 0.0, 600.0, composer.height());
        let shelf = composer.shelf(within);
        let tray = composer.tray(within);
        assert_eq!(tray.len(), 3);
        for (at, tile) in tray.iter().enumerate() {
            assert!(
                tile.right() <= shelf.right() + 0.5,
                "{at} at {tile:?} runs past {shelf:?}"
            );
            assert!(tile.y >= shelf.y && tile.bottom() <= shelf.bottom() + 0.5);
        }
        assert!(
            tray.windows(2)
                .all(|pair| (pair[0].y - pair[1].y).abs() < 0.01),
            "the tray is two rows deep"
        );
    }

    /// And the tile really carries the picture, in the box the tray gave it.
    ///
    /// A gesture cannot be driven from here -- nothing can be dropped or
    /// pasted into this window from a test -- so the scene is built and the
    /// pieces read back. What this catches is the pair that has to agree: the
    /// key the atlas is asked for, and the rect it is drawn in.
    #[test]
    fn the_tile_draws_the_picture_the_tray_asked_for() {
        use matterless_paint::{Painter, Palette, Piece, Scene};

        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        composer.waiting = vec![pictured("holiday.png", 120.0, 60.0), named("map.pdf")];
        let within = Rect::new(0.0, 0.0, 600.0, composer.height());
        let tile = composer.waiting_at(within, 0).expect("a tile");

        let mut scene = Scene::default();
        let mut painter = Painter::new();
        let palette = Palette::default();
        composer.draw_over(
            &mut matterless_widgets::Canvas {
                scene: &mut scene,
                painter: &mut painter,
                fonts: &mut fonts,
                palette: &palette,
            },
            &matterless_ui::input::Input::default(),
            within,
        );

        let drawn: Vec<(String, f32, f32, f32, f32)> = scene
            .layers
            .iter()
            .flat_map(|layer| layer.pieces.iter())
            .filter_map(|piece| match piece {
                Piece::Image {
                    key,
                    x,
                    y,
                    width,
                    height,
                    ..
                } => Some((key.clone(), *x, *y, *width, *height)),
                _ => None,
            })
            .collect();
        assert_eq!(
            drawn,
            vec![(
                "thumb/holiday.png".to_string(),
                tile.x,
                tile.y,
                tile.width,
                tile.height - super::TILE_NAME
            )],
            "the picture is drawn somewhere other than its own tile"
        );
        // And the name is under it rather than over it, which is the whole
        // reason the tile is deeper than the picture.
        // The positive claim, rather than "nothing above it": the box draws
        // its own words too, and a minimum over every glyph answers about
        // whichever of them sits highest.
        let under = scene
            .layers
            .iter()
            .flat_map(|layer| layer.pieces.iter())
            .filter_map(|piece| match piece {
                Piece::Text { glyphs, .. } => Some(glyphs),
                _ => None,
            })
            .flatten()
            .any(|glyph| {
                let (gx, gy) = (glyph.x as f32, glyph.y as f32);
                gx >= tile.x
                    && gx <= tile.right()
                    && gy >= tile.y + tile.height - super::TILE_NAME - 1.0
                    && gy <= tile.bottom() + 1.0
            });
        assert!(under, "the tile has no name under its picture");
    }

    /// A file still going up already has its tile, at the size it will keep.
    ///
    /// Reported 2026-09-23: dropping a picture showed nothing for several
    /// seconds -- the upload, and then a round trip for its thumbnail -- so a
    /// drop looked like it had missed. The tile is the feedback, and it has
    /// to be the same tile afterwards: a row that changed height when the
    /// answer came back would move the whole box under the reader.
    #[test]
    fn a_file_on_its_way_already_has_its_tile() {
        let mut composer = Composer::new("composer");
        composer.waiting = vec![going_up("holiday.png")];
        let while_waiting = composer.height();
        let within = Rect::new(0.0, 0.0, 600.0, while_waiting);
        let tile = composer
            .waiting_at(within, 0)
            .expect("a tile while it goes up");

        // The same file, once the server has answered.
        composer.waiting = vec![pictured("holiday.png", 120.0, 60.0)];
        assert_eq!(
            composer.height(),
            while_waiting,
            "the box changed height when the upload finished"
        );
        let landed = composer.waiting_at(within, 0).expect("a tile");
        assert_eq!(
            (tile.y, tile.height),
            (landed.y, landed.height),
            "the tile moved when its picture arrived"
        );
    }

    /// The spinner turns, and only while something is going up.
    ///
    /// What it guards is the pair that makes an animation visible at all: the
    /// picture has to change with the phase, and the window has to be woken
    /// to draw it. This half is the picture -- that the same tile, drawn at
    /// two phases, is not the same set of pieces.
    #[test]
    fn the_spinner_turns_while_a_file_goes_up() {
        use matterless_paint::{Painter, Palette, Piece, Scene};

        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        composer.waiting = vec![going_up("holiday.png")];
        let within = Rect::new(0.0, 0.0, 600.0, composer.height());

        let drawn = |composer: &Composer, fonts: &mut Fonts| -> Vec<u8> {
            let mut scene = Scene::default();
            let mut painter = Painter::new();
            let palette = Palette::default();
            composer.draw_over(
                &mut matterless_widgets::Canvas {
                    scene: &mut scene,
                    painter: &mut painter,
                    fonts,
                    palette: &palette,
                },
                &matterless_ui::input::Input::default(),
                within,
            );
            // The alphas of the round fills, in order: the spinner is the
            // only thing here whose brightness changes.
            scene
                .layers
                .iter()
                .flat_map(|layer| layer.pieces.iter())
                .filter_map(|piece| match piece {
                    Piece::Fill { colour, radius, .. } if *radius > 2.0 && *radius < 3.0 => {
                        Some(colour[3])
                    }
                    _ => None,
                })
                .collect()
        };

        composer.spinning = 0.0;
        let head = drawn(&composer, &mut fonts);
        assert_eq!(head.len(), 8, "eight spokes, as the mark has");
        composer.spinning = 0.5;
        let half = drawn(&composer, &mut fonts);
        assert_ne!(head, half, "the spinner is the same at every phase");
        // Back where it started: a turn is a turn.
        composer.spinning = 1.0;
        assert_eq!(drawn(&composer, &mut fonts), head);

        // And nothing turns once the picture has arrived.
        composer.waiting = vec![pictured("holiday.png", 120.0, 60.0)];
        assert!(
            drawn(&composer, &mut fonts).is_empty(),
            "a picture that has landed is still drawing a spinner"
        );
    }

    /// A picture the atlas cannot draw yet keeps its spinner.
    ///
    /// The gap reported 2026-09-23 with four files at once: the upload
    /// answers, so the tile is no longer "on its way", and its thumbnail is
    /// another round trip behind that -- leaving a dark square with no
    /// spinner and no picture. Whether to spin is `on_its_way`, which the
    /// window keeps true until the atlas holds the key; it is not "has a
    /// picture been chosen", which is true the moment the upload lands.
    #[test]
    fn a_tile_whose_picture_has_not_arrived_still_spins() {
        use matterless_paint::{Painter, Palette, Piece, Scene};

        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        // What the window hands over between the two: the rendition is known
        // and the bytes are not here.
        composer.waiting = vec![Waiting {
            on_its_way: true,
            ..pictured("holiday.png", 120.0, 60.0)
        }];
        let within = Rect::new(0.0, 0.0, 600.0, composer.height());

        let mut scene = Scene::default();
        let mut painter = Painter::new();
        let palette = Palette::default();
        composer.draw_over(
            &mut matterless_widgets::Canvas {
                scene: &mut scene,
                painter: &mut painter,
                fonts: &mut fonts,
                palette: &palette,
            },
            &matterless_ui::input::Input::default(),
            within,
        );
        let spokes = scene
            .layers
            .iter()
            .flat_map(|layer| layer.pieces.iter())
            .filter(|piece| {
                matches!(piece, Piece::Fill { radius, .. } if *radius > 2.0 && *radius < 3.0)
            })
            .count();
        assert_eq!(spokes, 8, "a tile with nothing to draw is not saying so");
    }

    /// Reported 2026-11-26: a 165 MB deck showed its tile for a few frames
    /// and was gone, with nothing to say it had been refused. A file that did
    /// not go up keeps its tile, says why in place of the spinner, and can
    /// still be taken off.
    #[test]
    fn a_file_that_did_not_go_up_says_so_on_its_tile() {
        use matterless_paint::{Painter, Palette, Piece, Scene};

        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        composer.waiting = vec![Waiting {
            refused: Some("Too large for the server".to_string()),
            ..named("FromVoxelsToPixels.pptx")
        }];
        let within = Rect::new(0.0, 0.0, 600.0, composer.height());
        let mut scene = Scene::default();
        let mut painter = Painter::new();
        let palette = Palette::default();
        composer.draw_over(
            &mut matterless_widgets::Canvas {
                scene: &mut scene,
                painter: &mut painter,
                fonts: &mut fonts,
                palette: &palette,
            },
            &matterless_ui::input::Input::default(),
            within,
        );
        let pieces: Vec<&Piece> = scene
            .layers
            .iter()
            .flat_map(|layer| layer.pieces.iter())
            .collect();
        let spokes = pieces
            .iter()
            .filter(|piece| {
                matches!(piece, Piece::Fill { radius, .. } if *radius > 2.0 && *radius < 3.0)
            })
            .count();
        assert_eq!(spokes, 0, "a refused file is not on its way");
        assert!(
            pieces
                .iter()
                .any(|piece| matches!(piece, Piece::Text { ink, .. } if *ink == palette.danger)),
            "the reason is not on the tile"
        );
        assert!(composer.waiting[0].tiled(), "the tile went away");
    }

    /// Marking up wraps what is chosen, and opens the marks when nothing is.
    #[test]
    fn a_mark_wraps_the_selection_or_opens_for_typing() {
        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");

        // Nothing selected: the marks go in and the caret lands between them,
        // so what is typed next is inside them.
        composer.mark_up(super::Format::Bold, &mut fonts);
        assert_eq!(composer.text(), "****");
        for character in "loud".chars() {
            composer.act(&mut fonts, super::Action::Insert(character));
        }
        assert_eq!(composer.text(), "**loud**");

        // And one step of undo takes the whole marking-up back, not a third
        // of it: the change is opened around the operation, not per action.
        let mut fresh = Composer::new("composer");
        fresh.fill("already written", &mut fonts);
        fresh.mark_up(super::Format::Quote, &mut fonts);
        assert_eq!(fresh.text(), "> already written");
    }

    /// A link puts the chosen words in brackets and leaves `url` chosen for
    /// the address; a chosen address goes the other way round.
    #[test]
    fn a_link_wraps_the_words_and_waits_for_the_address() {
        use cosmic_text::{Cursor, Edit, Selection};
        let mut fonts = Fonts::new();
        let type_in = |composer: &mut Composer, fonts: &mut Fonts, said: &str| {
            for character in said.chars() {
                composer.act(fonts, super::Action::Insert(character));
            }
        };
        let choose_all = |composer: &mut Composer| {
            composer
                .editor
                .set_selection(Selection::Normal(Cursor::new(0, 0)));
        };

        let mut empty = Composer::new("composer");
        empty.mark_up(super::Format::Link, &mut fonts);
        type_in(&mut empty, &mut fonts, "see");
        assert_eq!(empty.text(), "[see](url)", "the words first");

        let mut words = Composer::new("composer");
        words.fill("see", &mut fonts);
        choose_all(&mut words);
        words.mark_up(super::Format::Link, &mut fonts);
        type_in(&mut words, &mut fonts, "https://x.y");
        assert_eq!(words.text(), "[see](https://x.y)", "typed over url");

        let mut address = Composer::new("composer");
        address.fill("https://x.y", &mut fonts);
        choose_all(&mut address);
        address.mark_up(super::Format::Link, &mut fonts);
        type_in(&mut address, &mut fonts, "see");
        assert_eq!(
            address.text(),
            "[see](https://x.y)",
            "an address is the target"
        );
    }

    /// The row is not there at all when the strip cannot hold it.
    ///
    /// The rule the header's search field follows: a row of buttons squeezed
    /// into half a column is worse than one that is absent, and the chords go
    /// on working either way.
    #[test]
    fn the_marks_step_aside_in_a_narrow_box() {
        let composer = Composer::new("composer");
        let wide = Rect::new(0.0, 0.0, 700.0, composer.height());
        assert_eq!(
            composer.marks(wide).len(),
            super::Format::EVERY.len(),
            "a full-width box has room for all of them"
        );
        let narrow = Rect::new(0.0, 0.0, 240.0, composer.height());
        assert!(
            composer.marks(narrow).is_empty(),
            "the marks are being squeezed into a box that cannot hold them"
        );
        // And none of them ever reaches the button that sends.
        for (_, rect) in composer.marks(wide) {
            assert!(
                rect.right() <= composer.send(wide).x,
                "{rect:?} runs into Send at {:?}",
                composer.send(wide)
            );
        }
    }

    /// A numbered list counts, and a second press takes the mark off again.
    ///
    /// Reported 2026-09-23 with a screenshot of two lines both saying `1.`:
    /// the button put a fixed `1. ` in front of whatever line the caret was
    /// on and never looked at the line above it.
    #[test]
    fn a_numbered_list_counts_up() {
        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        composer.fill("first\nsecond\nthird", &mut fonts);

        // On each line in turn, as a reader pressing the button would.
        for line in 0..3 {
            composer.put_caret_on_line_for_test(line, &mut fonts);
            composer.mark_up(super::Format::Numbers, &mut fonts);
        }
        assert_eq!(composer.text(), "1. first\n2. second\n3. third");

        // Pressing it again on the last line takes that mark off rather than
        // laying a second one over it.
        composer.put_caret_on_line_for_test(2, &mut fonts);
        composer.mark_up(super::Format::Numbers, &mut fonts);
        assert_eq!(composer.text(), "1. first\n2. second\nthird");
    }

    /// Ten is two digits, and taking it off again has to know that.
    #[test]
    fn a_two_digit_marker_comes_off_whole() {
        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        composer.fill("9. ninth\ntenth", &mut fonts);
        composer.put_caret_on_line_for_test(1, &mut fonts);
        composer.mark_up(super::Format::Numbers, &mut fonts);
        assert_eq!(composer.text(), "9. ninth\n10. tenth");

        composer.put_caret_on_line_for_test(1, &mut fonts);
        composer.mark_up(super::Format::Numbers, &mut fonts);
        assert_eq!(
            composer.text(),
            "9. ninth\ntenth",
            "the marker came off by the wrong number of characters"
        );
    }

    /// A new line inside a list carries the list on, and a second one leaves.
    ///
    /// What every text editor does, asked for 2026-09-23. The exit is the
    /// half that matters: without it a list can only be left by rubbing the
    /// marker out by hand, which is why editors all do this.
    #[test]
    fn a_new_line_carries_the_list_on_and_a_second_one_leaves_it() {
        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        composer.fill("- one", &mut fonts);
        composer.new_line(&mut fonts);
        assert_eq!(composer.text(), "- one\n- ");

        // Nothing typed into that item: the reader is done with the list.
        composer.new_line(&mut fonts);
        assert_eq!(composer.text(), "- one\n");

        // Numbers count as they go.
        let mut counting = Composer::new("composer");
        counting.fill("1. one", &mut fonts);
        counting.new_line(&mut fonts);
        for character in "two".chars() {
            counting.act(&mut fonts, super::Action::Insert(character));
        }
        counting.new_line(&mut fonts);
        assert_eq!(counting.text(), "1. one\n2. two\n3. ");

        // And a quoted line carries on the same way.
        let mut quoted = Composer::new("composer");
        quoted.fill("> said", &mut fonts);
        quoted.new_line(&mut fonts);
        assert_eq!(quoted.text(), "> said\n> ");
    }

    /// A list nests, and a nested ordered list counts on its own.
    #[test]
    fn a_list_nests_and_the_nested_one_counts_from_itself() {
        let mut fonts = Fonts::new();
        let mut composer = Composer::new("composer");
        composer.fill("1. one", &mut fonts);
        composer.new_line(&mut fonts);
        assert_eq!(composer.text(), "1. one\n2. ");

        // Tab takes the new item in, and it becomes the first of its own list
        // rather than the second of the one above.
        assert!(composer.nesting(false, &mut fonts));
        assert_eq!(composer.text(), "1. one\n  1. ");

        // A new line at that depth stays at that depth and counts there.
        for character in "under".chars() {
            composer.act(&mut fonts, super::Action::Insert(character));
        }
        composer.new_line(&mut fonts);
        assert_eq!(composer.text(), "1. one\n  1. under\n  2. ");

        // Shift+Tab brings it back out, where it rejoins the outer count.
        assert!(composer.nesting(true, &mut fonts));
        assert_eq!(composer.text(), "1. one\n  1. under\n2. ");
        // And there is nowhere further out to go.
        assert!(!composer.nesting(true, &mut fonts));
    }

    /// A waiting attachment gives itself room, and gives it back.
    ///
    /// The box is measured before it is laid out, so a shelf that took no
    /// height would draw its names over the tools underneath.
    #[test]
    fn what_is_waiting_makes_the_box_taller() {
        let mut composer = Composer::new("composer");
        let empty = composer.height();
        composer.waiting = vec![named("holiday.png")];
        let carrying = composer.height();
        assert!(
            carrying > empty,
            "{carrying} is no taller than {empty} with a file waiting"
        );

        composer.waiting.push(named("map.pdf"));
        assert_eq!(
            composer.height(),
            carrying,
            "a second file asked for a second row"
        );

        composer.waiting.clear();
        assert_eq!(composer.height(), empty, "the room was not given back");
    }

    /// Every chip sits on the shelf, side by side, however many there are.
    ///
    /// The one that matters is the crowded case: ten files share the width
    /// rather than the tenth being drawn off the end of the box, where the
    /// reader can neither read it nor take it off again.
    #[test]
    fn the_chips_stay_on_their_shelf() {
        let mut composer = Composer::new("composer");
        let within = Rect::new(0.0, 0.0, 600.0, composer.height());
        for count in [1_usize, 3, 10] {
            composer.waiting = (0..count).map(|at| named(&format!("{at}.png"))).collect();
            let within = Rect::new(within.x, within.y, within.width, composer.height());
            let shelf = composer.shelf(within);
            assert!(
                shelf.y >= composer.over(within).bottom(),
                "the shelf of {count} sits over the words"
            );
            assert!(
                shelf.bottom() <= composer.tools(within).y + 0.01,
                "the shelf of {count} sits over the tools"
            );
            let mut edge = shelf.x;
            for at in 0..count {
                let chip = composer.waiting_at(within, at).expect("a chip to draw");
                assert!(
                    chip.x >= edge,
                    "chip {at} of {count} overlaps the one before"
                );
                assert!(
                    chip.x + chip.width <= shelf.x + shelf.width + 0.01,
                    "chip {at} of {count} runs off the shelf"
                );
                assert!(
                    chip.y >= shelf.y && chip.y + chip.height <= shelf.y + shelf.height + 0.01,
                    "chip {at} of {count} sits off the shelf's row"
                );
                edge = chip.x + chip.width;
            }
            assert!(
                composer.waiting_at(within, count).is_none(),
                "a chip was offered past the last one"
            );
        }
    }

    /// The hint is cut to the box, with an ellipsis where it was cut.
    ///
    /// Drawn at its full width and left to the clip, it ended mid-letter: open
    /// a thread and the message box narrows, and the hint read "Shift+Enter
    /// for a ne" -- which does not read as a hint too long for its box, it
    /// reads as a hint that is wrong.
    #[test]
    fn a_hint_too_long_for_its_box_says_so_rather_than_stopping() {
        let mut fonts = Fonts::new();
        let composer = Composer::new("composer");
        let wide = composer.hint(&mut fonts, 400.0);
        assert!(
            wide.ends_with("new line)"),
            "{wide:?} was cut at a width with room"
        );

        let narrow = composer.hint(&mut fonts, 60.0);
        assert!(narrow.len() < wide.len(), "{narrow:?} was not cut");
        assert!(
            narrow.ends_with('\u{2026}'),
            "{narrow:?} does not say it was cut"
        );
    }

    /// No room at all is not the same as a box with nothing in it.
    #[test]
    fn a_box_with_no_room_says_nothing_rather_than_guessing() {
        let mut fonts = Fonts::new();
        let composer = Composer::new("composer");
        assert_eq!(composer.hint(&mut fonts, 0.0), "");
    }
}
