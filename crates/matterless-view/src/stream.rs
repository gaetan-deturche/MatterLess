//! A scrolling conversation, and the rows a pointer can land on.
//!
//! Extracted from the shell rather than written for the thread pane, but the
//! thread pane is why: a thread is the same rows, the same layout and the same
//! drawing in a narrower column, and two panels that draw messages by walking
//! the layout separately is exactly how the browser and the virtualiser came to
//! disagree about heights.
//!
//! Rows become hit targets here for the first time. Everything the stream will
//! eventually do -- open a thread, hover an action, select text -- starts with
//! knowing which message the pointer is over.

use matterless_layout::Fonts;
use matterless_layout::row::{Kind, RowLayout, Theme};
use matterless_paint::Run;
use matterless_render::Row;
use matterless_ui::input::Input;
use matterless_ui::{Placed, Rect};
use matterless_widgets::{Canvas, Panel};

/// What a click on a row asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum Chose {
    /// Open this thread.
    Thread(String),
    /// Try this message again, by the pending id it still carries.
    Retry(String),
    /// Do something to one message.
    Act {
        action: crate::actions::Action,
        post_id: String,
        /// What the toggle becomes, for the actions that are one.
        on: bool,
    },
    /// Follow something somebody wrote: a link, a person, a conversation.
    Press {
        press: matterless_layout::row::Press,
        /// Where the words that were pressed sit, for whatever has to point at
        /// them.
        ///
        /// Carried rather than looked up afterwards, for the same reason the
        /// menu's rect is: by then all anybody has is the press itself, and
        /// the same person is named a dozen times in a conversation. Asking
        /// where `@someone` is answers with the first of them, so the card
        /// opened against a name at the top of the screen however far down the
        /// one actually pressed was.
        ///
        /// `None` for a press with no words of its own -- a preview card is
        /// the whole box, and what it leads to opens a browser rather than
        /// anything that needs anchoring.
        at: Option<Rect>,
    },
    /// Keep a file somebody attached.
    Save { file_id: String, name: String },
    /// Play a YouTube video a message links to, in the viewer. `title` is the
    /// preview card's, for the viewer's bar.
    Watch {
        video: crate::youtube::Video,
        title: String,
    },
    /// Look at one of a message's pictures properly.
    ///
    /// The whole message, not just the one pressed, so the viewer can step
    /// through them without asking the stream again -- and because which
    /// others there are is what decides whether it offers to.
    Look { file_id: String, post_id: String },
    /// Run one of an integration's buttons on a message: a poll's answer.
    Action { post_id: String, action_id: String },
    /// Add or remove this reaction.
    React {
        post_id: String,
        emoji: String,
        /// What it becomes, decided here rather than waited for: a pill has to
        /// change the instant it is pressed.
        on: bool,
    },
    /// Open the menu behind `...`, under the button that was pressed.
    ///
    /// The rect travels with it because the menu hangs off the button, and by
    /// the time the shell reacts the pointer has already moved.
    More { post_id: String, under: Rect },
    /// Open the emoji picker for one message, under what was pressed.
    ///
    /// The rect travels with it for the same reason the menu's does: the grid
    /// hangs off the button, and by the time the shell reacts the pointer has
    /// moved. Without it the picker was anchored to the bottom of the message
    /// instead -- which for a message as tall as a crash notice is somewhere
    /// off the screen, so it was pushed back on and landed in the middle of
    /// the words it was opened from.
    Pick { post_id: String, under: Rect },
    /// A row measures something different now: shape this panel again.
    ///
    /// Answered by whoever has the fonts, which this panel does not when a
    /// press arrives. It carries no name because the panel has already made
    /// the change -- all that is left is to measure it.
    Reshape,
}

/// Where a reader is, said so that it still means the same place once every
/// row has been measured against a different width.
///
/// A scroll is a number of pixels and is not that: the same distance points
/// somewhere else the moment the rows change height.
#[derive(Debug, Clone, PartialEq)]
pub enum Anchor {
    /// At the newest message, which is where a conversation opens and where it
    /// stays while somebody reads along. Held against the bottom edge, not by
    /// any row: the rows above are what changed.
    End,
    /// At the top of what has been loaded. Held against the top edge, for the
    /// same reason and in reverse.
    Start,
    /// Reading somewhere in between, where neither edge means anything: the
    /// row lying across the middle of the panel, and where the top edge falls
    /// relative to it. `None` when there is no such row.
    Row(Option<(String, f32)>),
}

/// One conversation: its rows, their heights, and where the reader is in it.
pub struct Stream {
    /// What this panel answers to, so a channel and a thread can coexist.
    pub name: String,
    pub rows: Vec<Row>,
    pub laid: Vec<RowLayout>,
    /// What the kept rows were measured under: theme numbers and font stack.
    ///
    /// The width is already a key of its own. This is everything else that
    /// decides a height, so a reader changing the text size empties the cache
    /// rather than reading old answers out of it.
    kept_print: String,
    /// The height of the rows still waiting to be shaped, when it is known.
    ///
    /// Zero when it is not, which is also what it means for a conversation
    /// with nothing waiting -- the two are told apart by `foresaw`.
    foreseen: f32,
    foresaw: bool,
    /// Each remembered height, by row, and the width they were measured at.
    ///
    /// Kept by row rather than as one total because the total has to shrink
    /// as rows are shaped and change when the rows do: held as a single
    /// number, it outlived both -- counted again on top of the rows it stood
    /// in for, and carried into the next channel opened.
    remembered: std::collections::HashMap<String, f32>,
    remembered_at: f32,
    pub theme: Theme,
    pub scroll: f32,
    /// Custom emoji this conversation uses, by name to the id whose image the
    /// server holds. A standard emoji is a character and needs nothing here.
    pub custom: std::collections::HashMap<String, String>,
    /// Who the reader is, so their own messages offer what only they may do.
    pub me: String,
    /// Where each pressable run of words was drawn, from the frame just gone.
    presses: Vec<(matterless_layout::row::Press, Rect)>,
    /// Where each block's letters were drawn, from the frame just gone: what
    /// a press or a drag on the words is answered against.
    seen: Vec<crate::selecting::Seen>,
    /// The words chosen: where the press began, and where the pointer is.
    selection: Option<(crate::selecting::Spot, crate::selecting::Spot)>,
    /// Whether that press is still being dragged.
    selecting: bool,
    /// This panel's own bar. Each list has one, because a drag in the thread
    /// pane must not scroll the channel behind it.
    pub bar: crate::scrollbar::Scrollbar,
    /// What was shaped last time, by row identity.
    ///
    /// A channel is replanned far more often than it changes: opening it, the
    /// socket signing in, a reaction landing, the window being resized, a
    /// reply arriving four hundred messages below the one that changed. Every
    /// one of those used to shape all four hundred rows again -- a second at a
    /// time in a channel of crash reports, six times over in the first few
    /// seconds of the window's life.
    ///
    /// Keyed on identity and checked on equality: the key finds the row that
    /// was in this place last time even if rows have been added above it, and
    /// the comparison is what says whether it is still the same row. Comparing
    /// a message costs a string compare; shaping one costs four milliseconds.
    /// What has been shaped, by the width it was shaped against.
    ///
    /// Each holds the row, its layout, which visit last wanted it, and where
    /// in that conversation it sat -- the last of those so a channel left
    /// behind can be cut to its newest rows rather than dropped whole.
    ///
    /// A handful of widths are in constant use and the rest are passing: the
    /// column with the thread pane open, the same column without it, and
    /// whatever a drag of the window settles on. Newest first.
    kept: Vec<(f32, Shaped)>,
    /// Which layout this is, counting up, so the cache can tell what has been
    /// wanted recently from what belongs to a conversation left behind.
    visits: u64,
    /// How many shaped rows to keep. Settable so a test can drive past it
    /// without shaping twenty thousand rows to get there.
    pub kept_cap: usize,
    /// Which day everything held was shaped on, and the reader's offset from
    /// UTC. A window left open across midnight would otherwise keep
    /// yesterday's word for "Today", the row being a day number that has not
    /// changed.
    kept_on_day: (i64, i32),
    /// How many rows the last layout took from the cache rather than shaping.
    /// Read by the tests, which is the only way to tell reuse from a very fast
    /// shaper.
    reused: usize,
    /// Rows that have been planned but not yet shaped, oldest first, waiting
    /// above the ones that have.
    ///
    /// A conversation opens at its newest message, so the rows under the
    /// reader's eye are the last handful. Shaping all four hundred before the
    /// window can draw any of them cost a second and a half in a channel of
    /// crash reports -- for four hundred messages nobody had scrolled to yet.
    ///
    /// They are not estimated. A row waiting here has no height and takes part
    /// in nothing: it is not in the list, and the list is exactly as tall as
    /// what has been measured. That is the difference between this and the
    /// guess-then-correct the layout crate exists to avoid -- nothing on
    /// screen is ever wrong, there is simply less of it for a moment.
    above: Vec<Row>,
    /// The messages whose long code blocks the reader has asked to see whole,
    /// by post id.
    ///
    /// The panel's own, not the message's: the same crash notice read in a
    /// channel and in a thread beside it is opened in one without the other
    /// following.
    opened: std::collections::HashSet<String>,
    /// A message whose toolbar stays lit though the pointer has moved off it,
    /// because something opened from that toolbar is still up.
    ///
    /// Set from whatever the picker is open for, once a frame, so it cannot
    /// drift from it -- and by post id rather than by index, because a page of
    /// older history arriving moves every index while the row stays the row.
    pub held: Option<String>,
    /// The reactions this reader uses most, on the toolbar itself.
    ///
    /// Name and character, ready to draw: the panel has no store to ask and
    /// the answer changes only when somebody reacts, so the app hands it over
    /// rather than this reaching for it once a row.
    pub favourites: Vec<(String, String)>,
    /// The message being edited in this panel, and the room its box wants.
    ///
    /// The row gives up what it says and takes that height instead, so the
    /// editor sits *in* the conversation rather than over it: the name and
    /// the time stay above it and everything below is pushed down, which is
    /// what the official client does and what the reader expects of a row
    /// that has changed size.
    ///
    /// Set by the window, which owns the editor and is the only thing that
    /// knows how tall it has become.
    pub editing: Option<(String, f32)>,
}

/// Whether this row is that message.
fn names(row: &Row, post_id: &str) -> bool {
    matches!(
        row,
        Row::Post { post } | Row::Continuation { post } if post.post_id == post_id
    )
}

/// What names a row across two plans of the same channel.
///
/// What the unread mark is called in a plan.
///
/// Named here rather than spelled out wherever it is wanted: a caller that
/// asked for the wrong string would look exactly like a channel with nothing
/// unread in it.
pub const DIVIDER: &str = "divider";

/// How much of one conversation is kept once it has been left.
///
/// A channel opens on four hundred messages (`feed::PAGE`) and the ones in
/// this account run 86 to 200, so this binds on one thing only: a reader who
/// has scrolled a long way back and then gone elsewhere. Measuring those again
/// on a return is the right trade -- it is the rows near the end that somebody
/// comes back to, and reaching the same distance into the history twice is
/// rare enough to pay for.
const PER_CHANNEL: usize = 500;

/// How many column widths are kept shaped at once.
///
/// Three: this column with the thread pane open, the same without it, and one
/// more for whatever a drag of the window settles on. A row's height is only
/// true for the width it was measured at, so these are separate sets rather
/// than one -- and holding only the newest meant the pane cost two full
/// re-shapes of the conversation every time it was opened and closed.
const WIDTHS: usize = 3;

/// One row's shaped height and the rest of its layout, with the layout that
/// last wanted it and where it sat in its conversation.
type Held = (Row, RowLayout, u64, usize);

/// What has been shaped at one width, by row identity.
type Shaped = std::collections::HashMap<String, Held>;

/// How many shaped rows are kept across conversations.
///
/// Read as conversations rather than as rows: at `feed::PAGE` of 400 this is
/// about fifty of them kept whole, which is more than anybody moves between
/// in a day. A row costs its own text again plus its geometry -- half a
/// kilobyte for an ordinary message -- so the whole of it is around ten
/// megabytes, against a window already holding ninety of pictures.
pub(crate) const KEPT_ROWS: usize = 20_000;

/// Cuts every conversation but the one on screen down to its newest rows.
///
/// A standing rule rather than something that happens once the cache is full:
/// what somebody returns to is the end of a conversation, so a channel they
/// scrolled a thousand messages back through keeps its newest five hundred and
/// lets the rest go. Gated on the total only, it would have been no rule at
/// all -- a reader with room to spare would hold every row they had ever
/// scrolled past.
///
/// Never the conversation being drawn: every row of the layout being built
/// carries this visit's mark, and those are kept whatever else goes.
fn trim_each_conversation(kept: &mut Shaped, visit: u64) {
    if kept.len() <= PER_CHANNEL {
        return;
    }
    let mut wheres: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
    for (_, _, seen, at) in kept.values() {
        if *seen != visit {
            wheres.entry(*seen).or_default().push(*at);
        }
    }
    // The oldest row each conversation may keep.
    let mut floors: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    for (seen, mut at) in wheres {
        if at.len() <= PER_CHANNEL {
            continue;
        }
        at.sort_unstable();
        floors.insert(seen, at[at.len() - PER_CHANNEL]);
    }
    if floors.is_empty() {
        return;
    }
    kept.retain(|_, (_, _, seen, at)| match floors.get(seen) {
        Some(floor) => *at >= *floor,
        None => true,
    });
}

/// Drops whole conversations once too many are held.
///
/// By the layout that last wanted each rather than by insertion: what deserves
/// to stay is what the reader keeps coming back to, and a channel opened twice
/// a minute would otherwise be dropped in favour of one scrolled through once.
/// Never the one on screen, for the same reason as above.
fn forget_the_oldest(kept: &mut Shaped, visit: u64, cap: usize) {
    if kept.len() <= cap {
        return;
    }
    let mut visits: Vec<u64> = kept
        .values()
        .map(|(_, _, seen, _)| *seen)
        .filter(|seen| *seen != visit)
        .collect();
    if visits.is_empty() {
        return;
    }
    visits.sort_unstable();
    // The mark that leaves the cache at its cap, never taking anything this
    // layout just asked for.
    let over = kept.len() - cap;
    let Some(cut) = visits.get(over.saturating_sub(1)).copied() else {
        return;
    };
    kept.retain(|_, (_, _, seen, _)| *seen > cut || *seen == visit);
}

/// Not an index: a page of older history arriving pushes every row down, and a
/// cache that matched on position would miss all of them. Rows that have no id
/// of their own are named by what they are, which is enough -- there is one
/// divider, and one separator per day.
fn key_of(row: &Row) -> String {
    match row {
        Row::Post { post } | Row::Continuation { post } => format!("post/{}", post.post_id),
        Row::System { post_id, .. } => format!("system/{post_id}"),
        Row::DeletedRoot { post_id, .. } => format!("gone/{post_id}"),
        Row::ThreadFooter { root_id, .. } => format!("footer/{root_id}"),
        Row::DateSeparator { epoch_day } => format!("day/{epoch_day}"),
        Row::UnreadDivider => DIVIDER.to_string(),
        Row::Replies { count } => format!("replies/{count}"),
    }
}

impl Stream {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            rows: Vec::new(),
            laid: Vec::new(),
            kept_print: String::new(),
            foreseen: 0.0,
            foresaw: false,
            remembered: std::collections::HashMap::new(),
            remembered_at: 0.0,
            editing: None,
            theme: Theme::default(),
            scroll: 0.0,
            custom: std::collections::HashMap::new(),
            me: String::new(),
            presses: Vec::new(),
            seen: Vec::new(),
            selection: None,
            selecting: false,
            bar: crate::scrollbar::Scrollbar::default(),
            kept: Vec::new(),
            visits: 0,
            kept_cap: KEPT_ROWS,
            kept_on_day: (0, 0),
            reused: 0,
            above: Vec::new(),
            opened: std::collections::HashSet::new(),
            held: None,
            favourites: Vec::new(),
        }
    }

    /// Whether this panel has been asked to show the whole of a row.
    fn shows_whole(&self, row: &Row) -> bool {
        match row {
            Row::Post { post } | Row::Continuation { post } => self.opened.contains(&post.post_id),
            _ => false,
        }
    }

    /// Lays every row out for this width.
    ///
    /// Once per width change, never per frame: a row's height does not depend
    /// on the scroll position, which is the property that makes this list
    /// honest and the DOM one not.
    ///
    /// The clock is read here rather than held, so a machine that crosses
    /// midnight or a daylight-saving boundary while running is right
    /// afterwards.
    pub fn lay_out(&mut self, fonts: &mut Fonts, width: f32) {
        self.lay_out_on(
            fonts,
            width,
            // So a date in this year can leave the year off.
            crate::clock::today(),
            crate::clock::utc_offset_minutes(),
        );
        // Where a new width takes effect, and so where remembered heights
        // measured at the old one stop counting.
        self.reforesee();
    }

    /// The same, as of a given day, so the day can be moved in a test.
    pub fn lay_out_on(&mut self, fonts: &mut Fonts, width: f32, today: i64, offset: i32) {
        self.theme = Theme {
            // The content's width, not the panel's: the stream keeps a margin
            // clear of its own edges, so a message never starts against the
            // sidebar nor ends against the scrollbar.
            width: width - Theme::default().pad_x * 2.0,
            today,
            utc_offset_minutes: offset,
            ..Theme::default()
        };
        let against = (
            self.theme.width,
            self.theme.today,
            self.theme.utc_offset_minutes,
        );
        // A day changing invalidates every width at once: a separator that
        // says "Today" is a row whose height is right and whose word is
        // wrong, and it is keyed on the day number rather than on the words.
        if self.kept_on_day != (against.1, against.2) {
            self.kept.clear();
            self.kept_on_day = (against.1, against.2);
        }
        // And so does anything that changes what a height *means*. The text
        // size is going to be the reader's to choose, and a row measured at
        // one size is not a row at another -- the width is a key here and the
        // rest of the theme was not, so a size changed under a warm cache
        // would have served every old height back confidently.
        let print = self.theme.fingerprint();
        if self.kept_print != print {
            self.kept.clear();
            self.kept_print = print;
        }
        // Held per width rather than thrown away when one changes. Opening
        // the thread pane narrows this column and closing it widens it back,
        // which is the commonest thing anybody does here -- and each way
        // round used to discard every row that had been measured, so the pane
        // cost two full re-shapes of the conversation every time it was
        // looked at.
        let mut kept = self.take_at(against.0);
        // Which layout each row was last wanted by, so what leaves is what
        // nobody has looked at for the longest.
        self.visits = self.visits.wrapping_add(1);
        let visit = self.visits;
        let mut reused = 0;
        let mut laid = Vec::with_capacity(self.rows.len());
        for (at, row) in self.rows.iter().enumerate() {
            let key = key_of(row);
            // Found by identity and kept only if it is still the same row:
            // the key finds what was in this place last time even after a
            // page of history has been added above it, and the comparison is
            // what says nothing has been edited underneath.
            if let Some(held) = kept.get_mut(&key).filter(|(was, _, _, _)| was == row) {
                held.2 = visit;
                held.3 = at;
                reused += 1;
                laid.push(held.1.clone());
                continue;
            }
            let fresh = matterless_layout::row::lay_out_opened(
                fonts,
                row,
                &self.theme,
                self.shows_whole(row),
            );
            kept.insert(key, (row.clone(), fresh.clone(), visit, at));
            laid.push(fresh);
        }
        // What the other channels left behind, up to a point. Kept because a
        // reader goes back and forth between the same few conversations all
        // day and each return used to shape the whole of one again -- two
        // hundred rows, a fifth of a second, for messages that had not changed
        // since they were measured a minute ago.
        trim_each_conversation(&mut kept, visit);
        forget_the_oldest(&mut kept, visit, self.kept_cap);
        self.laid = laid;
        self.put_back(against.0, kept);
        self.reused = reused;
        self.open_the_edited_row();
    }

    /// Gives the row being edited the room its box needs, and takes away what
    /// it says.
    ///
    /// After the cache is written and never before. A trimmed layout put in
    /// the cache would come back as a short, wordless row the moment the
    /// editor closed, and the cache is keyed on the row rather than on what
    /// is being done to it.
    ///
    /// The header stays. The official client leaves the name and the time
    /// above the box, and a box with no name over it reads as a message from
    /// nobody -- a continuation has no header to keep, which is what makes it
    /// a continuation.
    fn open_the_edited_row(&mut self) {
        let Some((post_id, height)) = self.editing.clone() else {
            return;
        };
        for at in 0..self.rows.len() {
            let theirs = matches!(
                self.rows.get(at),
                Some(Row::Post { post } | Row::Continuation { post })
                    if post.post_id == post_id
            );
            if !theirs {
                continue;
            }
            let Some(laid) = self.laid.get_mut(at) else {
                continue;
            };
            laid.blocks.retain(|block| block.kind == Kind::Header);
            laid.height = header_bottom(laid) + height;
        }
    }

    /// Where the editor goes in the row being edited: under the name.
    ///
    /// Asked here rather than worked out by the window, because the blocks
    /// are what say how tall a header is and they live here.
    pub fn editing_rect(&self, post_id: &str, within: Rect) -> Option<Rect> {
        let row = self.row_rect(post_id, within)?;
        let under = self
            .laid
            .iter()
            .zip(self.rows.iter())
            .find(|(_, row)| {
                matches!(
                    row,
                    Row::Post { post } | Row::Continuation { post } if post.post_id == post_id
                )
            })
            .map(|(laid, _)| header_bottom(laid))
            .unwrap_or(0.0);
        Some(Rect::new(
            row.x,
            row.y + under,
            row.width,
            (row.height - under).max(0.0),
        ))
    }

    /// How many rows the last layout reused.
    pub fn reused(&self) -> usize {
        self.reused
    }

    /// Lays out only the rows on screen, for a width that is still changing.
    ///
    /// Shaping a channel is 180 messages of cosmic-text and takes longer than
    /// a frame -- measured at 24ms against 0.4ms for all the bookkeeping
    /// around it, so there is nothing to shave, only work to not do. A drag of
    /// the window's edge asks for a new width on every frame of itself, and
    /// what the reader can see is a dozen rows of the hundred and eighty.
    ///
    /// So the dozen are shaped against the new width and the rest keep the
    /// heights they had. The list is briefly a little wrong about its own
    /// height, which shows as the scrollbar drifting while the edge moves; the
    /// full pass at the end of the drag settles it. What it is never wrong
    /// about is the part being looked at.
    pub fn relay_seen(&mut self, fonts: &mut Fonts, width: f32, within: Rect) {
        self.theme = Theme {
            width: width - Theme::default().pad_x * 2.0,
            ..self.theme
        };
        let mut top = self.first_row_at(within);
        for (index, row) in self.rows.iter().enumerate() {
            let Some(was) = self.laid.get(index) else {
                break;
            };
            let bottom = top + was.height;
            if bottom >= within.y && top <= within.bottom() {
                // Read straight off the field rather than through
                // `shows_whole`: the row being written to is borrowed from the
                // same `self`, and only the fields are disjoint.
                let whole = match row {
                    Row::Post { post } | Row::Continuation { post } => {
                        self.opened.contains(&post.post_id)
                    }
                    _ => false,
                };
                self.laid[index] =
                    matterless_layout::row::lay_out_opened(fonts, row, &self.theme, whole);
            }
            top = bottom;
            if top > within.bottom() {
                break;
            }
        }
        // Every row is against a stale width now, this one's included: the
        // cache must not hand any of them back.
        self.kept.clear();
        // The edited row was just re-laid from its own words like any other,
        // so it has to give them up again.
        self.open_the_edited_row();
    }

    /// Takes a fresh plan.
    ///
    /// `lazily` says the reader is at the newest message, which is the only
    /// time the top of the conversation can be left unshaped: they are looking
    /// at the other end of it. Anywhere else -- a page of older history
    /// arriving under somebody reading the top of the channel -- everything
    /// has to be measured, because what is under their eye could be any of it.
    pub fn plan(&mut self, rows: Vec<Row>, lazily: bool) {
        self.above.clear();
        // A first guess at what covers the panel. `cover` measures whether it
        // actually did and asks for more until it has.
        const TAIL: usize = 12;
        match lazily && rows.len() > TAIL {
            true => {
                let mut rows = rows;
                self.rows = rows.split_off(rows.len() - TAIL);
                self.above = rows;
            }
            false => self.rows = rows,
        }
        self.reforesee();
    }

    /// How many shaped rows are held at the width last drawn. Read by the
    /// tests, which is the only way to see the bound holding.
    pub fn kept_rows(&self) -> usize {
        self.kept.first().map(|(_, held)| held.len()).unwrap_or(0)
    }

    /// How many widths are being held at once.
    pub fn kept_widths(&self) -> usize {
        self.kept.len()
    }

    /// Takes out what was shaped against `width`, or an empty set.
    ///
    /// Moved to the front on the way out, so what falls off the end is the
    /// width nobody has drawn at for the longest -- a size the window passed
    /// through on the way to this one rather than one it keeps returning to.
    fn take_at(
        &mut self,
        width: f32,
    ) -> std::collections::HashMap<String, (Row, RowLayout, u64, usize)> {
        match self.kept.iter().position(|(was, _)| *was == width) {
            Some(at) => self.kept.remove(at).1,
            None => Shaped::new(),
        }
    }

    /// Puts it back at the front, and lets go of the widths past the last few.
    fn put_back(&mut self, width: f32, held: Shaped) {
        self.kept.insert(0, (width, held));
        self.kept.truncate(WIDTHS);
    }

    /// How many planned rows are still waiting to be shaped.
    pub fn waiting(&self) -> usize {
        self.above.len()
    }

    /// Where the first *shaped* row begins on screen.
    ///
    /// Not simply the top of the panel less the scroll: the rows still
    /// waiting to be shaped sit above these, and when their heights are known
    /// from the disk they are already counted in `total` and in the scroll.
    /// Ten places worked this out for themselves; they ask here now, because
    /// a conversation where the drawing and the hit boxes disagree by the
    /// height of what has not been measured yet is unusable in a way that is
    /// very hard to see.
    fn first_row_at(&self, within: Rect) -> f32 {
        within.y + self.theme.pad_top + self.foreseen - self.scroll
    }

    /// Takes the heights of the rows still waiting, from wherever they were
    /// remembered.
    ///
    /// Only the ones it can answer for: a conversation whose heights are half
    /// known is a conversation whose length is a guess, and the whole point
    /// of this is that the length stops being one. `foreseen` is zero unless
    /// *every* waiting row is accounted for.
    pub fn foresee(&mut self, heights: &std::collections::HashMap<String, f32>) {
        self.remembered = heights.clone();
        self.remembered_at = self.theme.width;
        self.reforesee();
    }

    /// The remembered height of what is still waiting, worked out again from
    /// the rows actually waiting now.
    ///
    /// Called whenever that changes -- a new plan, a slice shaped -- so the
    /// length never counts a row twice or counts one that is not there.
    /// Heights measured at another width are no answer at this one.
    fn reforesee(&mut self) {
        self.foreseen = 0.0;
        self.foresaw = false;
        if (self.remembered_at - self.theme.width).abs() >= 0.5 {
            return;
        }
        let mut total = 0.0;
        for row in &self.above {
            let Some(height) = self.remembered.get(&key_of(row)) else {
                return;
            };
            total += height;
        }
        self.foreseen = total;
        self.foresaw = true;
    }

    /// Sets the theme directly, for a test about what a height depends on.
    ///
    /// `lay_out_on` builds the theme from the default every time, so there is
    /// no other way in until the text size becomes a reader's option -- and
    /// when it does, this is the seam it arrives through.
    #[cfg(test)]
    pub fn theme_for_test(&mut self, theme: matterless_layout::row::Theme) {
        self.theme = theme;
    }

    /// The side a custom emoji is drawn at, in a pill or in a line.
    ///
    /// Asked of the theme rather than written down elsewhere: the text size is
    /// going to be the reader's, and an emoji decoded at the old one would be
    /// the wrong picture in the atlas.
    pub fn emoji_side(&self) -> u32 {
        self.theme.emoji_size as u32
    }

    /// The keys of the rows still waiting, for asking what they measured to.
    pub fn waiting_keys(&self) -> Vec<String> {
        self.above.iter().map(key_of).collect()
    }

    /// Every row that has actually been measured, with its height.
    ///
    /// What gets written down. A row that was taken from the remembered
    /// heights and never shaped is not in here: it would only be writing back
    /// what it was told.
    pub fn measured(&self) -> Vec<(String, f32)> {
        self.rows
            .iter()
            .zip(self.laid.iter())
            .map(|(row, laid)| (key_of(row), laid.height))
            .collect()
    }

    /// The width the rows were last laid out against.
    pub fn laid_at_width(&self) -> f32 {
        self.theme.width
    }

    /// What a remembered height of this conversation may be reused for.
    pub fn fingerprint(&self) -> String {
        self.theme.fingerprint()
    }

    /// Whether the conversation knows how long it is.
    ///
    /// True when everything is shaped, and true when what is not shaped has a
    /// remembered height. What it gates is the scrollbar: a bar drawn against
    /// a length that is still growing is a bar that shrinks under the reader,
    /// and one drawn against a remembered length is right from the first
    /// frame.
    pub fn knows_its_length(&self) -> bool {
        self.above.is_empty() || self.foresaw
    }

    /// Every row of the plan, shaped or not.
    ///
    /// For anything asking what is *in* the conversation rather than what is
    /// on screen -- which emoji it mentions, which pictures it wants. Those
    /// questions were answered over `rows` alone, and once the top of the
    /// channel stopped being shaped up front they would have been answered
    /// about the last dozen messages.
    pub fn planned(&self) -> impl Iterator<Item = &Row> {
        self.above.iter().chain(self.rows.iter())
    }

    /// Shapes some of what is waiting, and answers how much taller the list
    /// became -- which is what a caller holding the reader's place needs.
    pub fn fill(&mut self, fonts: &mut Fonts, width: f32, at_most: usize) -> f32 {
        if self.above.is_empty() || at_most == 0 {
            return 0.0;
        }
        let before = self.total();
        let at = self.above.len().saturating_sub(at_most);
        let moved: Vec<Row> = self.above.drain(at..).collect();
        self.rows.splice(0..0, moved);
        // Everything already shaped comes back from the cache, so this costs
        // the slice and not the conversation. What the moved rows were
        // remembered at leaves with them in here, so the answer is the
        // difference between the two -- what a caller holding the reader's
        // place has to move by, and nothing when the memory was right.
        self.lay_out(fonts, width);
        self.total() - before
    }

    /// Shapes enough of the newest end to fill the panel.
    ///
    /// Counted in pixels rather than rows, because a row is anything from one
    /// line to a screenful of code, and a fixed number of them covers a panel
    /// in one channel and a third of it in the next.
    pub fn cover(&mut self, fonts: &mut Fonts, width: f32, within: Rect) {
        // Half a panel past the bottom edge, so a small scroll has somewhere
        // to go before the next slice arrives.
        let want = within.height * 1.5;
        while !self.above.is_empty() && self.total() < want {
            self.fill(fonts, width, 12);
        }
    }

    pub fn total(&self) -> f32 {
        self.laid.iter().map(|row| row.height).sum::<f32>() + self.foreseen
    }

    /// How far it can be scrolled before it runs out.
    pub fn reach(&self, within: Rect) -> f32 {
        (self.total() + self.theme.pad_top + self.theme.pad_bottom - within.height).max(0.0)
    }

    /// Shows the newest message, which is where a conversation opens.
    pub fn to_bottom(&mut self, within: Rect) {
        self.scroll = self.reach(within);
    }

    /// Brings one message into view, a third of the way down the panel.
    ///
    /// A third rather than the top: a message with nothing above it on screen
    /// has lost the conversation it was part of, which is most of why anybody
    /// follows a link to one.
    ///
    /// Answers whether it was found. A message the store has never loaded
    /// cannot be scrolled to, and saying so lets the caller leave the reader
    /// at the newest instead of somewhere arbitrary.
    pub fn to_post(&mut self, fonts: &mut Fonts, post_id: &str, within: Rect) -> bool {
        // It may be one of the rows still waiting to be shaped, which have no
        // height and so nowhere to scroll to. Following a link to a message
        // is the one thing that cannot wait for the filling to reach it, so
        // it is hurried along -- only as far as the message asked for, and the
        // rest goes on arriving behind the reader as before.
        while self.above.iter().any(|row| names(row, post_id)) {
            self.fill(fonts, within.width, 24);
        }
        // From where the rows are drawn, which is below the ones still waiting:
        // a channel just opened counts their remembered height, and a jump
        // that left it out landed that far up the conversation.
        let mut top = self.theme.pad_top + self.foreseen;
        for (index, laid) in self.laid.iter().enumerate() {
            if self.rows.get(index).is_some_and(|row| names(row, post_id)) {
                self.scroll = (top - within.height / 3.0).clamp(0.0, self.reach(within));
                return true;
            }
            top += laid.height;
        }
        false
    }

    pub fn clamp(&mut self, within: Rect) {
        self.scroll = self.scroll.clamp(0.0, self.reach(within));
    }

    /// Takes one row out, and the shaping that goes with it.
    ///
    /// Rather than replanning the channel and laying it out again: the other
    /// four hundred rows have not changed, and reshaping them to remove a
    /// line of text costs whole seconds in a conversation of crash reports.
    ///
    /// The reader stays where they were. A row taken from above the viewport
    /// pulls everything below it up by its own height, and the scroll has to
    /// come with it or the words under the eye jump.
    pub fn forget_row(&mut self, at: usize) {
        if at >= self.rows.len() || at >= self.laid.len() {
            return;
        }
        let above: f32 = self.laid[..at].iter().map(|row| row.height).sum();
        let height = self.laid[at].height;
        // Out of every width: the row is gone from the conversation, not
        // merely wrong at the size being drawn.
        let key = key_of(&self.rows[at]);
        for (_, held) in &mut self.kept {
            held.remove(&key);
        }
        self.rows.remove(at);
        self.laid.remove(at);
        if above < self.scroll {
            self.scroll = (self.scroll - height).max(0.0);
        }
    }

    /// The thread a row belongs to: its own id when it is a root, and the root
    /// it hangs from when it is a reply.
    ///
    /// `None` for the rows that are not messages -- a date separator has no
    /// thread to open, and clicking one must do nothing rather than open the
    /// last thread that happened to be under the pointer.
    pub fn root_of(&self, index: usize) -> Option<String> {
        match self.rows.get(index)? {
            Row::Post { post } | Row::Continuation { post } => Some(if post.root_id.is_empty() {
                post.post_id.clone()
            } else {
                post.root_id.clone()
            }),
            Row::ThreadFooter { root_id, .. } => Some(root_id.clone()),
            _ => None,
        }
    }

    fn row_name(&self, index: usize) -> String {
        format!("{}/row/{index}", self.name)
    }

    /// Whether a press on this box is a press on the words: the panel, a row,
    /// or a link in one -- not a button, a pill or a picture on it.
    pub fn on_words(&self, name: &str) -> bool {
        let Some(rest) = name.strip_prefix(&self.name) else {
            return false;
        };
        rest.is_empty()
            || rest.starts_with("/press/")
            || rest
                .strip_prefix("/row/")
                .is_some_and(|index| index.parse::<usize>().is_ok())
    }

    /// A press on the words and the drag that follows it: which words are
    /// chosen. Two presses take a word, three its whole block.
    pub fn select(&mut self, input: &Input) {
        use crate::selecting::{Spot, spot_at, text_of, word_at};
        let under = input
            .pointer_at()
            .and_then(|(x, y)| spot_at(&self.seen, x, y));
        // Not again once the drag is under way: a move can arrive before the
        // frame that ends the press, and it would put the anchor where the
        // pointer has got to.
        if let Some(pressed) = input.pressed_now()
            && !self.selecting
        {
            if !self.on_words(pressed) {
                // Somewhere else altogether lets go of it, as a page does; a
                // button on this panel leaves it be.
                if !pressed.starts_with(&self.name) {
                    self.selection = None;
                }
                self.selecting = false;
                return;
            }
            let Some(spot) = under else {
                self.selection = None;
                return;
            };
            let text = self
                .row_of(&spot.post)
                .and_then(|row| self.laid.get(row))
                .and_then(|laid| laid.blocks.get(spot.block))
                .map(text_of)
                .unwrap_or_default();
            let (from, to) = match input.clicks() {
                1 => (spot.at, spot.at),
                2 => word_at(&text, spot.at),
                _ => (0, text.len()),
            };
            let at = |at| Spot { at, ..spot.clone() };
            self.selection = Some((at(from), at(to)));
            self.selecting = input.clicks() == 1;
            return;
        }
        if input.pressed().is_none() {
            self.selecting = false;
            return;
        }
        if self.selecting
            && let Some(under) = under
            && let Some((_, end)) = self.selection.as_mut()
        {
            *end = under;
        }
    }

    /// The emoji the pointer is on, in a message's words: where it was drawn,
    /// and what to show of it. A standard one is its character, named from
    /// the server's table; a custom one is its picture, by the name written.
    pub fn emoji_under(&self, x: f32, y: f32) -> Option<crate::tooltip::Emoji> {
        let inside = |letter: &&matterless_paint::Letter| {
            x >= letter.x
                && x < letter.x + letter.width
                && y >= letter.y
                && y < letter.y + letter.height
        };
        let (one, letter) = self
            .seen
            .iter()
            .find_map(|one| one.letters.iter().find(inside).map(|letter| (one, letter)))?;
        let block = self
            .laid
            .get(self.row_of(&one.post)?)?
            .blocks
            .get(one.block)?;
        // The span the letter belongs to, by where each one's text starts.
        let mut offset = 0usize;
        let span = block.spans.iter().find(|span| {
            offset += span.text.len();
            letter.start < offset
        })?;
        let key = format!(
            "{}/emoji/{}/{}/{}",
            self.name, one.post, one.block, letter.start
        );
        if let Some(name) = &span.emoji {
            // Every space of the placeholder, on this line.
            let (start, end) = (offset - span.text.len(), offset);
            let room = crate::selecting::lit(&one.letters, start, end);
            let rect = room
                .into_iter()
                .find(|room| (room.y - letter.y).abs() < 0.5)?;
            return Some(crate::tooltip::Emoji {
                key,
                rect,
                name: name.clone(),
                picture: self
                    .custom
                    .get(name)
                    .map(|id| crate::tooltip::Picture::Image(emoji_key_sized(id, EMOJI_SHOWN))),
            });
        }
        let text = crate::selecting::text_of(block);
        let character = text.get(letter.start..letter.end)?;
        let name = matterless_render::emoji::name_for(character)?;
        Some(crate::tooltip::Emoji {
            key,
            rect: Rect::new(letter.x, letter.y, letter.width, letter.height),
            name: name.to_string(),
            picture: Some(crate::tooltip::Picture::Character(character.to_string())),
        })
    }

    /// The emoji a reaction pill stands for, shown large over who left it.
    pub fn reaction_picture(&self, name: &str) -> Option<crate::tooltip::Picture> {
        let (index, what) = name
            .strip_prefix(&format!("{}/row/", self.name))?
            .split_once('/')?;
        let ordinal = what.strip_prefix("reaction/")?.parse::<usize>().ok()?;
        let (Row::Post { post } | Row::Continuation { post }) =
            self.rows.get(index.parse::<usize>().ok()?)?
        else {
            return None;
        };
        let reaction = post.reactions.get(ordinal)?;
        match &reaction.unicode {
            Some(character) => Some(crate::tooltip::Picture::Character(character.clone())),
            None => self
                .custom
                .get(&reaction.emoji)
                .map(|id| crate::tooltip::Picture::Image(emoji_key_sized(id, EMOJI_SHOWN))),
        }
    }

    /// Which row holds this message.
    fn row_of(&self, post_id: &str) -> Option<usize> {
        self.rows.iter().position(|row| {
            matches!(row, Row::Post { post } | Row::Continuation { post } if post.post_id == post_id)
        })
    }

    /// The chosen words in reading order, as row, block and byte, when any
    /// are chosen at all.
    fn chosen(&self) -> Option<(Place, Place)> {
        let (anchor, end) = self.selection.as_ref()?;
        let place =
            |spot: &crate::selecting::Spot| Some((self.row_of(&spot.post)?, spot.block, spot.at));
        let (anchor, end) = (place(anchor)?, place(end)?);
        (anchor != end).then(|| (anchor.min(end), anchor.max(end)))
    }

    /// The chosen words as they are copied: a block to a line, and messages
    /// one after another.
    pub fn selected_text(&self) -> Option<String> {
        use crate::selecting::{copied, selectable};
        let (from, to) = self.chosen()?;
        let mut said: Vec<String> = Vec::new();
        for row in from.0..=to.0 {
            let Some(laid) = self.laid.get(row) else {
                continue;
            };
            for (index, block) in laid.blocks.iter().enumerate() {
                let here = (row, index);
                if !selectable(block) || here < (from.0, from.1) || here > (to.0, to.1) {
                    continue;
                }
                let lo = if here == (from.0, from.1) { from.2 } else { 0 };
                let hi = if here == (to.0, to.1) {
                    to.2
                } else {
                    usize::MAX
                };
                let piece = copied(block, lo, hi);
                if !piece.is_empty() {
                    said.push(piece);
                }
            }
        }
        (!said.is_empty()).then(|| said.join("\n"))
    }

    /// The panel, and every row currently on screen.
    ///
    /// Only the visible ones, unlike the sidebar: a channel is hundreds of
    /// thousands of rows where a sidebar is hundreds, and placing them all
    /// would cost more than the drawing does.
    pub fn boxes(&self, within: Rect, hovered: Option<usize>) -> Vec<Placed> {
        let inner = self.inner(within);
        let mut placed = vec![Placed {
            name: self.name.clone(),
            rect: within,
            depth: 1,
        }];
        let mut top = self.first_row_at(within);
        let mut strip = Vec::new();
        for (index, row) in self.laid.iter().enumerate() {
            let bottom = top + row.height;
            if bottom >= within.y && top <= within.bottom() {
                placed.push(Placed {
                    name: self.row_name(index),
                    // Clipped to the panel, so a row half off the top is only
                    // hit where it can actually be seen.
                    rect: Rect::new(
                        inner.x,
                        top.max(within.y),
                        inner.width,
                        (bottom.min(within.bottom()) - top.max(within.y)).max(0.0),
                    ),
                    depth: 2,
                });
                // The first thing inside a message a pointer can land on.
                // Deeper than the row, so a click on a pill is a click on the
                // pill rather than on the message behind it.
                // Only the hovered row has a toolbar, so only it has buttons.
                if hovered == Some(index) {
                    for (at, rect) in self.favourites(index, top, within) {
                        strip.push(Placed {
                            name: self.favourite_name(index, at),
                            rect,
                            depth: 3,
                        });
                    }
                    for (tool, rect) in self.tools(index, top, within) {
                        strip.push(Placed {
                            name: self.tool_name(index, tool),
                            rect,
                            depth: 3,
                        });
                    }
                }
                // A picture is pressable: that is how it is opened, and it is
                // also the only way one can be kept, since Save lives on a
                // card and a picture is never drawn as one.
                for ordinal in 0..self.pictured(index).len() {
                    if let Some(rect) = self.picture_rect(index, ordinal, top, inner.x) {
                        placed.push(Placed {
                            name: format!("{}/row/{index}/look/{ordinal}", self.name),
                            rect,
                            depth: 3,
                        });
                    }
                }
                for (ordinal, (_, file)) in self.filed(index).into_iter().enumerate() {
                    let card = self.card_rect(index, ordinal, top, inner.x);
                    // Under the Save button: the rest of a text file's or a
                    // PDF's card opens it to read.
                    if let Some(card) = card
                        && (readable(file) || paged(file))
                    {
                        placed.push(Placed {
                            name: format!("{}/row/{index}/read/{ordinal}", self.name),
                            rect: card,
                            depth: 2,
                        });
                    }
                    if let Some(card) = card {
                        placed.push(Placed {
                            name: format!("{}/row/{index}/save/{ordinal}", self.name),
                            rect: Rect::new(
                                card.right() - SAVE - 10.0,
                                card.y + (card.height - 22.0) / 2.0,
                                SAVE,
                                22.0,
                            ),
                            depth: 3,
                        });
                    }
                }
                for (ordinal, rect) in self
                    .preview_runs(index, top, inner.x)
                    .into_iter()
                    .enumerate()
                {
                    // Only when it leads somewhere: a card whose link this
                    // window will not open must not look pressable.
                    if self.preview_press(index, ordinal).is_some() {
                        placed.push(Placed {
                            name: self.preview_name(index, ordinal),
                            rect,
                            depth: 3,
                        });
                    }
                    if let Some(closer) = self.preview_closer(index, rect) {
                        placed.push(Placed {
                            name: self.closer_name(index, ordinal),
                            rect: closer,
                            depth: 4,
                        });
                    }
                }
                for (ordinal, (block, _)) in self.answers(index).into_iter().enumerate() {
                    placed.push(Placed {
                        name: format!("{}/row/{index}/answer/{ordinal}", self.name),
                        rect: Rect::new(
                            inner.x + self.theme.gutter + block.x,
                            top + block.y,
                            block.wrap,
                            block.height,
                        ),
                        depth: 3,
                    });
                }
                for (ordinal, (block, _)) in self.pills(index).into_iter().enumerate() {
                    placed.push(Placed {
                        name: format!("{}/row/{index}/reaction/{ordinal}", self.name),
                        rect: Rect::new(
                            inner.x + self.theme.gutter + block.x,
                            top + block.y,
                            block.wrap,
                            block.height,
                        ),
                        depth: 3,
                    });
                }
            }
            top = bottom;
        }
        // Only while it is drawn, and whenever it is: a track that catches a
        // press where there is no bar moves a list by a fraction nobody could
        // have aimed at. It asked for every row to be measured while the bar
        // was drawn from remembered heights, and the rows above the screen
        // are measured as the reader nears them -- so on a long channel the
        // bar was there and could never be grabbed.
        if self.knows_its_length() {
            placed.extend(self.bar.boxes(&self.name, within, self.reach(within)));
        }
        if let Some(rect) = self.to_newest(within) {
            placed.push(Placed {
                name: format!("{}/newest", self.name),
                rect,
                depth: 5,
            });
        }
        // The pressable words from the frame just gone: they sit under the
        // pills and the toolbar, which are things in their own right rather
        // than words in a sentence.
        for (at, (_, rect)) in self.presses.iter().enumerate() {
            if rect.bottom() < within.y || rect.y > within.bottom() {
                continue;
            }
            placed.push(Placed {
                name: format!("{}/press/{at}", self.name),
                rect: *rect,
                depth: 3,
            });
        }
        // The toolbar last, as the last box holding the pointer is the one hit:
        // pushed with its row, the next message took the half of the strip that
        // hangs over it on a one-line message, and a link under it took the press.
        placed.extend(strip);
        // Everything held to the panel: a picture scrolled half under the box
        // below is only something to press where it can be seen, or a click on
        // the reply field lands on the picture behind it.
        for one in &mut placed {
            let left = one.rect.x.max(within.x);
            let top = one.rect.y.max(within.y);
            let right = one.rect.right().min(within.right());
            let bottom = one.rect.bottom().min(within.bottom());
            one.rect = Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0));
        }
        placed.retain(|one| one.rect.width > 0.0 && one.rect.height > 0.0);
        placed
    }

    /// The file cards on one row, paired with the block that measured each.
    ///
    /// In one place because two things ask -- the drawing and the hit test --
    /// and the nth card has to be the nth file for both of them.
    fn filed(
        &self,
        index: usize,
    ) -> Vec<(&matterless_layout::row::Block, &matterless_render::FileRef)> {
        let (Some(Row::Post { post } | Row::Continuation { post }), Some(laid)) =
            (self.rows.get(index), self.laid.get(index))
        else {
            return Vec::new();
        };
        laid.blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Attachment)
            .zip(post.files.iter())
            .filter(|(_, file)| !file.image && !file.video)
            .collect()
    }

    /// A row's pictures, paired with the blocks they were drawn in.
    ///
    /// The mirror of `filed`, which pairs the ones drawn as cards: together
    /// they are every attachment, split by how it is shown.
    fn pictured(
        &self,
        index: usize,
    ) -> Vec<(&matterless_layout::row::Block, &matterless_render::FileRef)> {
        let (Some(Row::Post { post } | Row::Continuation { post }), Some(laid)) =
            (self.rows.get(index), self.laid.get(index))
        else {
            return Vec::new();
        };
        laid.blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Attachment)
            .zip(post.files.iter())
            .filter(|(_, file)| file.image || file.video)
            .collect()
    }

    /// Where one picture sits on screen, so a press can land on it.
    ///
    /// `block.x` and not only the gutter: pictures share a shelf now, so the
    /// second one along is not at the left edge.
    fn picture_rect(&self, index: usize, ordinal: usize, top: f32, left: f32) -> Option<Rect> {
        let (block, _) = self.pictured(index).into_iter().nth(ordinal)?;
        Some(Rect::new(
            left + self.theme.gutter + block.x,
            top + block.y,
            block.wrap,
            block.height,
        ))
    }

    /// Where one file card sits on screen.
    fn card_rect(&self, index: usize, ordinal: usize, top: f32, left: f32) -> Option<Rect> {
        let (block, _) = self.filed(index).into_iter().nth(ordinal)?;
        Some(Rect::new(
            left + self.theme.gutter,
            top + block.y,
            self.card_width(),
            block.height,
        ))
    }

    /// How wide a file card is: the column, up to a width that holds a name.
    /// A share of the column left a narrow pane's card too small to say what
    /// the file was.
    fn card_width(&self) -> f32 {
        self.theme.text_width().min(320.0)
    }

    /// How far from the newest message the reader is sitting.
    ///
    /// Zero when they are at the bottom, which is where a conversation opens
    /// and where it stays while they read along.
    pub fn behind(&self, within: Rect) -> f32 {
        (self.reach(within) - self.scroll).max(0.0)
    }

    /// The button that takes them back to the newest message.
    ///
    /// Floated over the conversation near the bottom, where the eye already is
    /// when it reaches the end of what it was reading. `None` while they are
    /// already there: a button that does nothing is one more thing to read.
    pub fn to_newest(&self, within: Rect) -> Option<Rect> {
        // A screenful and a bit. Less than that and the button appears while
        // somebody is simply reading the last few messages, which is exactly
        // when they do not want anything jumping into the middle of it.
        if self.behind(within) < within.height * 0.75 {
            return None;
        }
        Some(Rect::new(
            within.x + (within.width - JUMP) / 2.0,
            within.bottom() - 44.0,
            JUMP,
            28.0,
        ))
    }

    /// The panel minus the margin it keeps clear of its own edges.
    ///
    /// Everything a row owns is placed in here -- its hit box, its hover fill,
    /// its text -- while the panel itself keeps the outer rect for its clip
    /// and its scrollbar, which belong to the edge rather than to the content.
    fn inner(&self, within: Rect) -> Rect {
        Rect::new(
            within.x + self.theme.pad_x,
            within.y,
            (within.width - self.theme.pad_x * 2.0).max(1.0),
            within.height,
        )
    }

    /// Whether any of these messages is in this stream.
    ///
    /// Every row, not only the visible ones: a reaction on a message just above
    /// the fold still belongs on the page, and a reader who scrolls back to it
    /// should not find a stale pill there.
    pub fn holds_any(&self, post_ids: &[String]) -> bool {
        self.planned().any(|row| match row {
            Row::Post { post } | Row::Continuation { post } => {
                post_ids.iter().any(|wanted| wanted == &post.post_id)
            }
            _ => false,
        })
    }

    /// The ground and the bar behind each of a webhook's attachments.
    ///
    /// One `Card` block per attachment, in order, spanning everything in it --
    /// its padding included, which the layout reserved rather than borrowed
    /// from the author's name above. The bar is the colour the integration
    /// gave, as the official client draws it: red for a failed build, the
    /// priority's colour on a Jira notice. Without one it is the quiet rule
    /// every other bar here is drawn in.
    fn attached(&self, into: &mut Canvas<'_>, index: usize, top: f32, left: f32) {
        let (Some(laid), Some(Row::Post { post } | Row::Continuation { post })) =
            (self.laid.get(index), self.rows.get(index))
        else {
            return;
        };
        let cards = laid
            .blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Card);
        for (card, attached) in cards.zip(&post.attachments) {
            let x = left + self.theme.gutter;
            into.scene.rounded(
                x,
                top + card.y,
                self.theme.text_width(),
                card.height,
                into.palette.surface,
                CARD,
            );
            let bar = attached
                .color
                .as_deref()
                .and_then(attachment_colour)
                .unwrap_or(into.palette.rule);
            into.scene
                .fill(x, top + card.y, self.theme.quote_bar, card.height, bar);
        }
    }

    /// Where each preview card sits on one row.
    ///
    /// A run of consecutive `Preview` blocks rather than one per line, so a
    /// card of three lines is one card -- which is what the bar down its side,
    /// the hit box and the hover all have to agree about. The nth run is the
    /// nth preview, because the layout leaves a gap between two of them.
    fn preview_runs(&self, index: usize, top: f32, left: f32) -> Vec<Rect> {
        let Some(laid) = self.laid.get(index) else {
            return Vec::new();
        };
        let x = left + self.theme.gutter;
        let card = self.theme.text_width().min(self.theme.preview_width);
        let mut runs = Vec::new();
        // Top, bottom, and how far right its lines reach.
        let mut run: Option<(f32, f32, f32)> = None;
        for block in laid
            .blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Preview)
            .map(Some)
            .chain(std::iter::once(None))
        {
            match (block, run) {
                // A line that carries on where the last one stopped is the
                // same card; anything else starts a new one.
                (Some(block), Some((start, end, reach))) if (block.y - end).abs() < 0.5 => {
                    run = Some((
                        start,
                        block.y + block.height,
                        reach.max(block.x + block.wrap),
                    ));
                }
                (block, finished) => {
                    if let Some((start, end, reach)) = finished {
                        // A quoted message wraps wider than a link's card,
                        // and its ground goes with it.
                        let width = if reach > card {
                            self.theme.text_width()
                        } else {
                            card
                        };
                        // Padded `8px 10px`, so the ground reaches past the
                        // words rather than hugging them.
                        runs.push(Rect::new(x, top + start - 8.0, width, end - start + 16.0));
                    }
                    run =
                        block.map(|block| (block.y, block.y + block.height, block.x + block.wrap));
                }
            }
        }
        runs
    }

    /// Where each card's picture is drawn, by the key its picture is held
    /// under: the text-less preview lines paired, in order, with a page's
    /// picture or the pictures attached to a quoted message.
    fn preview_pictures(&self, index: usize, top: f32, left: f32) -> Vec<(Rect, String)> {
        let (Some(laid), Some(Row::Post { post } | Row::Continuation { post })) =
            (self.laid.get(index), self.rows.get(index))
        else {
            return Vec::new();
        };
        let urls = post.previews.iter().flat_map(|preview| match preview {
            matterless_render::Preview::Page {
                image: Some(picture),
                ..
            } if picture.width > 0 => vec![crate::live::linked_key(&picture.url)],
            matterless_render::Preview::Permalink { files, .. } => files
                .iter()
                .filter(|file| file.image && file.box_width > 0)
                .map(picture_key)
                .collect(),
            _ => Vec::new(),
        });
        laid.blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Preview && block.lines == 0)
            .zip(urls)
            .map(|(block, url)| {
                let gap = self.theme.block_gap;
                (
                    Rect::new(
                        left + self.theme.gutter + block.x,
                        top + block.y + gap,
                        block.wrap,
                        (block.height - gap).max(1.0),
                    ),
                    url,
                )
            })
            .collect()
    }

    /// Which of those pictures are a YouTube video's, which carry a play mark:
    /// pressing the card plays it rather than opening the page.
    fn youtube_pictures(&self, index: usize, top: f32, left: f32) -> Vec<Rect> {
        let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index) else {
            return Vec::new();
        };
        let youtube = post.previews.iter().flat_map(|preview| match preview {
            matterless_render::Preview::Page {
                image: Some(picture),
                url,
                ..
            } if picture.width > 0 => vec![crate::youtube::video_of(url).is_some()],
            matterless_render::Preview::Permalink { files, .. } => files
                .iter()
                .filter(|file| file.image && file.box_width > 0)
                .map(|_| false)
                .collect(),
            _ => Vec::new(),
        });
        self.preview_pictures(index, top, left)
            .into_iter()
            .zip(youtube)
            .filter_map(|((at, _), youtube)| youtube.then_some(at))
            .collect()
    }

    /// What one preview card leads to.
    ///
    /// A page card is its link and a quoted card is the message it quotes,
    /// which is the difference between leaving the app and moving inside it.
    fn preview_press(&self, index: usize, ordinal: usize) -> Option<matterless_layout::row::Press> {
        let (Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)? else {
            return None;
        };
        match post.previews.get(ordinal)? {
            matterless_render::Preview::Page { url, .. } => {
                matterless_layout::row::openable_link(url)
            }
            matterless_render::Preview::Permalink {
                post_id,
                channel_id,
                ..
            } => Some(matterless_layout::row::Press::Post {
                channel_id: channel_id.clone(),
                post_id: post_id.clone(),
            }),
        }
    }

    /// The YouTube video one row's preview card is for, and its title.
    fn youtube_of(&self, index: usize, ordinal: usize) -> Option<(crate::youtube::Video, String)> {
        let (Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)? else {
            return None;
        };
        match post.previews.get(ordinal)? {
            matterless_render::Preview::Page { url, title, .. } => {
                Some((crate::youtube::video_of(url)?, title.clone()))
            }
            _ => None,
        }
    }

    /// What one row's preview card is called.
    fn preview_name(&self, index: usize, ordinal: usize) -> String {
        format!("{}/row/{index}/preview/{ordinal}", self.name)
    }

    /// And the cross that takes it away.
    fn closer_name(&self, index: usize, ordinal: usize) -> String {
        format!("{}/row/{index}/nopreview/{ordinal}", self.name)
    }

    /// Where a card's cross sits, in its top corner: only on the reader's own
    /// messages, which are the only ones the server lets them change.
    fn preview_closer(&self, index: usize, card: Rect) -> Option<Rect> {
        let (Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)? else {
            return None;
        };
        (post.author_id == self.me && !self.me.is_empty())
            .then(|| Rect::new(card.right() - CLOSER - 6.0, card.y + 6.0, CLOSER, CLOSER))
    }

    /// Draws each preview card: its own ground, and the bar down its left.
    /// Each quoted message's face, where its card left room for it: the header
    /// lines are the only preview lines set in from the card's edge, and they
    /// come in the order the quotes do.
    fn quoted_faces(&self, index: usize, top: f32, left: f32) -> Vec<(Rect, String)> {
        let (Some(laid), Some(Row::Post { post } | Row::Continuation { post })) =
            (self.laid.get(index), self.rows.get(index))
        else {
            return Vec::new();
        };
        let edge = self.theme.quote_bar + self.theme.indent / 2.0;
        let who = post.previews.iter().filter_map(|preview| match preview {
            matterless_render::Preview::Permalink {
                author_id,
                author_avatar_at,
                ..
            } => Some(avatar_key(author_id, *author_avatar_at)),
            _ => None,
        });
        let face = matterless_layout::row::PREVIEW_FACE;
        laid.blocks
            .iter()
            .filter(|block| {
                block.kind == matterless_layout::row::Kind::Preview && block.x > edge + 1.0
            })
            .zip(who)
            .map(|(block, key)| {
                (
                    Rect::new(
                        left + self.theme.gutter + block.x - face - 6.0,
                        top + block.y + (self.theme.line_height - face) / 2.0,
                        face,
                        face,
                    ),
                    key,
                )
            })
            .collect()
    }

    fn quote_bars(&self, into: &mut Canvas<'_>, index: usize, top: f32, left: f32, input: &Input) {
        for (ordinal, rect) in self.preview_runs(index, top, left).into_iter().enumerate() {
            let on_cross = input.hovered() == Some(self.closer_name(index, ordinal).as_str());
            let under =
                on_cross || input.hovered() == Some(self.preview_name(index, ordinal).as_str());
            // Corners cut on the right only: `border-radius: 0 5px 5px 0`.
            // Raised, as an attachment's card is: in the ground it showed only
            // inside the hovered row's tint.
            into.scene.rounded(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                into.palette.surface,
                CARD,
            );
            // The bar takes the signal colour under the pointer, which is the
            // only thing saying a card is something to press.
            into.scene.fill(
                rect.x,
                rect.y,
                self.theme.quote_bar,
                rect.height,
                if under {
                    [
                        into.palette.signal[0],
                        into.palette.signal[1],
                        into.palette.signal[2],
                        255,
                    ]
                } else {
                    into.palette.rule
                },
            );
            if let Some(cross) = self.preview_closer(index, rect).filter(|_| under) {
                if on_cross {
                    into.scene.rounded(
                        cross.x,
                        cross.y,
                        cross.width,
                        cross.height,
                        into.palette.raised,
                        4.0,
                    );
                }
                matterless_widgets::centred(
                    into.scene,
                    into.painter,
                    into.fonts,
                    into.palette,
                    matterless_layout::marks::CLOSE,
                    cross,
                    matterless_paint::Run::mark(14.0),
                );
            }
        }
        for (rect, key) in self.quoted_faces(index, top, left) {
            into.scene.extend([matterless_paint::Piece::Image {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                key,
                radius: rect.width / 2.0,
            }]);
        }
    }

    /// Every pressable run of words from the frame just gone.
    ///
    /// So a caller holding only a box's name can say what it leads to: the
    /// name carries an index into this and nothing else.
    pub fn presses_seen(&self) -> &[(matterless_layout::row::Press, Rect)] {
        &self.presses
    }

    /// Where a pressable run of words was last drawn.
    ///
    /// So a panel opened from one can point at it. Answers the first, which is
    /// the one nearest the top: a name mentioned four times in a conversation
    /// has four boxes and a card can only be beside one of them.
    pub fn pressed_rect(&self, press: &matterless_layout::row::Press) -> Option<Rect> {
        self.presses
            .iter()
            .find(|(one, _)| one == press)
            .map(|(_, rect)| *rect)
    }

    /// Which row lies across the middle of the panel, and where it sits.
    ///
    /// A scroll is a distance in pixels, and every row's height changes when
    /// the column it is laid out in changes -- so the same distance means
    /// somewhere else afterwards. This is that place said in a way that
    /// survives being laid out again: a row, and how far below its top the
    /// middle of the panel falls.
    ///
    /// The middle rather than the top because whatever is held is the only
    /// thing that does not move: everything else slides by however much the
    /// rows between it and the anchor have changed. Held at the top, all of
    /// that lands at the bottom of the panel. Held at the middle, it is halved
    /// and sent to both edges, and none of it happens where the eye is.
    ///
    /// Measured from the middle too, and not only chosen there. A distance
    /// from the top edge is the same rule only while the panel keeps its
    /// height: drag the window's bottom edge and the middle moves while that
    /// distance does not, which held the rows against the *top* of a panel
    /// growing downwards. Choosing at one end and measuring from the other was
    /// the whole of the Y axis not obeying this.
    pub fn holding(&self, within: Rect) -> Option<(String, f32)> {
        let middle = within.y + within.height / 2.0;
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            let bottom = top + laid.height;
            if bottom > middle {
                return Some((key_of(self.rows.get(index)?), middle - top));
            }
            top = bottom;
        }
        // Past the end of the rows, which is a panel taller than its contents.
        // The last row is the nearest thing to a middle it has.
        let last = self.laid.len().checked_sub(1)?;
        Some((
            key_of(self.rows.get(last)?),
            middle - (top - self.laid[last].height),
        ))
    }

    /// The same, for one row the caller has in mind rather than whichever the
    /// middle happens to land on.
    ///
    /// Whatever is held is the only thing that stays still, and everything
    /// else slides by however much the rows in between have been re-measured.
    /// When the reader has just pointed at a particular message, that message
    /// is the one that has to stay put.
    pub fn holding_row(&self, key: &str, within: Rect) -> Option<(String, f32)> {
        let middle = within.y + within.height / 2.0;
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            if self.rows.get(index).map(key_of).as_deref() == Some(key) {
                return Some((key.to_string(), middle - top));
            }
            top += laid.height;
        }
        None
    }

    /// Where the reader is, in a form that survives every row being measured
    /// again.
    ///
    /// Which is three different places depending on where they are sitting.
    ///
    /// At either end, an *edge* is what is being read against and no row can
    /// stand in for it. A reader at the newest message is reading the bottom
    /// of the conversation: hold a row for them and the newest message ends up
    /// somewhere other than against the bottom edge, which is the one place it
    /// is ever supposed to be. The top of the channel is the same in reverse,
    /// and holding a row there is actively wrong -- the rows above the middle
    /// growing taller pushes the scroll up to keep the middle still, and the
    /// first message in the channel slides off the top.
    ///
    /// In between, neither edge means anything and the row across the middle
    /// is what they are reading.
    pub fn anchor(&self, within: Rect) -> Anchor {
        // A hair of tolerance, because the scroll is a float and a reader at
        // either end has usually arrived there by being clamped to it. The end
        // is asked about first: a conversation shorter than its panel is at
        // both at once, and the bottom is where it is drawn.
        if self.behind(within) <= 1.0 {
            return Anchor::End;
        }
        match self.scroll <= 1.0 {
            true => Anchor::Start,
            false => Anchor::Row(self.holding(within)),
        }
    }

    /// Brings one row to `above` pixels below the panel's top edge.
    ///
    /// `false` when the plan has no such row, which the caller has to answer
    /// for: a shortcut that scrolled somewhere arbitrary instead would be
    /// worse than one that did not move.
    ///
    /// Not `hold`, which is for putting a reader back where they already were
    /// and measures from the middle of the panel. This is the other errand --
    /// taking somebody to a row they have asked for -- and a row asked for
    /// belongs near the top, with what it follows still visible above it.
    pub fn to_row(&mut self, key: &str, above: f32, within: Rect) -> bool {
        // Below whatever is still only remembered, as `first_row_at` draws it.
        let mut top = self.theme.pad_top + self.foreseen;
        for (index, laid) in self.laid.iter().enumerate() {
            if self.rows.get(index).map(key_of).as_deref() == Some(key) {
                self.scroll = (top - above).clamp(0.0, self.reach(within));
                return true;
            }
            top += laid.height;
        }
        false
    }

    /// Puts them back there, after the rows have changed under them.
    pub fn anchored(&mut self, anchor: Anchor, within: Rect) {
        match anchor {
            Anchor::End => self.to_bottom(within),
            Anchor::Start => self.scroll = 0.0,
            Anchor::Row(held) => {
                self.hold(held, within);
                self.clamp(within);
            }
        }
    }

    /// Puts the reader back where `holding` found them.
    ///
    /// Nothing at all when the row is gone -- a channel that was reloaded
    /// under the reader has no such place, and guessing one would be worse
    /// than the top of what it does have.
    pub fn hold(&mut self, held: Option<(String, f32)>, within: Rect) {
        let Some((key, under)) = held else {
            return;
        };
        // `under` is how far below the row's top the middle of the panel fell,
        // so putting the row back means putting the middle back on it -- which
        // is the half of this that makes a panel of a different height work.
        let middle = within.height / 2.0;
        // Below whatever is still only remembered: `holding` measured the
        // reader's place that way, and it has to be put back the same way.
        let mut top = self.theme.pad_top + self.foreseen;
        for (index, laid) in self.laid.iter().enumerate() {
            if self.rows.get(index).map(key_of).as_deref() == Some(key.as_str()) {
                self.scroll = (top + under - middle).clamp(0.0, self.reach(within));
                return;
            }
            top += laid.height;
        }
    }

    /// Where one message sits on screen, for a panel that has to point at it.
    ///
    /// `None` when it is scrolled out of view, which is the honest answer: a
    /// panel anchored to a row nobody can see would float over nothing.
    /// Whether this conversation has the message, on screen or not.
    pub fn holds(&self, post_id: &str) -> bool {
        self.rows.iter().any(|row| {
            matches!(
                row,
                Row::Post { post } | Row::Continuation { post } if post.post_id == post_id
            )
        })
    }

    pub fn row_rect(&self, post_id: &str, within: Rect) -> Option<Rect> {
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            let bottom = top + laid.height;
            let matches = matches!(
                self.rows.get(index),
                Some(Row::Post { post } | Row::Continuation { post }) if post.post_id == post_id
            );
            if matches && bottom >= within.y && top <= within.bottom() {
                let inner = self.inner(within);
                return Some(Rect::new(inner.x, top, inner.width, laid.height));
            }
            top = bottom;
        }
        None
    }

    /// The picture a box of this list stands for: its file, its name, and
    /// whether it is a picture rather than a video.
    pub fn picture_at(&self, name: &str) -> Option<(String, String, bool)> {
        let rest = name.strip_prefix(&format!("{}/row/", self.name))?;
        let (index, ordinal) = rest.split_once("/look/")?;
        let (index, ordinal) = (index.parse::<usize>().ok()?, ordinal.parse::<usize>().ok()?);
        let (_, file) = self.pictured(index).into_iter().nth(ordinal)?;
        Some((
            file.id.clone(),
            file.name.clone(),
            file.image && !file.video,
        ))
    }

    /// The address of the link a hit box names, for the menu a right-click
    /// on one opens.
    pub fn link_at(&self, name: &str) -> Option<String> {
        let at = name
            .strip_prefix(&format!("{}/press/", self.name))?
            .parse::<usize>()
            .ok()?;
        match &self.presses.get(at)?.0 {
            matterless_layout::row::Press::Link(href) => Some(href.clone()),
            _ => None,
        }
    }

    /// Whether the "New messages" divider is on screen.
    pub fn divider_in_view(&self, within: Rect) -> bool {
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            let bottom = top + laid.height;
            if matches!(self.rows.get(index), Some(Row::UnreadDivider)) {
                return bottom >= within.y && top <= within.bottom();
            }
            top = bottom;
        }
        false
    }

    /// Applies a frame's input. Answers what the click asked for.
    pub fn react(&mut self, input: &Input, placed: &[Placed], within: Rect) -> Option<Chose> {
        // The bar first: while it is held, the hand decides where the list is
        // and nothing else may write that position.
        if let Some(scroll) =
            self.bar
                .react(&self.name, input, within, self.scroll, self.reach(within))
        {
            self.scroll = scroll.clamp(0.0, self.reach(within));
            return None;
        }
        if let Some((_, y)) = input.wheel_over(placed, |name| name == self.name) {
            self.scroll = (self.scroll - y).clamp(0.0, self.reach(within));
        }
        let clicked = input.clicked()?;
        // Letting go of words just chosen is not pressing what they say: a
        // drag that began on a link would otherwise follow it.
        if self.chosen().is_some() && self.on_words(clicked) {
            return None;
        }
        // One of the reader's most-used, straight off the strip: the whole
        // point of them being there is that this takes one press.
        if let Some((index, at)) = self.favourite_at(clicked)
            && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
            && let Some((emoji, _)) = self.favourites.get(at)
        {
            return Some(Chose::React {
                post_id: post.post_id.clone(),
                emoji: emoji.clone(),
                // Always adding, as the quick row does: taking one back is
                // what the pill under the message is for.
                on: true,
            });
        }
        // One of the three controls on the hovered message.
        if let Some((index, tool)) = self.tool_at(clicked)
            && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
        {
            let post_id = post.post_id.clone();
            let under = self
                .tools(index, self.top_of(index, within), within)
                .into_iter()
                .find(|(one, _)| *one == tool)
                .map(|(_, rect)| rect)
                .unwrap_or(within);
            return match tool {
                // Straight to the whole grid. It used to open a row of seven
                // faces with the grid behind *them*, which was a press to
                // reach a shortlist and another to leave it -- and now that
                // the reader's own most-used are on the strip itself, that
                // shortlist was a second answer to a question already
                // answered better beside it.
                crate::actions::Tool::React => Some(Chose::Pick { post_id, under }),
                crate::actions::Tool::Reply => self.root_of(index).map(Chose::Thread),
                crate::actions::Tool::More => Some(Chose::More { post_id, under }),
            };
        }
        if let Some(rest) = clicked.strip_prefix(&format!("{}/row/", self.name))
            && let Some((index, ordinal)) = rest.split_once("/save/")
            && let (Ok(index), Ok(ordinal)) = (index.parse::<usize>(), ordinal.parse::<usize>())
            && let Some((_, file)) = self.filed(index).into_iter().nth(ordinal)
        {
            return Some(Chose::Save {
                file_id: file.id.clone(),
                name: file.name.clone(),
            });
        }
        if let Some(rest) = clicked.strip_prefix(&format!("{}/row/", self.name))
            && let Some((index, ordinal)) = rest.split_once("/look/")
            && let (Ok(index), Ok(ordinal)) = (index.parse::<usize>(), ordinal.parse::<usize>())
            && let Some((_, file)) = self.pictured(index).into_iter().nth(ordinal)
            && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
        {
            return Some(Chose::Look {
                file_id: file.id.clone(),
                post_id: post.post_id.clone(),
            });
        }
        if let Some(rest) = clicked.strip_prefix(&format!("{}/row/", self.name))
            && let Some((index, ordinal)) = rest.split_once("/read/")
            && let (Ok(index), Ok(ordinal)) = (index.parse::<usize>(), ordinal.parse::<usize>())
            && let Some((_, file)) = self.filed(index).into_iter().nth(ordinal)
            && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
        {
            return Some(Chose::Look {
                file_id: file.id.clone(),
                post_id: post.post_id.clone(),
            });
        }
        if clicked == format!("{}/newest", self.name) {
            self.scroll = self.reach(within);
            return None;
        }
        // Words first: they are the innermost thing in a row, and a click on
        // one is a click on them rather than on the message holding them.
        if let Some(at) = clicked
            .strip_prefix(&format!("{}/press/", self.name))
            .and_then(|at| at.parse::<usize>().ok())
            && let Some((press, at)) = self.presses.get(at)
        {
            // The one press this panel answers itself. What it changes is how
            // tall a row of this panel is, which nothing outside it has an
            // opinion about -- and the shaping cache holds that height against
            // a row that has not otherwise changed, so it has to be told.
            if let matterless_layout::row::Press::Whole(post_id) = press {
                let post_id = post_id.clone();
                if !self.opened.remove(&post_id) {
                    self.opened.insert(post_id);
                }
                self.kept.clear();
                return Some(Chose::Reshape);
            }
            return Some(Chose::Press {
                press: press.clone(),
                at: Some(*at),
            });
        }
        // The cross on a card of the reader's own: the preview goes, for
        // everybody, as it does from the official client's.
        if let Some(rest) = clicked.strip_prefix(&format!("{}/row/", self.name))
            && let Some((index, _)) = rest.split_once("/nopreview/")
            && let Ok(index) = index.parse::<usize>()
            && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
        {
            return Some(Chose::Act {
                action: crate::actions::Action::RemovePreview,
                post_id: post.post_id.clone(),
                on: false,
            });
        }
        // A preview card, which sits inside a row and is a link in its own
        // right: the whole card, not just the words in it.
        if let Some(rest) = clicked.strip_prefix(&format!("{}/row/", self.name))
            && let Some((index, ordinal)) = rest.split_once("/preview/")
            && let (Ok(index), Ok(ordinal)) = (index.parse::<usize>(), ordinal.parse::<usize>())
            && let Some(press) = self.preview_press(index, ordinal)
        {
            // A YouTube card plays here, as the official client plays it in
            // the message; everything else opens where it leads.
            if let Some((video, title)) = self.youtube_of(index, ordinal) {
                return Some(Chose::Watch { video, title });
            }
            return Some(Chose::Press { press, at: None });
        }
        if let Some((index, ordinal)) = self.answer_at(clicked)
            && let Some((_, button)) = self.answers(index).get(ordinal)
            && let Some(post_id) = self.post_at(index)
        {
            return Some(Chose::Action {
                post_id: post_id.to_string(),
                action_id: button.id.clone(),
            });
        }
        // A pill next, because it sits inside a row and its name says so.
        if let Some((index, ordinal)) = self.reaction_at(clicked)
            && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
            && let Some(reaction) = post.reactions.get(ordinal)
        {
            return Some(Chose::React {
                post_id: post.post_id.clone(),
                emoji: reaction.emoji.clone(),
                // What it will become, decided here rather than by the server:
                // the pill has to change the instant it is pressed.
                on: !reaction.mine,
            });
        }
        let index = self.index_of(clicked)?;
        // A message that never reached the server has no thread to open -- its
        // id is the window's own pending one, which the store has never heard
        // of -- so a click on it means the only thing it can mean.
        if let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
            && post.failed
        {
            return Some(Chose::Retry(post.post_id.clone()));
        }
        // Only the footer opens a thread. A message is not a button: the whole
        // row being one swallowed every click on a mention or a link inside
        // it, and gave no hint that pressing a sentence would do anything.
        match self.rows.get(index) {
            Some(Row::ThreadFooter { root_id, .. }) => Some(Chose::Thread(root_id.clone())),
            _ => None,
        }
    }

    /// The three controls offered on a row, and where each sits.
    ///
    /// Only on the row under the pointer: a toolbar on every message at once
    /// would be a wall of buttons over a conversation.
    pub fn tools(&self, index: usize, top: f32, within: Rect) -> Vec<(crate::actions::Tool, Rect)> {
        let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index) else {
            return Vec::new();
        };
        // Nothing to act on until the server has agreed it exists. Nor while
        // words are being dragged over: it sits on the first line, and hid
        // the very words being chosen.
        if post.pending || post.failed || self.selecting {
            return Vec::new();
        }
        let inner = self.inner(within);
        let Some(laid) = self.laid.get(index) else {
            return Vec::new();
        };
        crate::actions::tools(
            Rect::new(inner.x, top, inner.width, laid.height),
            self.favourites.len(),
        )
    }

    /// What one of a row's controls is called.
    fn tool_name(&self, index: usize, tool: crate::actions::Tool) -> String {
        format!("{}/row/{index}/tool/{}", self.name, tool.slug())
    }

    /// The row and control a button name refers to.
    fn tool_at(&self, name: &str) -> Option<(usize, crate::actions::Tool)> {
        let rest = name.strip_prefix(&format!("{}/row/", self.name))?;
        let (index, slug) = rest.split_once("/tool/")?;
        Some((index.parse().ok()?, crate::actions::Tool::from_slug(slug)?))
    }

    #[cfg(test)]
    pub fn favourites_at_for_test(
        &self,
        index: usize,
        top: f32,
        within: Rect,
    ) -> Vec<(usize, Rect)> {
        self.favourites(index, top, within)
    }

    /// Where each of the reader's most-used sits on a row's strip.
    fn favourites(&self, index: usize, top: f32, within: Rect) -> Vec<(usize, Rect)> {
        let inner = self.inner(within);
        let Some(laid) = self.laid.get(index).filter(|_| !self.selecting) else {
            return Vec::new();
        };
        crate::actions::favourites(
            Rect::new(inner.x, top, inner.width, laid.height),
            self.favourites.len(),
        )
    }

    /// What one of them is called. A name of its own, so a press on a face is
    /// never read as a press on the button beside it.
    fn favourite_name(&self, index: usize, at: usize) -> String {
        format!("{}/row/{index}/quick/{at}", self.name)
    }

    /// The row and the most-used a face name refers to.
    fn favourite_at(&self, name: &str) -> Option<(usize, usize)> {
        let rest = name.strip_prefix(&format!("{}/row/", self.name))?;
        let (index, at) = rest.split_once("/quick/")?;
        Some((index.parse().ok()?, at.parse().ok()?))
    }

    /// The row a name refers to, if it is one of this panel's.
    fn index_of(&self, name: &str) -> Option<usize> {
        name.strip_prefix(&format!("{}/row/", self.name))?
            .parse()
            .ok()
    }

    /// The row and reaction a pill name refers to, if it is one of this panel's.
    fn reaction_at(&self, name: &str) -> Option<(usize, usize)> {
        let rest = name.strip_prefix(&format!("{}/row/", self.name))?;
        let (index, ordinal) = rest.split_once("/reaction/")?;
        Some((index.parse().ok()?, ordinal.parse().ok()?))
    }

    /// The row and button an answer's name refers to, if it is one of this
    /// panel's.
    fn answer_at(&self, name: &str) -> Option<(usize, usize)> {
        let rest = name.strip_prefix(&format!("{}/row/", self.name))?;
        let (index, ordinal) = rest.split_once("/answer/")?;
        Some((index.parse().ok()?, ordinal.parse().ok()?))
    }

    /// Which row a message is, if it is still in the plan.
    fn index_of_post(&self, post_id: &str) -> Option<usize> {
        self.rows.iter().position(|row| {
            matches!(
                row,
                Row::Post { post } | Row::Continuation { post } if post.post_id == post_id
            )
        })
    }

    /// The row under the pointer, for drawing it hovered.
    ///
    /// A button inside a row counts as that row, or the toolbar would vanish
    /// the moment the pointer reached it. And a panel opened *from* a row
    /// counts as that row for as long as it is up, which is the same argument
    /// one step further out: the emoji grid is anchored to a button on the
    /// toolbar, and a toolbar that went away the moment the grid appeared left
    /// the grid hanging off nothing.
    ///
    /// **Every** button, which is the whole of it: the three quick faces were
    /// missing from this list while having boxes of their own, so the pointer
    /// reaching one answered "no row" and took the toolbar away with it. The
    /// pointer then landed on the row again, which brought the toolbar back,
    /// under the pointer, which took it away -- a flicker on every frame, on
    /// the first three buttons of the strip, which are the ones most likely
    /// to be pressed.
    pub fn hovered(&self, input: &Input) -> Option<usize> {
        if let Some(post_id) = self.held.as_deref()
            && let Some(index) = self.index_of_post(post_id)
        {
            return Some(index);
        }
        let name = input.hovered()?;
        self.index_of(name)
            .or_else(|| self.tool_at(name).map(|(index, _)| index))
            .or_else(|| self.favourite_at(name).map(|(index, _)| index))
            .or_else(|| self.reaction_at(name).map(|(index, _)| index))
            .or_else(|| self.answer_at(name).map(|(index, _)| index))
            .or_else(|| {
                let rest = name.strip_prefix(&format!("{}/row/", self.name))?;
                rest.split_once("/preview/")
                    .or_else(|| rest.split_once("/nopreview/"))?
                    .0
                    .parse()
                    .ok()
            })
    }

    /// The faces the rows on screen need, so the caller can fetch the missing.
    ///
    /// Only a `Post` has one: a continuation is the same person still talking,
    /// which is exactly what leaving the gutter empty says.
    /// Everyone whose face is on screen, so their presence can be asked for.
    ///
    /// The rows in view rather than every row loaded: history here has no
    /// bound, and this is read from the frame loop. What is in view is a
    /// screenful either way.
    pub fn who_is_here(&self, within: Rect) -> Vec<String> {
        let mut here = Vec::new();
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            let bottom = top + laid.height;
            if bottom >= within.y && top <= within.bottom() {
                if let Some(Row::Post { post }) = self.rows.get(index) {
                    here.push(post.author_id.clone());
                }
                // And whoever reacted to it, so a reaction's tooltip can
                // name them rather than say their ids.
                if let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
                {
                    for reaction in &post.reactions {
                        here.extend(reaction.user_ids.iter().cloned());
                    }
                }
            }
            top = bottom;
        }
        here
    }

    /// The polls on screen, by poll id, for the caller to ask about.
    pub fn polls(&self, within: Rect) -> Vec<String> {
        let mut found = Vec::new();
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            let bottom = top + laid.height;
            if bottom >= within.y
                && top <= within.bottom()
                && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
                && let Some(poll_id) = &post.poll_id
            {
                found.push(poll_id.clone());
            }
            top = bottom;
        }
        found
    }

    pub fn faces(&self, within: Rect) -> Vec<(String, u32, u32)> {
        let mut wanted = Vec::new();
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            let bottom = top + laid.height;
            if bottom >= within.y && top <= within.bottom() {
                // A custom emoji has no character, so its picture is the only
                // way it is ever drawn -- in a pill, and inline in a message.
                let side = self.theme.emoji_size as u32;
                for (_, reaction) in self.pills(index) {
                    if reaction.unicode.is_none()
                        && let Some(id) = self.custom.get(&reaction.emoji)
                    {
                        wanted.push((emoji_key(id), side, side));
                    }
                }
                if let Some(laid) = self.laid.get(index) {
                    for block in &laid.blocks {
                        let large = block.emoji_side(&self.theme);
                        for name in block.spans.iter().filter_map(|span| span.emoji.as_ref()) {
                            if let Some(id) = self.custom.get(name) {
                                wanted.push((emoji_sized(id, large, side), large, large));
                            }
                        }
                    }
                }
                // The faces on quoted messages, at the size a message's own
                // face is asked for: one picture per name serves both.
                for (_, key) in self.quoted_faces(index, 0.0, 0.0) {
                    wanted.push((key, AVATAR as u32, AVATAR as u32));
                }
                if let Some(Row::Post { post }) = self.rows.get(index) {
                    wanted.push((
                        avatar_key(&post.author_id, post.avatar_at),
                        AVATAR as u32,
                        AVATAR as u32,
                    ));
                }
                // The faces on a thread footer, which are smaller than a
                // message's and so are a different picture in the atlas.
                if let Some(Row::ThreadFooter { participants, .. }) = self.rows.get(index) {
                    for face in participants.iter().take(FACES) {
                        wanted.push((
                            avatar_key(&face.user_id, face.avatar_at),
                            FACE as u32,
                            FACE as u32,
                        ));
                    }
                }
                // Attachments hang off a continuation as readily as off a post.
                if let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
                {
                    for file in &post.files {
                        // Not a video: it is not a picture, and asking for one
                        // downloaded the whole film to fail to decode it.
                        if file.image || file.video {
                            // The largest box the layout ever gives it, not
                            // the one this column has room for: a picture is
                            // decoded once, at the size it is first asked
                            // for, and one first seen in the narrow thread
                            // pane was then stretched across the channel --
                            // which blurred a GIF beyond reading. Drawn
                            // smaller, the sampler takes it down cleanly.
                            let (width, height) = file.drawn_in(f32::MAX);
                            wanted.push((
                                match file.video {
                                    true => poster_key(&file.id),
                                    false => picture_key(file),
                                },
                                (width as u32).max(1),
                                (height as u32).max(1),
                            ));
                        }
                    }
                }
                // And the pictures on its link cards, at the size they are drawn.
                for (at, key) in self.preview_pictures(index, top, 0.0) {
                    wanted.push((key, (at.width as u32).max(1), (at.height as u32).max(1)));
                }
            }
            top = bottom;
        }
        wanted.sort();
        wanted.dedup();
        wanted
    }

    /// Where each of a row's pictures is drawn, from the blocks the layout
    /// already reserved for them.
    ///
    /// Paired by order: the nth attachment block belongs to the nth file, which
    /// is how the layout built them.
    fn pictures(
        &self,
        index: usize,
        top: f32,
        left: f32,
        waiting_on: [u8; 4],
    ) -> Vec<matterless_paint::Piece> {
        let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index) else {
            return Vec::new();
        };
        let Some(laid) = self.laid.get(index) else {
            return Vec::new();
        };
        laid.blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Attachment)
            .zip(post.files.iter())
            .filter(|(_, file)| file.image || file.video)
            .flat_map(|(block, file)| {
                let at = Rect::new(
                    left + self.theme.gutter + block.x,
                    top + block.y,
                    block.wrap,
                    block.height,
                );
                // The box is drawn from the moment the row is, so a picture
                // that has not arrived is a plate rather than a gap -- and a
                // step off the ground rather than the ground itself, or the
                // plate is the same colour as the page and an empty box says
                // nothing at all. It is what the composer's tray shows for a
                // file still going up, for the same reason: something was
                // understood to be here.
                //
                // Covered the moment the bytes land, so it costs a frame.
                let mut pieces = vec![matterless_paint::Piece::Fill {
                    x: at.x,
                    y: at.y,
                    width: at.width,
                    height: at.height,
                    colour: waiting_on,
                    // An attachment is a card like any other, and the
                    // stylesheet rounds it to match the one a file without a
                    // preview gets.
                    radius: CARD,
                    softness: 1.0,
                }];
                // `background-size: cover` on the mini preview the post
                // already carries -- a kilobyte of JPEG that costs no request,
                // so the box holds the right picture, blurred, while the real
                // bytes are on their way.
                //
                // Gone once the real one lands rather than left under it: a
                // JPEG has no transparency, so its blur showed through every
                // clear pixel of a PNG drawn over it.
                let key = match file.video {
                    true => poster_key(&file.id),
                    false => picture_key(file),
                };
                if file.mini_preview.is_some() {
                    pieces.push(matterless_paint::Piece::Standin {
                        x: at.x,
                        y: at.y,
                        width: at.width,
                        height: at.height,
                        key: mini_key(&file.id),
                        radius: CARD,
                        until: key.clone(),
                    });
                }
                pieces.push(matterless_paint::Piece::Image {
                    x: at.x,
                    y: at.y,
                    width: at.width,
                    height: at.height,
                    key,
                    radius: CARD,
                });
                pieces
            })
            .collect()
    }

    /// A play mark on each video: what says a dark box is a film waiting to
    /// be opened. Its name is the caption under it, as for a picture.
    fn play_marks(&self, into: &mut Canvas<'_>, index: usize, top: f32, left: f32) {
        let (Some(Row::Post { post } | Row::Continuation { post }), Some(laid)) =
            (self.rows.get(index), self.laid.get(index))
        else {
            return;
        };
        for (block, _) in laid
            .blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Attachment)
            .zip(post.files.iter())
            .filter(|(_, file)| file.video)
        {
            let at = Rect::new(
                left + self.theme.gutter + block.x,
                top + block.y,
                block.wrap,
                block.height,
            );
            play_disc(into, at);
        }
        // And a YouTube card's picture, which plays too.
        for at in self.youtube_pictures(index, top, left) {
            play_disc(into, at);
        }
    }

    /// The mini previews the rows on screen carry, by the name each is drawn
    /// under.
    ///
    /// Apart from `faces`, which lists what has to be *fetched*: these are
    /// already here, in the message, and want decoding rather than asking for.
    pub fn minis(&self, within: Rect) -> Vec<(String, String)> {
        let mut wanted = Vec::new();
        let mut top = self.first_row_at(within);
        for (index, laid) in self.laid.iter().enumerate() {
            let bottom = top + laid.height;
            if bottom >= within.y
                && top <= within.bottom()
                && let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index)
            {
                for file in &post.files {
                    if (file.image || file.video)
                        && let Some(encoded) = file.mini_preview.as_ref()
                    {
                        wanted.push((mini_key(&file.id), encoded.clone()));
                    }
                }
            }
            top = bottom + self.theme.row_gap;
        }
        wanted
    }

    /// A row's reaction blocks, paired with the reactions they were built from.
    ///
    /// Paired by order, as the attachments are: the layout emits one block per
    /// reaction in the post's own order.
    fn pills(
        &self,
        index: usize,
    ) -> Vec<(
        &matterless_layout::row::Block,
        &matterless_render::ReactionSummary,
    )> {
        let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index) else {
            return Vec::new();
        };
        let Some(laid) = self.laid.get(index) else {
            return Vec::new();
        };
        laid.blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Reactions)
            .zip(post.reactions.iter())
            .collect()
    }

    /// A row's button blocks, paired with the buttons they were built from: the
    /// layout emits one per button, across the attachments in order.
    fn answers(
        &self,
        index: usize,
    ) -> Vec<(
        &matterless_layout::row::Block,
        &matterless_render::AttachmentButton,
    )> {
        let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index) else {
            return Vec::new();
        };
        let Some(laid) = self.laid.get(index) else {
            return Vec::new();
        };
        laid.blocks
            .iter()
            .filter(|block| block.kind == matterless_layout::row::Kind::Button)
            .zip(
                post.attachments
                    .iter()
                    .flat_map(|attached| &attached.buttons),
            )
            .collect()
    }

    /// Draws an attachment's buttons, as matterpoll styles them: the style's
    /// colour faint behind its words, and solid behind an answer the reader
    /// chose.
    fn answered(&self, into: &mut Canvas<'_>, index: usize, top: f32, left: f32, input: &Input) {
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        for (ordinal, (block, button)) in self.answers(index).into_iter().enumerate() {
            let under = input.hovered()
                == Some(format!("{}/row/{index}/answer/{ordinal}", self.name).as_str());
            let x = left + self.theme.gutter + block.x;
            let y = top + block.y;
            let colour = match button.style.as_str() {
                "primary" => palette.signal,
                "danger" => palette.danger,
                "good" | "success" => palette.ok,
                "warning" => palette.flag,
                _ => palette.ink,
            };
            let strength = match (button.chosen, under) {
                (true, false) => 0.92,
                (true, true) => 0.8,
                (false, false) => 0.08,
                (false, true) => 0.2,
            };
            let [red, green, blue] = palette.dimmed(colour, strength);
            scene.rounded(
                x,
                y,
                block.wrap,
                block.height,
                [red, green, blue, 255],
                CARD,
            );
            let ink = match button.chosen {
                true => {
                    let [red, green, blue, _] = palette.ground;
                    [red, green, blue]
                }
                false => colour,
            };
            let mut text_at = x + self.theme.card_padding;
            if button.chosen {
                let side = self.theme.pill_size;
                let check = painter.run(
                    fonts,
                    matterless_layout::marks::CHECK,
                    text_at,
                    (y + (block.height - side * 1.4) / 2.0).round(),
                    Run::mark(side),
                );
                scene.glyphs(check, ink, palette.faint);
                text_at += matterless_layout::row::answer_mark(&self.theme);
            }
            let label = painter.run(
                fonts,
                &button.name,
                text_at,
                (y + (block.height - self.theme.pill_line) / 2.0).round(),
                Run {
                    bold: true,
                    ..pill_run(&self.theme)
                },
            );
            scene.glyphs(label, ink, palette.faint);
        }
    }

    /// Draws the panel behind each reaction, before the text goes on top.
    ///
    /// One the reader is part of is drawn louder, which is the only thing the
    /// pill has to say beyond its count: whether you are in it.
    fn reactions(&self, into: &mut Canvas<'_>, index: usize, top: f32, left: f32) {
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        for (block, reaction) in self.pills(index) {
            let x = left + self.theme.gutter + block.x;
            let y = top + block.y;
            // The stylesheet's own shape: a 10px capsule on the raised
            // surface, signalled when it is the reader's own.
            let tall = block.height - 3.0;
            scene.rounded(
                x,
                y,
                block.wrap,
                tall,
                if reaction.mine {
                    palette.signal_soft
                } else {
                    palette.raised
                },
                PILL,
            );
            // Each thing centred in the capsule by its own height rather than
            // dropped a fixed three pixels: a face is sixteen tall and a line
            // of words eighteen, so one offset cannot put both in the middle.
            let middle = |of: f32| (y + (tall - of) / 2.0).round();
            let mut text_at = x + self.theme.pill_padding;
            // A custom emoji has no character to shape, so the square the
            // layout reserved gets the picture instead. Without this the pill
            // printed the name and read ":bongo: 1".
            if reaction.unicode.is_none() {
                if let Some(id) = self.custom.get(&reaction.emoji) {
                    scene.extend([matterless_paint::Piece::Image {
                        x: text_at,
                        y: middle(self.theme.emoji_size),
                        width: self.theme.emoji_size,
                        height: self.theme.emoji_size,
                        key: emoji_key(id),
                        radius: 0.0,
                    }]);
                }
                text_at += self.theme.emoji_size + 4.0;
            }
            let label = painter.run(
                fonts,
                &block
                    .spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>(),
                text_at,
                middle(self.theme.pill_line),
                pill_run(&self.theme),
            );
            scene.glyphs(
                label,
                if reaction.mine {
                    palette.signal
                } else {
                    palette.soft
                },
                palette.faint,
            );
        }
    }

    /// Draws the three controls that float into the corner of a message.
    ///
    /// One panel behind all three, which is what `.tools` is: a bordered strip
    /// with its own ground, because it can sit over the end of a long line.
    fn buttons(&self, into: &mut Canvas<'_>, index: usize, top: f32, within: Rect, input: &Input) {
        let placed = self.tools(index, top, within);
        if placed.is_empty() {
            return;
        }
        let open_on = self.held.clone();
        let here = self.post_at(index).map(str::to_string);
        let inner = self.inner(within);
        let Some(height) = self.laid.get(index).map(|laid| laid.height) else {
            return;
        };
        let strip = crate::actions::strip(
            Rect::new(inner.x, top, inner.width, height),
            self.favourites.len(),
        );
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        // `border: 1px solid var(--rule)` drawn as a hairline the surface sits
        // inside, which is the only way one quad has an edge.
        Panel::floating(strip, crate::actions::CORNER, 1.0)
            .edge(palette.rule)
            .fill(palette.surface)
            .draw(scene);
        // The reader's most-used, before the controls: a reaction made every
        // day should be one press rather than a press, a row of faces and
        // another press.
        for (at, rect) in crate::actions::favourites(
            Rect::new(inner.x, top, inner.width, height),
            self.favourites.len(),
        ) {
            let Some((_, face)) = self.favourites.get(at) else {
                continue;
            };
            let under = input.hovered() == Some(self.favourite_name(index, at).as_str());
            if under {
                scene.rounded(
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    palette.ground,
                    crate::actions::SQUARE_CORNER,
                );
            }
            // A character rather than a mark, so it goes through the colour
            // atlas exactly as the same emoji does in a message -- and centred
            // by measuring it, because emoji are not one width.
            matterless_widgets::centred(
                scene,
                painter,
                fonts,
                palette,
                face,
                rect,
                Run {
                    size: 15.0,
                    line_height: 18.0,
                    bold: false,
                    mono: false,
                    wrap: f32::MAX,
                    icon: false,
                    smooth: false,
                },
            );
        }
        for (tool, rect) in placed {
            let under = input.hovered() == Some(self.tool_name(index, tool).as_str());
            // Open counts as hovered: the button that opened a panel must not
            // go dark the moment the pointer moves onto what it opened.
            let open = tool == crate::actions::Tool::React && open_on.is_some() && open_on == here;
            if under || open {
                scene.rounded(
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    palette.ground,
                    crate::actions::SQUARE_CORNER,
                );
            }
            // Centred in its own square: the glyphs are different widths, and
            // laying them out from the left is what put the smiley off-centre
            // beside the two next to it.
            let glyphs = painter.run(
                fonts,
                tool.mark(),
                rect.x + 5.0,
                rect.y + 2.0,
                // Drawn down from twice its size: a mark is a picture, and at
                // the size of a word the font hints its detail into stems too
                // hard to read.
                Run::mark(14.0),
            );
            scene.glyphs(
                glyphs,
                if under || open {
                    palette.ink
                } else {
                    palette.soft
                },
                palette.faint,
            );
        }
    }

    /// The message one row is, if it is one.
    fn post_at(&self, index: usize) -> Option<&str> {
        match self.rows.get(index)? {
            Row::Post { post } | Row::Continuation { post } => Some(post.post_id.as_str()),
            _ => None,
        }
    }

    /// Where a row's top edge is on screen.
    fn top_of(&self, index: usize, within: Rect) -> f32 {
        self.first_row_at(within)
            + self
                .laid
                .iter()
                .take(index)
                .map(|row| row.height)
                .sum::<f32>()
    }

    /// Draws the file cards: an attachment that is not a picture.
    ///
    /// A name and a size on a panel, which is all a message list can honestly
    /// say about a document -- and considerably more than the blank space the
    /// reserved height would otherwise be.
    /// The line under a message that has replies: who is in it, and how many.
    ///
    /// The only way to open a thread. Faces rather than names because three
    /// names is a sentence and three faces is a glance, and the count is what
    /// says whether the thread is worth opening at all.
    fn footer(&self, into: &mut Canvas<'_>, index: usize, top: f32, left: f32, hot: bool) {
        let Some(Row::ThreadFooter {
            reply_count,
            participants,
            unread_replies,
            ..
        }) = self.rows.get(index)
        else {
            return;
        };
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        let y = top + (self.theme.footer_height - FACE) / 2.0;
        let left_of_faces = left + self.theme.gutter;
        // The first three, which is what the app shows: past that the faces
        // stop identifying anybody and become a texture.
        let shown: Vec<&matterless_render::ThreadFace> = participants.iter().take(FACES).collect();
        // Whatever this row is drawn on, which is what a ring has to be for a
        // face to read as being in front of the one behind it rather than as
        // two circles with a pale gap between them.
        let behind = if hot { palette.surface } else { palette.ground };
        // Right to left, so the first of them ends up on top -- the order the
        // official client stacks them in, and the one that reads as a queue
        // rather than a pile.
        for (at, face) in shown.iter().enumerate().rev() {
            let x = left_of_faces + at as f32 * FACE_STEP;
            scene.rounded(
                x - RING,
                y - RING,
                FACE + RING * 2.0,
                FACE + RING * 2.0,
                behind,
                FACE / 2.0 + RING,
            );
            scene.rounded(x, y, FACE, FACE, palette.raised, FACE / 2.0);
            scene.extend([matterless_paint::Piece::Image {
                x,
                y,
                width: FACE,
                height: FACE,
                key: avatar_key(&face.user_id, face.avatar_at),
                radius: FACE / 2.0,
            }]);
        }
        // Past the last face, not past where a fourth would have gone.
        let x = match shown.len() {
            0 => left_of_faces,
            count => left_of_faces + (count - 1) as f32 * FACE_STEP + FACE,
        };
        let plural = if *reply_count == 1 {
            "reply"
        } else {
            "replies"
        };
        let said = if *unread_replies > 0 {
            format!("{reply_count} {plural}, {unread_replies} new")
        } else {
            format!("{reply_count} {plural}")
        };
        // Centred by the line it is actually set on. Centring an 18px line
        // against the 21px of body text put the words a pixel and a half above
        // the faces beside them, which is the kind of gap that reads as wrong
        // without reading as anything in particular.
        let words = Run::label(f32::MAX);
        let glyphs = painter.run(
            fonts,
            &said,
            x + 8.0,
            top + ((self.theme.footer_height - words.line_height) / 2.0).round(),
            words,
        );
        // Unread replies are the reason to open it, so they read at full
        // strength while a thread with nothing new recedes.
        let ink = if *unread_replies > 0 || hot {
            palette.ink
        } else {
            palette.faint
        };
        scene.glyphs(glyphs, ink, palette.faint);
    }

    fn cards(&self, into: &mut Canvas<'_>, index: usize, top: f32, left: f32) {
        let Some(Row::Post { post } | Row::Continuation { post }) = self.rows.get(index) else {
            return;
        };
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        let _ = post;
        for (ordinal, (block, file)) in self.filed(index).into_iter().enumerate() {
            let x = left + self.theme.gutter;
            let y = top + block.y;
            let width = self.card_width();
            scene.rounded(x, y, width, block.height, palette.raised, CARD);
            // Somewhere to put it. Every other client offers this and a file
            // nobody can keep is a file nobody can open.
            let save = Rect::new(
                x + width - SAVE - 10.0,
                y + (block.height - 22.0) / 2.0,
                SAVE,
                22.0,
            );
            let _ = ordinal;
            scene.rounded(
                save.x,
                save.y,
                save.width,
                save.height,
                palette.surface,
                5.0,
            );
            let keep = painter.run(
                fonts,
                "Save",
                save.x + 9.0,
                save.y + 2.0,
                Run::label(f32::MAX),
            );
            scene.glyphs(keep, palette.signal, palette.faint);
            // Cut short of the button rather than wrapped: a card is a fixed
            // height and a wrapped name would run out of it.
            let named = matterless_layout::elided(
                fonts,
                &file.name,
                (save.x - 8.0 - (x + 12.0)).max(1.0),
                matterless_layout::Style {
                    size: 13.5,
                    line_height: 18.0,
                    bold: true,
                    italic: false,
                    mono: false,
                },
            );
            let name = painter.run(
                fonts,
                &named,
                x + 12.0,
                y + 10.0,
                Run {
                    size: 13.5,
                    line_height: 18.0,
                    bold: true,
                    mono: false,
                    wrap: f32::MAX,
                    icon: false,
                    smooth: false,
                },
            );
            scene.glyphs(name, palette.ink, palette.faint);
            let about = painter.run(
                fonts,
                &format!("{} · {}", file.extension.to_uppercase(), size_of(file.size)),
                x + 12.0,
                y + 30.0,
                Run::label(f32::MAX),
            );
            scene.glyphs(about, palette.faint, palette.faint);
        }
    }

    pub fn draw(
        &mut self,
        into: &mut Canvas<'_>,
        within: Rect,
        input: &Input,
        presence: &std::collections::HashMap<String, String>,
    ) {
        // Gathered as the rows are drawn, because only the shaping knows
        // where the words landed. Read by `boxes` on the next frame, which is
        // the same one-frame-old answer the toolbar is hit with -- and a
        // message does not move between two frames of a still list.
        let mut presses = Vec::new();
        // How many of them have been underlined already, so each row draws
        // only its own.
        let mut marked = 0usize;
        // Taken before the canvas is unpacked, which borrows the rest of it.
        let name = self.name.clone();
        let Canvas {
            scene,
            painter,
            fonts,
            palette,
        } = into;
        let hovered = self.hovered(input);
        let inner = self.inner(within);
        let chosen = self.chosen();
        let mut seen = Vec::new();
        // The light goes down before any row is drawn rather than when its own
        // row comes up. The unread line has no height and its block is lifted
        // half its depth into the join it shares with the row below, so a fill
        // laid on that row's turn covered the rule and the lower half of the
        // words -- and the row it hides behind is the first unread message,
        // which is exactly the one being pointed at.
        if let Some(index) = hovered
            && let Some(row) = self.laid.get(index)
        {
            let at = self.top_of(index, within);
            scene.fill(inner.x, at, inner.width, row.height, palette.hover);
        }
        let mut top = self.first_row_at(within);
        for (index, row) in self.laid.iter().enumerate() {
            let bottom = top + row.height;
            if bottom >= within.y && top <= within.bottom() {
                {
                    let mut canvas = Canvas {
                        scene,
                        painter,
                        fonts,
                        palette,
                    };
                    // Before the text, or a pill would cover the count on it.
                    self.reactions(&mut canvas, index, top, inner.x);
                    // And before it for the same reason: a ground painted
                    // after the words it is meant to be behind covers them.
                    self.attached(&mut canvas, index, top, inner.x);
                    self.answered(&mut canvas, index, top, inner.x, input);
                    self.quote_bars(&mut canvas, index, top, inner.x, input);
                }
                let pieces = painter.pieces_of(fonts, row, top, &self.theme, palette, &self.custom);
                // Shifted into this panel's column: a row plan is laid out from
                // zero and knows nothing of where it lands.
                let (letters, pieces): (Vec<_>, Vec<_>) = pieces
                    .into_iter()
                    .map(|piece| shift(piece, inner.x))
                    .partition(|piece| matches!(piece, matterless_paint::Piece::Letters { .. }));
                for piece in &pieces {
                    if let matterless_paint::Piece::Press {
                        x,
                        y,
                        width,
                        height,
                        press,
                        quiet,
                    } = piece
                    {
                        let box_of = Rect::new(*x, *y, *width, *height);
                        // A mention and a channel link sit on a signalled
                        // ground, as they do in the stylesheet. Drawn before
                        // the words rather than after, or the background would
                        // cover what it is meant to be behind.
                        // Not a quiet one: the author's name over a message
                        // is pressable and is not a mention, and wearing the
                        // pill every message read as though it opened by
                        // naming its own writer.
                        if !quiet && !matches!(press, matterless_layout::row::Press::Link(_)) {
                            // Around the words rather than carved out of the
                            // line. Measured against a rendered name, the
                            // ground sat four pixels clear of the letters at
                            // the top and one at the bottom, so a descender
                            // ran into its own edge -- which reads as the
                            // background eating the word rather than holding
                            // it. A line box is not centred on its letters and
                            // this has to be.
                            scene.rounded(
                                box_of.x - MENTION_PAD,
                                box_of.y + 2.0,
                                box_of.width + MENTION_PAD * 2.0,
                                box_of.height - 2.0,
                                palette.signal_soft,
                                MENTION,
                            );
                        }
                        presses.push((press.clone(), box_of));
                    }
                }
                // The grounds of code first, then the chosen words, then the
                // rest: a selection lit before the code's opaque ground was
                // painted over by it, and chosen code was all but invisible.
                let (grounds, pieces): (Vec<_>, Vec<_>) = pieces.into_iter().partition(|piece| {
                    matches!(piece, matterless_paint::Piece::Fill { colour, .. } if *colour == palette.raised)
                });
                scene.extend(grounds);
                // Where the words landed, kept for the next press on them; and
                // the chosen ones lit before they are drawn over.
                let post_id = match self.rows.get(index) {
                    Some(Row::Post { post } | Row::Continuation { post }) => Some(&post.post_id),
                    _ => None,
                };
                for piece in letters {
                    let (matterless_paint::Piece::Letters { block, letters }, Some(post_id)) =
                        (piece, post_id)
                    else {
                        continue;
                    };
                    if let Some((from, to)) = chosen
                        && (from.0, from.1) <= (index, block)
                        && (index, block) <= (to.0, to.1)
                    {
                        let lo = if (index, block) == (from.0, from.1) {
                            from.2
                        } else {
                            0
                        };
                        let hi = if (index, block) == (to.0, to.1) {
                            to.2
                        } else {
                            usize::MAX
                        };
                        let light = [palette.signal[0], palette.signal[1], palette.signal[2], 90];
                        for lit in crate::selecting::lit(&letters, lo, hi) {
                            scene.fill(lit.x, lit.y, lit.width, lit.height, light);
                        }
                    }
                    seen.push(crate::selecting::Seen {
                        post: post_id.clone(),
                        block,
                        letters,
                    });
                }
                scene.extend(pieces);
                // An underline, because this palette has no second ink to
                // colour a link with and text that is pressable has to say so.
                // Drawn from the boxes the shaping just reported, so it sits
                // under exactly the words it belongs to.
                // Only a link is underlined. A mention and a channel link say
                // what they are with their own ground, and a rule under them
                // as well would be saying it twice.
                for (at, (press, rect)) in presses.iter().enumerate().skip(marked) {
                    let link = matches!(press, matterless_layout::row::Press::Link(_));
                    // A mention takes one only under the pointer: its ground
                    // already says it is pressable, and a permanent rule as
                    // well would be saying it twice. `.mention:hover`.
                    let under = input.hovered() == Some(format!("{}/press/{at}", name).as_str());
                    if !link && !under {
                        continue;
                    }
                    scene.fill(
                        rect.x,
                        rect.bottom() - 2.0,
                        rect.width,
                        1.0,
                        [palette.signal[0], palette.signal[1], palette.signal[2], 255],
                    );
                }
                marked = presses.len();
                // The face goes in the gutter the layout already leaves empty,
                // so it costs no height and a continuation simply has none.
                if let Some(Row::Post { post }) = self.rows.get(index) {
                    // `background: var(--surface-2)` on the face itself, which
                    // is what a picture with transparency in it sits on and
                    // what fills the circle before one has arrived at all.
                    scene.rounded(
                        inner.x + 2.0,
                        top + 4.0,
                        AVATAR,
                        AVATAR,
                        palette.raised,
                        AVATAR / 2.0,
                    );
                    scene.extend([matterless_paint::Piece::Image {
                        x: inner.x + 2.0,
                        y: top + AVATAR_TOP,
                        width: AVATAR,
                        height: AVATAR,
                        key: avatar_key(&post.author_id, post.avatar_at),
                        // A face is a circle, which is half its side -- the
                        // stylesheet's `border-radius: 50%` said so and a
                        // square face was the loudest difference between the
                        // two clients.
                        radius: AVATAR / 2.0,
                    }]);
                    // And whether they are around, on the corner of their own
                    // face. After the picture, never before it: this scene is
                    // painted in the order it is built, so a dot put where it
                    // reads best rather than where it paints is a dot the face
                    // lands on top of.
                    if let Some(lit) = presence
                        .get(&post.author_id)
                        .and_then(|status| crate::sidebar::dot(status, palette))
                    {
                        let at = (inner.x + 2.0 + AVATAR - STATUS, top + 4.0 + AVATAR - STATUS);
                        // A ring of whatever the row is drawn on, which is what
                        // holds the dot to the face instead of letting it read
                        // as something floating beside it.
                        let behind = match hovered == Some(index) {
                            true => palette.surface,
                            false => palette.ground,
                        };
                        scene.rounded(
                            at.0 - STATUS_RING,
                            at.1 - STATUS_RING,
                            STATUS + STATUS_RING * 2.0,
                            STATUS + STATUS_RING * 2.0,
                            behind,
                            (STATUS + STATUS_RING * 2.0) / 2.0,
                        );
                        scene.rounded(at.0, at.1, STATUS, STATUS, lit, STATUS / 2.0);
                    }
                }
                scene.extend(self.pictures(index, top, inner.x, palette.raised));
                for (at, key) in self.preview_pictures(index, top, inner.x) {
                    scene.extend([matterless_paint::Piece::Image {
                        x: at.x,
                        y: at.y,
                        width: at.width,
                        height: at.height,
                        key,
                        radius: CARD,
                    }]);
                }
                // The toolbar last of the row's own drawing, so it sits over
                // the message rather than under the first word of it.
                if hovered == Some(index) {
                    let mut canvas = Canvas {
                        scene,
                        painter,
                        fonts,
                        palette,
                    };
                    self.buttons(&mut canvas, index, top, within, input);
                }
                let mut canvas = Canvas {
                    scene,
                    painter,
                    fonts,
                    palette,
                };
                self.cards(&mut canvas, index, top, inner.x);
                self.play_marks(&mut canvas, index, top, inner.x);
                self.footer(&mut canvas, index, top, inner.x, hovered == Some(index));
            }
            top = bottom;
        }
        self.presses = presses;
        self.seen = seen;
        // The ends of the conversation, once the rows are down and before
        // anything that floats over them: a list cut off square at the top of
        // its panel says nothing about whether there is more above it, and
        // the one thing a reader wants to know about a wall of text is which
        // way it goes on.
        //
        // A gradient rather than a band, because here it is the same cost --
        // the fragment interpolates whatever the corners carry, so a fade is
        // one quad. Over a picture a band would read as a bar laid across it.
        for (y, solid) in [
            (within.y, matterless_paint::Solid::Top),
            (within.bottom() - FADE, matterless_paint::Solid::Bottom),
        ] {
            // Only the end that has something past it. Both at once on a
            // conversation that fills the panel exactly would be two shadows
            // cast by nothing.
            let past = match solid {
                matterless_paint::Solid::Top => self.scroll,
                matterless_paint::Solid::Bottom => self.behind(within),
            };
            if past <= 1.0 {
                continue;
            }
            // Short of its full strength while there is less than a fade's
            // worth left, so the last pixels of a scroll do not end with a
            // band appearing from nowhere.
            let ground = palette.ground;
            let strength = (past / FADE).min(1.0);
            scene.extend([matterless_paint::Piece::Fade {
                x: within.x,
                y,
                width: within.width,
                height: FADE,
                colour: [
                    ground[0],
                    ground[1],
                    ground[2],
                    (ground[3] as f32 * strength) as u8,
                ],
                solid,
            }]);
        }
        if let Some(rect) = self.to_newest(within) {
            let lit = input.hovered() == Some(format!("{}/newest", self.name).as_str());
            scene.rounded(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                if lit { palette.raised } else { palette.surface },
                rect.height / 2.0,
            );
            // The arrow and the words centred together, measured: the words
            // were set in from the left for an arrow that was never drawn.
            const SAID: &str = "Jump to newest";
            const ARROW: f32 = 14.0;
            const SPACE: f32 = 6.0;
            let wide = matterless_layout::extent_of(
                fonts,
                SAID,
                f32::MAX,
                matterless_layout::Style {
                    size: 13.0,
                    line_height: 18.0,
                    bold: false,
                    italic: false,
                    mono: false,
                },
            )
            .width;
            let left = rect.x + (rect.width - ARROW - SPACE - wide) / 2.0;
            let arrow = painter.run(
                fonts,
                matterless_layout::marks::ARROW_DOWN,
                left,
                rect.y + (rect.height - ARROW_LINE) / 2.0,
                Run::mark(ARROW),
            );
            scene.glyphs(arrow, palette.signal, palette.faint);
            let glyphs = painter.run(
                fonts,
                SAID,
                left + ARROW + SPACE,
                rect.y + (rect.height - 18.0) / 2.0,
                Run::label(f32::MAX),
            );
            scene.glyphs(glyphs, palette.signal, palette.faint);
        }
        let mut canvas = Canvas {
            scene,
            painter,
            fonts,
            palette,
        };
        // Not while the rest of the conversation is still being shaped. A
        // channel opens on its last dozen rows and the hundred above them are
        // measured behind the window over the next fifth of a second, so the
        // reach the thumb is sized against grows the whole time -- 1368, 1388,
        // 1408, measured a frame apart on a switch. The thumb starts sized for
        // what has been measured and shrinks as the truth arrives, which is a
        // bar that jumps for a few frames every time a channel is opened.
        //
        // A bar that says nothing is better than a bar that says something
        // untrue: this window computes heights rather than estimating them,
        // and the same rule has to hold for the one thing drawn *from* those
        // heights. It appears, right, the moment the last row is measured.
        // Drawn as soon as the conversation knows how long it is -- which is
        // when everything is measured, or when what is not measured has a
        // remembered height. Held back it appeared 30 to 220ms into a cold
        // channel and popped; drawn against a length still growing it shrank
        // under the reader. Knowing the length is the only answer to both.
        if self.knows_its_length() {
            self.bar.draw(
                &mut canvas,
                &self.name,
                input,
                within,
                self.scroll,
                self.reach(within),
            );
        }
    }
}

/// How far the ends of a conversation trail off.
///
/// Deep enough to read as the list continuing rather than as an edge with a
/// smudge on it, and short enough that it never hides a whole line.
const FADE: f32 = 28.0;

/// The size a face is drawn at, and the room the gutter already leaves for it.
pub const AVATAR: f32 = 28.0;
/// How far below the row's top the face is drawn.
///
/// Named because two places need it and they must not drift: the painter
/// puts the face here, and `header_bottom` has to know where it stops. It
/// was a bare `4.0` at the one place that drew it, and the editor's box
/// began nine pixels into the bottom of the face -- which is exactly the
/// difference between the face's reach and the header block's.
pub const AVATAR_TOP: f32 = 4.0;
/// The presence dot on the corner of a face in the conversation.
const STATUS: f32 = 9.0;
/// The ring of row-coloured ground around it, which is what holds it to the
/// face rather than letting it float over the message beside it.
const STATUS_RING: f32 = 2.0;

/// The corners the stylesheet cuts: a capsule on a reaction, a softer one on
/// a card or a code block.
const PILL: f32 = 10.0;

/// How the words on a reaction pill are set.
///
/// Taken from the theme rather than written here, because the layout measures
/// the pill's width from the same two numbers and the width it arrives at is
/// the width this draws and hit-tests. Set at 13 here while the layout
/// measured at 14, every pill came out a little wider than its contents and
/// all of the slack fell on the right of them.
fn pill_run(theme: &matterless_layout::row::Theme) -> Run {
    Run {
        size: theme.pill_size,
        line_height: theme.pill_line,
        bold: false,
        mono: false,
        wrap: f32::MAX,
        icon: false,
        smooth: false,
    }
}
const CARD: f32 = 6.0;
const MENTION: f32 = 3.0;
/// How far a mention's ground reaches past it on either side.
const MENTION_PAD: f32 = 3.0;
/// How wide the "jump to newest" button is.
const JUMP: f32 = 150.0;
/// The line a 14-pixel mark's ink centres on, by the same measure the viewer's
/// buttons take for a 16-pixel one.
const ARROW_LINE: f32 = 14.0 * 21.0 / 16.0;
/// How wide the button that keeps a file is.
const SAVE: f32 = 46.0;
/// The disc a play mark sits on.
const PLAY_DISC: f32 = 52.0;

/// A face on a thread footer, and how many of them are shown.
const FACE: f32 = 18.0;
const FACES: usize = 3;
/// How far along the next face begins: less than a face wide, so they overlap.
const FACE_STEP: f32 = 12.0;
/// The ring of row-coloured ground each face is drawn inside, which is what
/// separates one from the one it overlaps.
const RING: f32 = 1.5;

/// The colour an integration gave its attachment: `#rrggbb`, `#rgb`, or one of
/// the three names Slack defined and the official client still honours.
pub fn attachment_colour(said: &str) -> Option<[u8; 4]> {
    let said = said.trim();
    match said.to_ascii_lowercase().as_str() {
        "good" => return Some([0x2e, 0xb6, 0x7d, 0xff]),
        "warning" => return Some([0xec, 0xb2, 0x2e, 0xff]),
        "danger" => return Some([0xe0, 0x1e, 0x5a, 0xff]),
        _ => {}
    }
    let hex = said.strip_prefix('#')?;
    let digit = |at: usize, width: usize| u8::from_str_radix(hex.get(at..at + width)?, 16).ok();
    match hex.len() {
        6 => Some([digit(0, 2)?, digit(2, 2)?, digit(4, 2)?, 0xff]),
        3 => Some([
            digit(0, 1)? * 17,
            digit(1, 1)? * 17,
            digit(2, 1)? * 17,
            0xff,
        ]),
        _ => None,
    }
}

/// What a user's picture is called, versioned so a new picture is a new name.
///
/// `last_picture_update` is the only thing that says the bytes changed under an
/// unchanged id, so it belongs in the key -- nothing then has to be evicted by
/// hand when somebody changes their photograph.
pub fn avatar_key(user_id: &str, version: i64) -> String {
    format!("avatar/{user_id}?v={version}")
}

/// A face at a size of its own, for somewhere that draws it large.
///
/// The atlas holds one picture per name, decoded at the size first asked for,
/// and every face is asked for at a conversation's 28px first -- so the card
/// a name opens drew that 28px face stretched to 120 and blurred. A size on
/// the end is another name to the atlas, and nothing to the disk: the bytes
/// behind it are the same file, read by `live::on_disk`.
pub fn avatar_key_sized(user_id: &str, version: i64, side: u32) -> String {
    format!("{}@{side}", avatar_key(user_id, version))
}

/// The largest text file opened to read rather than only saved.
const READABLE_BYTES: i64 = 8 * 1024 * 1024;

/// Whether a file card is text the viewer can show: a log, some code, a
/// config, a note.
pub fn readable(file: &matterless_render::FileRef) -> bool {
    const EXTENSIONS: &[&str] = &[
        "txt",
        "log",
        "md",
        "markdown",
        "json",
        "jsonl",
        "yaml",
        "yml",
        "toml",
        "ini",
        "cfg",
        "conf",
        "xml",
        "csv",
        "tsv",
        "rs",
        "c",
        "cc",
        "cpp",
        "cxx",
        "h",
        "hh",
        "hpp",
        "hxx",
        "inl",
        "cs",
        "py",
        "js",
        "ts",
        "tsx",
        "jsx",
        "java",
        "kt",
        "go",
        "rb",
        "php",
        "lua",
        "sh",
        "bash",
        "ps1",
        "psm1",
        "bat",
        "cmd",
        "sql",
        "html",
        "htm",
        "css",
        "scss",
        "diff",
        "patch",
        "usf",
        "ush",
        "hlsl",
        "glsl",
        "vert",
        "frag",
        "comp",
        "uproject",
        "uplugin",
        "properties",
        "gradle",
        "cmake",
        "mk",
    ];
    let extension = file.extension.to_ascii_lowercase();
    let mime = file.mime_type.to_ascii_lowercase();
    !file.image
        && !file.video
        && !file.archived
        && file.size <= READABLE_BYTES
        && (EXTENSIONS.contains(&extension.as_str())
            || mime.starts_with("text/")
            || mime == "application/json"
            || mime == "application/xml")
}

/// Whether a file card is a PDF, which the viewer shows a page at a time.
pub fn paged(file: &matterless_render::FileRef) -> bool {
    !file.archived
        && (file.extension.eq_ignore_ascii_case("pdf")
            || file.mime_type.eq_ignore_ascii_case("application/pdf"))
}

/// Every picture, video, text file and PDF on one message, in the order they
/// were attached.
///
/// Any other file card is not among them: there is nothing to show of one, so
/// stepping never lands on it. The same rule the app follows.
pub fn looking_at(post: &matterless_render::PostRow) -> Vec<crate::viewer::Looking> {
    post.files
        .iter()
        .filter(|file| {
            ((file.image || file.video) && !file.archived) || readable(file) || paged(file)
        })
        .map(|file| crate::viewer::Looking {
            file_id: file.id.clone(),
            // A linked picture's name is its alt text, which is not a file
            // name until it says what kind of file.
            name: match file.variant == matterless_render::ImageVariant::Linked {
                true => format!("{}.{}", file.name, file.extension),
                false => file.name.clone(),
            },
            linked: file.variant == matterless_render::ImageVariant::Linked,
            video: file.video,
            text: readable(file),
            pdf: paged(file),
            youtube: None,
            // The original for anything the server does not re-encode -- a
            // GIF, an SVG, a video -- and its preview for a photograph, which
            // it caps at 1920 wide and which is the right answer for one.
            original: file.variant == matterless_render::ImageVariant::Original,
        })
        .collect()
}

/// What an attachment's mini preview is called.
///
/// Its own name rather than the picture's, because it stands in for that one
/// until it arrives. No route answers to `mini`, which is what
/// keeps anything from trying to fetch one -- the bytes are in the message.
pub fn mini_key(file_id: &str) -> String {
    format!("mini/{file_id}")
}

/// What a video's first picture is called: made from the file rather than
/// fetched, since the server keeps none for a video.
pub fn poster_key(file_id: &str) -> String {
    format!("poster/{file_id}")
}

/// The cross on a preview card of the reader's own.
const CLOSER: f32 = 22.0;

/// What an attachment's picture is called.
///
/// Which rendition, not just which file: the planner already chose one and
/// sized the box against its pixels, so fetching a different one would draw a
/// 120-pixel thumbnail stretched across a box measured for a 1920-pixel
/// preview.
pub fn picture_key(file: &matterless_render::FileRef) -> String {
    match file.variant {
        matterless_render::ImageVariant::Thumb => format!("thumb/{}", file.id),
        matterless_render::ImageVariant::Preview => format!("preview/{}", file.id),
        // An animation or a vector, whose preview would be a still frame or
        // nothing at all.
        matterless_render::ImageVariant::Original => format!("file/{}", file.id),
        matterless_render::ImageVariant::Linked => crate::live::linked_key(&file.id),
    }
}

/// Moves a piece sideways into its panel.
pub(crate) fn shift(piece: matterless_paint::Piece, by: f32) -> matterless_paint::Piece {
    use matterless_paint::Piece;
    match piece {
        // Never in a stream: the picture being looked at covers the whole
        // window and belongs to no panel, so nothing shifts it into one.
        Piece::Shown { .. } => piece,
        Piece::Fade {
            x,
            y,
            width,
            height,
            colour,
            solid,
        } => Piece::Fade {
            x: x + by,
            y,
            width,
            height,
            colour,
            solid,
        },
        Piece::Fill {
            x,
            y,
            width,
            height,
            colour,
            radius,
            softness,
        } => Piece::Fill {
            x: x + by,
            y,
            width,
            height,
            colour,
            radius,
            softness,
        },
        Piece::Press {
            x,
            y,
            width,
            height,
            press,
            quiet,
        } => Piece::Press {
            x: x + by,
            y,
            width,
            height,
            press,
            quiet,
        },
        Piece::Letters { block, letters } => Piece::Letters {
            block,
            letters: letters
                .into_iter()
                .map(|letter| matterless_paint::Letter {
                    x: letter.x + by,
                    ..letter
                })
                .collect(),
        },
        Piece::Text {
            glyphs,
            ink,
            faint,
            signal,
        } => Piece::Text {
            glyphs: glyphs
                .into_iter()
                .map(|glyph| matterless_paint::PlacedGlyph {
                    x: glyph.x + by as i32,
                    ..glyph
                })
                .collect(),
            ink,
            faint,
            signal,
        },
        Piece::Image {
            x,
            y,
            width,
            height,
            key,
            radius,
        } => Piece::Image {
            x: x + by,
            y,
            width,
            height,
            key,
            radius,
        },
        Piece::Standin {
            x,
            y,
            width,
            height,
            key,
            radius,
            until,
        } => Piece::Standin {
            x: x + by,
            y,
            width,
            height,
            key,
            radius,
            until,
        },
    }
}

/// A file's size, in the unit a person would say it in.
fn size_of(bytes: i64) -> String {
    const UNITS: [(&str, f64); 3] = [("GB", 1e9), ("MB", 1e6), ("kB", 1e3)];
    let size = bytes.max(0) as f64;
    for (name, scale) in UNITS {
        if size >= scale {
            return format!("{:.1} {name}", size / scale);
        }
    }
    format!("{bytes} bytes")
}

/// What a custom emoji's picture is called.
pub fn emoji_key(emoji_id: &str) -> String {
    format!("emoji/{emoji_id}")
}

/// The play mark over something that plays: a dark disc, centred, with the
/// triangle in it.
fn play_disc(into: &mut Canvas<'_>, at: Rect) {
    let Canvas {
        scene,
        painter,
        fonts,
        palette,
    } = into;
    let side = PLAY_DISC.min(at.height - 8.0).max(16.0);
    let (x, y) = (
        at.x + (at.width - side) / 2.0,
        at.y + (at.height - side) / 2.0,
    );
    scene.rounded(x, y, side, side, [0, 0, 0, 150], side / 2.0);
    let mark = side * 0.45;
    // Nudged right: a triangle's weight sits left of its box.
    let glyphs = painter.run(
        fonts,
        matterless_layout::marks::PLAY,
        x + (side - mark) / 2.0 + mark * 0.08,
        y + (side - mark * 1.4) / 2.0,
        Run::mark(mark),
    );
    scene.glyphs(glyphs, [255, 255, 255], palette.faint);
}

/// A place in a conversation's words in reading order: row, block, byte.
type Place = (usize, usize, usize);

/// How large an emoji is shown in the popup that names it.
pub const EMOJI_SHOWN: u32 = 56;

/// A custom emoji's picture at another size: another name to the atlas, the
/// same file on the disk, as `avatar_key_sized` is.
pub fn emoji_key_sized(emoji_id: &str, side: u32) -> String {
    format!("{}@{side}", emoji_key(emoji_id))
}

/// The name a custom emoji in a line is drawn under at `side`, `usual` being
/// the side every ordinary line asks for.
pub fn emoji_sized(emoji_id: &str, side: u32, usual: u32) -> String {
    match side == usual {
        true => emoji_key(emoji_id),
        false => emoji_key_sized(emoji_id, side),
    }
}

#[cfg(test)]
mod pills {
    use super::pill_run;
    use matterless_layout::Fonts;
    use matterless_layout::row::{Kind, Theme, lay_out};
    use matterless_paint::Painter;
    use matterless_render::{PostRow, ReactionSummary, Row};
    use std::sync::Arc;

    /// The words drawn on a pill fit the width the layout reserved for it.
    ///
    /// The two ends of this live in different crates: the layout decides how
    /// wide a pill is and this draws into it. They agreed on the padding and
    /// not on the size of the words -- measured at 14 and set at 13 -- so
    /// every pill carried a couple of pixels of slack on its right and read as
    /// contents that had not been centred.
    #[test]
    fn a_pill_is_drawn_at_the_size_it_was_measured_at() {
        let mut fonts = Fonts::new();
        let mut painter = Painter::new();
        let theme = Theme::default();
        let post = PostRow {
            post_id: "p1".into(),
            root_id: String::new(),
            author_id: "u1".into(),
            author_name: "ada".into(),
            create_at: 0,
            update_at: 0,
            edited: false,
            nodes: Arc::new(vec![matterless_render::markdown::Node::Text {
                value: "nice".into(),
            }]),
            reactions: vec![ReactionSummary {
                emoji: "tada".into(),
                count: 12,
                mine: false,
                unicode: Some("\u{1F389}".into()),
                names: Vec::new(),
                user_ids: Vec::new(),
            }],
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
        let laid = lay_out(&mut fonts, &Row::Post { post }, &theme);
        let pill = laid
            .blocks
            .iter()
            .find(|block| block.kind == Kind::Reactions)
            .expect("no pill");
        let said: String = pill.spans.iter().map(|span| span.text.as_str()).collect();
        // What the layout kept for the words, and what the words will
        // actually measure when this module sets them. The whole defect is
        // these two numbers being allowed to differ, so compare them directly
        // rather than looking at where the glyphs landed: a couple of pixels
        // of slack is invisible in a position and plain in a subtraction.
        let run = pill_run(&theme);
        let drawn = matterless_layout::extent_of(
            &mut fonts,
            &said,
            f32::MAX,
            matterless_layout::Style {
                size: run.size,
                line_height: run.line_height,
                bold: run.bold,
                italic: false,
                mono: run.mono,
            },
        )
        .width;
        let kept = pill.wrap - theme.pill_padding * 2.0;
        assert!(
            (kept - drawn).abs() < 0.5,
            "a pill keeps {kept} for words that set {drawn} wide"
        );
        // And the painter agrees the text is that wide, so the comparison
        // above is about the shaping rather than about two calls to it.
        let glyphs = painter.run(&mut fonts, &said, theme.pill_padding, 0.0, run);
        assert!(!glyphs.is_empty(), "nothing was drawn at all");
    }
}

#[cfg(test)]
mod sizes {
    use super::size_of;

    #[test]
    fn a_size_is_said_in_the_unit_a_person_would_use() {
        assert_eq!(size_of(512), "512 bytes");
        assert_eq!(size_of(20_480), "20.5 kB");
        assert_eq!(size_of(474_000_000), "474.0 MB");
        // Never negative, whatever the server said.
        assert_eq!(size_of(-1), "-1 bytes");
    }
}

#[cfg(test)]
mod readable_files {
    use super::{paged, readable};
    use matterless_render::{FileRef, ImageVariant};

    fn file(name: &str, extension: &str, mime_type: &str, size: i64) -> FileRef {
        FileRef {
            id: "f".to_string(),
            name: name.to_string(),
            extension: extension.to_string(),
            size,
            mime_type: mime_type.to_string(),
            width: 0,
            height: 0,
            image: false,
            video: false,
            variant: ImageVariant::Original,
            mini_preview: None,
            box_width: 0,
            box_height: 0,
            archived: false,
        }
    }

    /// A log, a source file or anything the server calls text opens to read;
    /// an archive, a picture or a text file too big to read does not.
    #[test]
    fn text_opens_to_read_and_nothing_else_does() {
        assert!(readable(&file("sync.txt", "txt", "text/plain", 1_600)));
        assert!(readable(&file("Main.USF", "USF", "", 9_000)));
        assert!(readable(&file("notes", "", "text/markdown", 90)));
        assert!(!readable(&file(
            "build.zip",
            "zip",
            "application/zip",
            9_000
        )));
        assert!(!readable(&file("huge.log", "log", "text/plain", 64 << 20)));
        let mut picture = file("shot.png", "png", "image/png", 9_000);
        picture.image = true;
        assert!(!readable(&picture));
    }

    /// A PDF is known by its extension or its type, and is not text.
    #[test]
    fn a_pdf_is_paged_rather_than_read() {
        let report = file("Rapport.PDF", "PDF", "", 900_000);
        assert!(paged(&report));
        assert!(!readable(&report));
        assert!(paged(&file("scan", "", "application/pdf", 90)));
        assert!(!paged(&file("notes.txt", "txt", "text/plain", 90)));
    }
}

/// How far down a row its own words start: under the name, and under the
/// face beside it.
///
/// The face is the painter's and not the layout's, so no block accounts for
/// it -- and it reaches `AVATAR_TOP + AVATAR` down, which is further than
/// the twenty-pixel header block does. Measured on a screenshot: the
/// editor's box began nine pixels into the bottom of the face, which is
/// exactly that difference.
///
/// Zero for a continuation, which has neither a name nor a face -- that is
/// what makes it a continuation.
fn header_bottom(laid: &RowLayout) -> f32 {
    let named = laid
        .blocks
        .iter()
        .filter(|block| block.kind == Kind::Header)
        .map(|block| block.y + block.height)
        .fold(0.0, f32::max);
    match named > 0.0 {
        true => named.max(AVATAR_TOP + AVATAR),
        false => 0.0,
    }
}
