//! The row plan: Rust decides what the message list contains, Svelte maps over it.
//!
//! The instinct is to ship posts to the frontend and let it group them, insert
//! date separators and render markdown. That puts per-frame logic in JavaScript
//! and makes row heights unknowable until mount. Inverted, this crate emits a
//! **flat array of typed rows** -- already filtered, grouped, separated and
//! parsed -- and the shell renders one component per row kind with no decisions
//! of its own.
//!
//! Consequences worth stating:
//!
//! * Rows are measurable before mount, so the virtualiser gets a real height
//!   cache instead of guesses.
//! * Re-rendering one post touches one row rather than re-deciding the list.
//! * **With collapsed threads on, a reply is not in the channel stream at all.**
//!   Phase 0 measured this account at `collapsed_reply_threads: on` with 84% of
//!   posts being replies, so a flat list is not a simplification to refine
//!   later -- it is a different data model. The stream is roots plus footers.
//!
//! Nothing here formats a date or a time: the plan carries raw server
//! milliseconds and an epoch day, and the shell formats with the viewer's
//! locale. Keeping locale out of Rust is deliberate.

pub mod emoji;
mod emoji_categories;
mod emoji_table;
pub mod markdown;
pub mod pending;

use markdown::Node;
use matterless_core::model::{Post, ThreadMode, Timestamp};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Consecutive posts by one author inside this window collapse into a
/// continuation row. Matches the webapp's five minutes.
pub const DEFAULT_COLLAPSE_WINDOW_MS: i64 = 5 * 60 * 1000;
const MS_PER_DAY: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReactionSummary {
    pub emoji: String,
    pub count: usize,
    /// Whether the viewer is among them, so the shell can show it pressed.
    pub mine: bool,
    /// The character for a standard emoji, from the same table message bodies
    /// use.
    ///
    /// Resolved here rather than in the shell because it was resolved in both:
    /// a second, shorter table over there rendered `:pray:` as its name while
    /// the same emoji in a sentence came out as a character.
    pub unicode: Option<String>,
    /// Everyone who reacted, in the order they did, resolved to names -- the
    /// viewer appears as "You".
    ///
    /// All of them, not a sample: the official client names every reactor, and
    /// on a post with 48 of them "and 40 others" answers none of the question
    /// the tooltip exists for. They cost nothing to resolve here -- the plan
    /// already hydrates every reactor's name so the pill can be labelled at
    /// all.
    pub names: Vec<String>,
    /// Who those are, in the same order: a name the store did not have is the
    /// id itself, and the window asks who that is.
    pub user_ids: Vec<String>,
}

/// Everybody who reacted to these posts: named with the authors, or a
/// reaction's tooltip reads as a list of ids.
pub fn reactors(posts: &[Post]) -> impl Iterator<Item = String> + '_ {
    posts
        .iter()
        .flat_map(|post| post.metadata.reactions.iter())
        .map(|reaction| reaction.user_id.clone())
}

/// Whoever wrote the messages these posts quote: named with the authors, or
/// a quoted card is headed by an id.
pub fn quoted_authors(posts: &[Post]) -> impl Iterator<Item = String> + '_ {
    posts
        .iter()
        .flat_map(|post| post.metadata.embeds.iter())
        .filter(|embed| embed.embed_type == "permalink")
        .filter_map(|embed| {
            embed
                .data
                .pointer("/post/user_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
}

/// A preview drawn under a message.
///
/// Two shapes, so an enum rather than one struct with half its fields empty:
/// a page preview is a card, and a permalink preview is a quoted message.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Preview {
    /// A fetched page: what the server's OpenGraph pass found.
    Page {
        url: String,
        title: String,
        description: String,
        site_name: String,
        /// Absent when the page offered no image, or offered one with no usable
        /// URL.
        image: Option<PreviewImage>,
    },
    /// Another message, quoted in place.
    Permalink {
        post_id: String,
        channel_id: String,
        /// Where it was said. A direct message is labelled by its *kind*: its
        /// `channel_display_name` comes back empty, and its name is the
        /// `id__id` pair.
        channel_label: String,
        author_name: String,
        /// Who said it, and which of their pictures, for the face on the card.
        author_id: String,
        author_avatar_at: Timestamp,
        create_at: Timestamp,
        /// The quoted message, parsed the same way any other body is.
        nodes: Vec<Node>,
        /// What was attached to it: the card is the message, and a quote of a
        /// screenshot with its words but not the screenshot is half of one.
        files: Vec<FileRef>,
    },
}

/// A preview image, with the box it is drawn in.
///
/// Sized here for the same reason attachments are: the virtualiser reserves a
/// row's height before it mounts, and an image whose size only became known
/// when it loaded would make every estimate below it wrong.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PreviewImage {
    pub url: String,
    pub width: i32,
    pub height: i32,
}

/// The prop that says a post's author removed its link preview, and the value
/// that means it: what the web client writes, so either client's removal holds
/// in the other.
pub const REMOVE_LINK_PREVIEW: &str = "remove_link_preview";

/// The largest a preview image is drawn.
const PREVIEW_BOX: (i32, i32) = (400, 220);

/// Previews for a post, in the order the server listed them.
fn previews_of(post: &Post, options: &PlanOptions) -> Vec<Preview> {
    // Its author took it away, which the web client records on the post itself
    // so it is gone for everybody.
    if post
        .props
        .get(REMOVE_LINK_PREVIEW)
        .and_then(|value| value.as_str())
        == Some("true")
    {
        return Vec::new();
    }
    post.metadata
        .embeds
        .iter()
        .filter_map(|embed| match embed.embed_type.as_str() {
            "opengraph" => page_preview(embed),
            "permalink" => permalink_preview(embed, options),
            // A bare `link` embed is `{type, url}` and nothing else: the server
            // fetched no metadata for it, so a card would repeat the URL that
            // is already in the message.
            _ => None,
        })
        .collect()
}

fn page_preview(embed: &matterless_core::model::Embed) -> Option<Preview> {
    let data = embed.data.as_object()?;
    let text = |key: &str| {
        data.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let title = text("title");
    let description = text("description");
    // Nothing worth a card: no title and no description is just a URL.
    if title.is_empty() && description.is_empty() {
        return None;
    }

    let image = data
        .get("images")
        .and_then(serde_json::Value::as_array)
        .and_then(|images| images.first())
        .and_then(|image| image.as_object())
        .and_then(|image| {
            // `secure_url` first: it is the https one where a page offers both.
            let url = ["secure_url", "url"]
                .iter()
                .filter_map(|key| image.get(*key).and_then(serde_json::Value::as_str))
                .find(|found| !found.is_empty())?
                .to_string();
            // The dimensions arrive as strings on this server ("1200"), which
            // is why they are parsed rather than read as numbers.
            let number = |key: &str| -> i32 {
                image
                    .get(key)
                    .map(|value| match value {
                        serde_json::Value::String(text) => text.parse().unwrap_or(0),
                        other => other.as_i64().unwrap_or(0) as i32,
                    })
                    .unwrap_or(0)
            };
            let (width, height) = fit_box(number("width"), number("height"), PREVIEW_BOX);
            Some(PreviewImage { url, width, height })
        });

    Some(Preview::Page {
        url: embed.url.clone(),
        title,
        description,
        site_name: text("site_name"),
        image,
    })
}

fn permalink_preview(
    embed: &matterless_core::model::Embed,
    options: &PlanOptions,
) -> Option<Preview> {
    let data = embed.data.as_object()?;
    let quoted: Post = serde_json::from_value(data.get("post")?.clone()).ok()?;
    if quoted.delete_at != 0 {
        return None;
    }

    let channel_type = data
        .get("channel_type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let display_name = data
        .get("channel_display_name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let channel_label = match (channel_type, display_name) {
        // Same rule as a toast title: a direct message is labelled by its kind,
        // because its display name is empty and its name is a pair of ids.
        ("D", _) => "Direct message".to_string(),
        ("G", "") => "Group message".to_string(),
        (_, "") => String::new(),
        (_, named) => named.to_string(),
    };

    Some(Preview::Permalink {
        author_avatar_at: options
            .author_avatars
            .get(&quoted.user_id)
            .copied()
            .unwrap_or(0),
        author_id: quoted.user_id.clone(),
        author_name: options
            .author_names
            .get(&quoted.user_id)
            .cloned()
            .unwrap_or_else(|| quoted.user_id.clone()),
        create_at: quoted.create_at,
        channel_id: quoted.channel_id.clone(),
        channel_label,
        // Parsed here rather than looked up in `options.parsed`: a quoted post
        // is not one of the page's own, so it was never in that map.
        nodes: markdown::parse(&quoted.message),
        files: files_of(&quoted, options),
        post_id: quoted.id,
    })
}

/// One attachment on a post, resolved for display.
///
/// The layout box is computed here rather than in CSS because the virtualiser
/// learns a height per row kind and reserves it before the row exists: an image
/// whose size only becomes known when its bytes arrive would make every
/// estimate wrong and the scroll position jump when it loaded.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileRef {
    pub id: String,
    pub name: String,
    pub extension: String,
    pub size: i64,
    pub mime_type: String,
    /// The file's own pixels; zero for anything that is not an image.
    pub width: i32,
    pub height: i32,
    /// Renders inline as a picture rather than as a card.
    pub image: bool,
    /// Plays inline rather than being offered as a download.
    pub video: bool,
    /// Which of the server's three renditions to draw.
    pub variant: ImageVariant,
    /// The ~1 KB base64 JPEG from the post's metadata, shown blurred until the
    /// real bytes arrive. Costs no request, so there is no reason not to.
    pub mini_preview: Option<String>,
    /// The box the image is drawn in: never larger than the chosen variant's
    /// own pixels, so nothing is ever upscaled.
    pub box_width: i32,
    pub box_height: i32,
    /// The bytes are gone from the server's storage.
    pub archived: bool,
}

/// Which rendition of a file to ask the server for.
///
/// Sizes measured against a live server, not assumed:
/// a thumbnail is capped at 120x100 and a preview at 1920 wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageVariant {
    /// `/files/{id}/thumbnail` -- at most 120x100, a few kilobytes.
    Thumb,
    /// `/files/{id}/preview` -- at most 1920 wide, re-encoded as JPEG.
    Preview,
    /// `/files/{id}` -- the file as uploaded. The only honest choice for an
    /// animation or a vector, whose "preview" would be a still frame or
    /// nothing at all.
    Original,
    /// A picture the message's text links to, from its own host: the file's
    /// id is its URL. What Mattermost's GIF picker posts.
    Linked,
}

/// The largest a lone inline image is drawn.
const IMAGE_BOX: (i32, i32) = (420, 350);

/// The server's thumbnail ceiling. Measured: 1899x1052 comes back 120x66,
/// 3072x4096 as 75x100, 52x107 as 49x100 -- so 120 wide by 100 tall, and never
/// upscaled.
const THUMB_BOX: (i32, i32) = (120, 100);

/// How the post as a whole wants its attachments drawn.
///
/// Passed in rather than inferred per file because the decision is about the
/// post: one image gets room and resolution, several get a compact row of
/// thumbnails at their true size.
#[derive(Debug, Clone, Copy)]
pub struct FileLayout {
    /// This post carries more than one image, so they are drawn as a row of
    /// thumbnails rather than one large picture.
    pub gallery: bool,
    /// Draw a lone image from the file as uploaded instead of the server's
    /// preview rendition. The reader's choice: it is sharper on a large screen
    /// and it is also several megabytes.
    pub full_res: bool,
    /// The server's `EnableSVGs`. False here, so an SVG attachment is drawn as
    /// a file card rather than inline.
    pub allow_svg: bool,
    /// The viewer's `devicePixelRatio`.
    ///
    /// A 120x100 thumbnail drawn in a 120x100 CSS box on a 1.25 ratio display
    /// is a 25% upscale, which is exactly the blur this is here to avoid: the
    /// box is divided by the ratio so one image pixel covers at least one
    /// device pixel.
    pub pixel_ratio: f32,
}

impl Default for FileLayout {
    fn default() -> Self {
        Self {
            gallery: false,
            full_res: false,
            allow_svg: false,
            pixel_ratio: 1.0,
        }
    }
}

impl FileRef {
    /// Resolves one for display. Public because the composer's tray shows an
    /// uploaded file the same way the message list shows an attached one, and
    /// there should not be two answers to "how big is this drawn".
    pub fn from_info(file: &matterless_core::model::FileInfo, layout: FileLayout) -> Self {
        let vector = file.mime_type == "image/svg+xml";
        let image = is_a_picture(file)
            // An SVG is a picture here only if the server allows it: `EnableSVGs`
            // is false on this one, and it is false because an SVG is a document
            // that can carry script and external references. The official client
            // shows a file card instead.
            && (!vector || layout.allow_svg);
        // A GIF's thumbnail is a still frame and an SVG has neither thumbnail
        // nor preview, so both want the file itself however big it is.
        let rendered = !matches!(file.mime_type.as_str(), "image/gif" | "image/svg+xml");

        let video = !file.archived && playable(file);

        let variant = match (rendered, layout.gallery, layout.full_res) {
            (false, _, _) => ImageVariant::Original,
            (true, true, _) => ImageVariant::Thumb,
            (true, false, true) => ImageVariant::Original,
            (true, false, false) => ImageVariant::Preview,
        };

        // Two decisions, and they used to be one: *which* rendition to fetch,
        // and how big to draw it. A GIF must fetch the original -- its
        // thumbnail is a still frame -- and a video plays the file itself, but
        // in a gallery both should still be drawn thumbnail-sized like
        // everything beside them. So the box comes from the layout, and only
        // the pixel-ratio trim comes from the variant.
        let (box_width, box_height) = if layout.gallery {
            let (natural_width, natural_height) = fit_box(file.width, file.height, THUMB_BOX);
            if matches!(variant, ImageVariant::Thumb) {
                // Only a fetched thumbnail has a pixel budget to divide the box
                // down to; anything drawn from the original does not.
                for_ratio(natural_width, natural_height, layout.pixel_ratio)
            } else {
                (natural_width, natural_height)
            }
        } else {
            // A preview is at least 1920 wide and an original is whatever was
            // uploaded, so both are larger than the box for anything but a small
            // image -- and `fit_box` never upscales a small one.
            fit_box(file.width, file.height, IMAGE_BOX)
        };
        // A video carries no size in its metadata, and a box of nothing drew
        // nothing at all: it gets the shape most videos are. As a large one,
        // since `fit_box` never enlarges: 16 by 9 drew a 16 by 9 pixel video.
        let (box_width, box_height) = match video && box_width == 0 {
            true => match layout.gallery {
                true => fit_box(1600, 900, THUMB_BOX),
                false => fit_box(1600, 900, IMAGE_BOX),
            },
            false => (box_width, box_height),
        };

        Self {
            id: file.id.clone(),
            name: file.name.clone(),
            extension: file.extension.clone(),
            size: file.size,
            mime_type: file.mime_type.clone(),
            width: file.width,
            height: file.height,
            image,
            video,
            variant,
            mini_preview: file.mini_preview.clone(),
            box_width,
            box_height,
            archived: file.archived,
        }
    }
}

impl FileRef {
    /// The box this is actually drawn in, given the column it lands in.
    ///
    /// `box_width` and `box_height` are worked out against `IMAGE_BOX`, which
    /// is wider than a column that has had to make room for something: open a
    /// thread and the channel loses half its width. The width was clamped to
    /// what was left and the height was taken as it stood, which is not a
    /// smaller picture but a flatter one -- measured on a screenshot, 444x95
    /// became 279x95 the moment the thread pane opened.
    ///
    /// So both sides move together. Here rather than at either end of the
    /// journey, because the layout reserves the height and the atlas decodes
    /// to the width, and a picture whose reserved box and decoded size
    /// disagree is either stretched into its block or leaves a gap under it.
    pub fn drawn_in(&self, room: f32) -> (f32, f32) {
        let width = self.box_width.max(0) as f32;
        let height = self.box_height.max(0) as f32;
        if width <= 0.0 || width <= room {
            return (width, height);
        }
        // Never to nothing: a picture in a column too narrow to show it is
        // still a row of the conversation, and a block of no height is a
        // press that lands on the message behind it.
        (room, (height * room / width).max(1.0))
    }
}

/// Every attachment on a post, laid out as the post as a whole calls for.
fn files_of(post: &Post, options: &PlanOptions) -> Vec<FileRef> {
    // Everything that draws at its own size rather than as a card, which is what
    // decides whether one of them gets the room or they share it. A player
    // counts: two videos stacked full width push the next post off the screen
    // exactly as two pictures would.
    let inline = post
        .metadata
        .files
        .iter()
        .filter(|file| is_a_picture(file) || (!file.archived && playable(file)))
        .count();
    let layout = FileLayout {
        // One gets the room; several get a row of thumbnails, which is both more
        // compact and sharper than several stretched ones.
        gallery: inline > 1,
        full_res: options.full_res,
        allow_svg: options.allow_svg,
        pixel_ratio: options.pixel_ratio,
    };
    post.metadata
        .files
        .iter()
        .map(|file| FileRef::from_info(file, layout))
        .collect()
}

/// The pictures a message's text links to that the server measured, in the
/// order they appear. Only those: the size is what lets the row reserve its
/// height, and a URL the server did not look at is not fetched from here.
fn linked_pictures(nodes: &[markdown::Node], post: &Post) -> Vec<FileRef> {
    fn walk<'a>(nodes: &'a [markdown::Node], into: &mut Vec<(&'a str, &'a str)>) {
        for node in nodes {
            match node {
                markdown::Node::Image { url, alt } => into.push((url, alt)),
                // A plain link to a picture is drawn too, its words kept.
                markdown::Node::Link { href, children } => {
                    into.push((href, ""));
                    walk(children, into);
                }
                markdown::Node::Emphasis { children }
                | markdown::Node::Strong { children }
                | markdown::Node::Strike { children }
                | markdown::Node::Paragraph { children }
                | markdown::Node::Heading { children, .. }
                | markdown::Node::Blockquote { children } => walk(children, into),
                markdown::Node::List { items, .. } => {
                    for item in items {
                        walk(item, into);
                    }
                }
                _ => {}
            }
        }
    }
    if post.metadata.images.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    walk(nodes, &mut found);
    let mut seen = std::collections::HashSet::new();
    found
        .into_iter()
        .filter(|(url, _)| url.starts_with("https://") && seen.insert(*url))
        .filter_map(|(url, alt)| {
            let measured = post.metadata.images.get(url)?;
            if measured.width <= 0 || measured.height <= 0 {
                return None;
            }
            let (box_width, box_height) = fit_box(measured.width, measured.height, IMAGE_BOX);
            Some(FileRef {
                id: url.to_string(),
                name: alt.to_string(),
                extension: measured.format.clone(),
                size: 0,
                mime_type: format!("image/{}", measured.format),
                width: measured.width,
                height: measured.height,
                image: true,
                video: false,
                variant: ImageVariant::Linked,
                mini_preview: None,
                box_width,
                box_height,
                archived: false,
            })
        })
        .collect()
}

/// The text without the pictures drawn below it: a paragraph that held only a
/// picture goes, and one left ending in a line break loses the break.
fn without_pictures(
    nodes: &[markdown::Node],
    urls: &std::collections::HashSet<&str>,
) -> Vec<markdown::Node> {
    use markdown::Node;
    let blank = |node: &Node| match node {
        Node::SoftBreak | Node::HardBreak => true,
        Node::Text { value } => value.trim().is_empty(),
        _ => false,
    };
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        let kept = match node {
            Node::Image { url, .. } if urls.contains(url.as_str()) => None,
            Node::Paragraph { children } => {
                let mut children = without_pictures(children, urls);
                while children.last().is_some_and(blank) {
                    children.pop();
                }
                while children.first().is_some_and(blank) {
                    children.remove(0);
                }
                (!children.is_empty()).then_some(Node::Paragraph { children })
            }
            Node::Link { href, children } => {
                let children = without_pictures(children, urls);
                (!children.is_empty()).then(|| Node::Link {
                    href: href.clone(),
                    children,
                })
            }
            Node::Emphasis { children } => Some(Node::Emphasis {
                children: without_pictures(children, urls),
            }),
            Node::Strong { children } => Some(Node::Strong {
                children: without_pictures(children, urls),
            }),
            Node::Strike { children } => Some(Node::Strike {
                children: without_pictures(children, urls),
            }),
            Node::Heading { level, children } => Some(Node::Heading {
                level: *level,
                children: without_pictures(children, urls),
            }),
            Node::Blockquote { children } => Some(Node::Blockquote {
                children: without_pictures(children, urls),
            }),
            Node::List { ordered, items } => Some(Node::List {
                ordered: *ordered,
                items: items
                    .iter()
                    .map(|item| without_pictures(item, urls))
                    .collect(),
            }),
            other => Some(other.clone()),
        };
        out.extend(kept);
    }
    out
}

/// The channels a post may link to: those the server found for it (public
/// ones) and the reader's own. `None` when there is nothing to judge by, and
/// then every `~name` stays as it was written.
fn known_channels(post: &Post, options: &PlanOptions) -> Option<HashMap<String, String>> {
    let mentioned = post
        .props
        .get("channel_mentions")
        .and_then(serde_json::Value::as_object);
    if mentioned.is_none() && options.channel_names.is_empty() {
        return None;
    }
    let mut known = options.channel_names.clone();
    known.extend(mentioned.into_iter().flatten().map(|(name, about)| {
        let shown = about
            .get("display_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        (name.to_lowercase(), shown.to_string())
    }));
    Some(known)
}

/// What a node becomes once the channels and emoji are known: a `~name` no
/// channel answers to, or a `:name:` that is no emoji, goes back to the text it
/// was typed as, and a channel link takes the name its channel is called.
type Typed<'a> = dyn Fn(&markdown::Node) -> Option<markdown::Node> + 'a;

/// Whether the text holds any such node.
fn names_unknown(nodes: &[markdown::Node], known: &Typed) -> bool {
    use markdown::Node;
    nodes.iter().any(|node| match node {
        _ if known(node).is_some() => true,
        Node::Emphasis { children }
        | Node::Strong { children }
        | Node::Strike { children }
        | Node::Link { children, .. }
        | Node::Paragraph { children }
        | Node::Heading { children, .. }
        | Node::Blockquote { children } => names_unknown(children, known),
        Node::List { items, .. } => items.iter().any(|item| names_unknown(item, known)),
        Node::Table { head, rows } => head
            .iter()
            .chain(rows.iter().flatten())
            .any(|cell| names_unknown(cell, known)),
        _ => false,
    })
}

/// The text with every such node put back as what was typed.
fn only_known(nodes: &[markdown::Node], known: &Typed) -> Vec<markdown::Node> {
    use markdown::Node;
    let within = |children: &[Node]| only_known(children, known);
    nodes
        .iter()
        .map(|node| match node {
            _ if let Some(node) = known(node) => node,
            Node::Emphasis { children } => Node::Emphasis {
                children: within(children),
            },
            Node::Strong { children } => Node::Strong {
                children: within(children),
            },
            Node::Strike { children } => Node::Strike {
                children: within(children),
            },
            Node::Link { href, children } => Node::Link {
                href: href.clone(),
                children: within(children),
            },
            Node::Paragraph { children } => Node::Paragraph {
                children: within(children),
            },
            Node::Heading { level, children } => Node::Heading {
                level: *level,
                children: within(children),
            },
            Node::Blockquote { children } => Node::Blockquote {
                children: within(children),
            },
            Node::List { ordered, items } => Node::List {
                ordered: *ordered,
                items: items.iter().map(|item| within(item)).collect(),
            },
            Node::Table { head, rows } => Node::Table {
                head: head.iter().map(|cell| within(cell)).collect(),
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(|cell| within(cell)).collect())
                    .collect(),
            },
            other => other.clone(),
        })
        .collect()
}

/// Whether a file can be drawn as a picture at all.
///
/// An image either has server-side renditions or simply says so in its mime
/// type -- an SVG has no thumbnail but is still a picture. What it must also
/// have is a size.
///
/// The server measures every image it can decode and reports zeroes for the
/// ones it declines: a pasted screen grab sent as a bitmap comes back
/// `image/bmp`, 0x0, no preview and no mini preview. Taken at its mime type
/// it was laid out as a picture and `fit_box` gave it a box of nothing wide
/// by nothing high, so it drew as nothing at all -- not a broken image, not a
/// card. The message arrived looking empty, with four megabytes attached to
/// it. A picture nobody can draw is a file, and a file has a card.
/// Whether the player can open it: the containers `tools/build-ffmpeg.sh`
/// builds a demuxer for. By type, or by extension when the server only knew
/// it as bytes -- an MKV often arrives as `application/octet-stream`.
fn playable(file: &matterless_core::model::FileInfo) -> bool {
    matches!(
        file.mime_type.as_str(),
        "video/mp4"
            | "video/webm"
            | "video/ogg"
            | "video/quicktime"
            | "video/x-matroska"
            | "video/x-msvideo"
            | "video/avi"
            | "video/msvideo"
            | "video/mp2t"
            | "video/mpeg"
            | "video/x-m4v"
    ) || matches!(
        file.extension.to_ascii_lowercase().as_str(),
        "mp4" | "m4v" | "webm" | "ogv" | "mov" | "mkv" | "avi" | "ts" | "mpg" | "mpeg"
    ) && (file.mime_type.starts_with("video/")
        || file.mime_type == "application/octet-stream"
        || file.mime_type.is_empty())
}

fn is_a_picture(file: &matterless_core::model::FileInfo) -> bool {
    !file.archived
        && (file.has_preview_image || file.mime_type.starts_with("image/"))
        && file.width > 0
        && file.height > 0
}

/// Scales `width` x `height` down into `limit`, preserving the aspect ratio. A
/// picture smaller than the limit is left alone rather than blown up.
fn fit_box(width: i32, height: i32, limit: (i32, i32)) -> (i32, i32) {
    let (limit_width, limit_height) = limit;
    if width <= 0 || height <= 0 {
        return (0, 0);
    }
    if width <= limit_width && height <= limit_height {
        return (width, height);
    }
    // Integer arithmetic throughout, rounded to nearest rather than truncated:
    // the server rounds, and matching it is what makes the reserved box the
    // size of the image that arrives. Checked against all six pairs measured
    // by measurement -- truncation disagrees with three of them
    // (330x377 comes back 88x100, not 87, and 52x107 comes back 49x100).
    let by_width = scaled(limit_width, height, width);
    if by_width <= limit_height as i64 {
        (limit_width, by_width.max(1) as i32)
    } else {
        (
            scaled(limit_height, width, height).max(1) as i32,
            limit_height,
        )
    }
}

/// `limit * other / own`, rounded to nearest.
fn scaled(limit: i32, other: i32, own: i32) -> i64 {
    let numerator = limit as i64 * other as i64 + own as i64 / 2;
    numerator / own as i64
}

/// The same pixels expressed in CSS pixels for a display of this ratio, so an
/// image is never asked to cover more device pixels than it has.
fn for_ratio(width: i32, height: i32, pixel_ratio: f32) -> (i32, i32) {
    if pixel_ratio <= 1.0 || width <= 0 || height <= 0 {
        return (width, height);
    }
    let scaled_width = (width as f32 / pixel_ratio).floor().max(1.0) as i32;
    let scaled_height = (height as f32 / pixel_ratio).floor().max(1.0) as i32;
    (scaled_width, scaled_height)
}

/// The Slack-style attachment integrations use. A CI or bot post often leaves
/// `message` empty and puts everything here, so ignoring it shows blank posts
/// from exactly the integrations you care about.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Attachment {
    pub color: Option<String>,
    /// Who it is from, above the title: a poll's creator, a build's trigger.
    pub author: Option<String>,
    pub pretext: Vec<Node>,
    pub title: Option<String>,
    pub title_link: Option<String>,
    pub text: Vec<Node>,
    pub fields: Vec<AttachmentField>,
    /// What can be pressed under it: a poll's answers, a bot's choices.
    pub buttons: Vec<AttachmentButton>,
}

/// One of an integration's buttons. Pressing it asks the server to run the
/// action by `id` on the post; what it does is the integration's business.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AttachmentButton {
    pub id: String,
    pub name: String,
    /// `default`, `primary`, `danger`, ... as the integration wrote it.
    pub style: String,
    /// One of the reader's own answers, in a poll.
    pub chosen: bool,
}

/// What a poll is to this reader, which the post does not say: matterpoll
/// answers it from its own endpoint and after every vote.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PollSeen {
    /// The answers the reader voted for, by name.
    pub voted: Vec<String>,
    /// Whether the reader may end or delete it.
    pub manage: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AttachmentField {
    pub title: String,
    pub value: Vec<Node>,
    pub short: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PostRow {
    pub post_id: String,
    /// The thread this message belongs to, empty when it *is* the root. Carried
    /// because the shell's thread actions -- reply, follow -- act on the thread
    /// rather than on the message.
    pub root_id: String,
    pub author_id: String,
    /// Resolved here rather than in the shell, because which name to show is a
    /// server-side preference (`TeammateNameDisplay`), not a display detail.
    /// Falls back to the id so a missing user is visible instead of blank.
    pub author_name: String,
    pub create_at: Timestamp,
    /// The markdown cache key: an edit bumps it, so a stale row simply misses.
    pub update_at: Timestamp,
    pub edited: bool,
    /// Shared rather than owned, so handing a cached body to a row is a refcount
    /// bump instead of a recursive copy of the whole tree. Serialises to the
    /// same JSON as a plain `Vec<Node>` would.
    pub nodes: Arc<Vec<Node>>,
    pub reactions: Vec<ReactionSummary>,
    pub files: Vec<FileRef>,
    pub attachments: Vec<Attachment>,
    /// The author's `last_picture_update`, which is the avatar's version.
    ///
    /// Part of the image URL rather than a header: a new picture arrives under
    /// the same user id, so without it the old face would stay cached until the
    /// process restarted.
    pub avatar_at: Timestamp,
    /// Posted by an integration rather than a person.
    ///
    /// Measured on this server: 243 of 5101 posts came from a bot and 14 from a
    /// webhook, and a webhook post's name is its own -- so the author's user
    /// record is the wrong thing to show for it.
    pub bot: bool,
    /// The matterpoll poll this message is, which the window asks the plugin
    /// about the first time it is on screen.
    pub poll_id: Option<String>,
    /// True when the post is only a webhook payload, so the shell knows not to
    /// leave an empty message body.
    pub body_is_attachment_only: bool,
    /// An optimistic send that the server has not confirmed. Held in memory
    /// only and never written to SQLite, so a wrong guess is never persisted.
    pub pending: bool,
    /// The send failed. The row stays, with a retry, rather than vanishing --
    /// a message that silently disappears is worse than one marked broken.
    pub failed: bool,
    /// Pinned to the channel, for everyone.
    pub pinned: bool,
    /// Saved by this reader. A `flagged_post` preference on the server, so it
    /// comes from the preferences rather than from the post.
    pub saved: bool,
    /// This reader follows the thread this message belongs to -- its own, if it
    /// is a root. Decides whether the menu offers to follow or to unfollow.
    pub following: bool,
    /// Link and permalink previews the server attached.
    pub previews: Vec<Preview>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Row {
    DateSeparator {
        /// Days since the epoch in the viewer's offset. The shell formats it.
        epoch_day: i64,
    },
    /// Positioned from `last_viewed_at`. A row, not an overlay, so it survives
    /// virtualisation and takes part in height.
    UnreadDivider,
    /// Under a thread's root, how many replies follow: the root is what the
    /// thread is about and the rest answer it, which the official client
    /// marks with this line and a pane of equal rows did not.
    Replies {
        count: usize,
    },
    Post {
        post: PostRow,
    },
    /// Same author, inside the collapse window: no avatar, no header.
    Continuation {
        post: PostRow,
    },
    System {
        post_id: String,
        post_type: String,
        nodes: Vec<Node>,
        /// What actually happened, in words.
        ///
        /// Composed here because it needs `props`, which the shell does not
        /// see: it was rendering the raw type, so a channel join read
        /// "join channel" rather than naming who joined.
        text: String,
    },
    /// A deleted root still holding replies. It has to render as a placeholder
    /// or its thread loses its anchor.
    DeletedRoot {
        post_id: String,
    },
    ThreadFooter {
        root_id: String,
        reply_count: i64,
        last_reply_at: Timestamp,
        /// Who has replied, resolved here: a name for the tooltip and the
        /// avatar's version, because the shell can look up neither.
        participants: Vec<ThreadFace>,
        /// Replies you have not read, from the server's own per-thread count.
        ///
        /// This row is the whole answer to the gap Phase 3 measured: with
        /// collapsed threads a reply is never a row, so a channel could show a
        /// truthful unread badge with nothing on screen to explain it.
        unread_replies: i64,
        /// Of those, the ones that named you.
        unread_mentions: i64,
        /// Whether this thread is being followed, which is what decides if its
        /// unread counts are asking for anything.
        following: bool,
    },
}

/// One person in a thread, as its footer shows them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThreadFace {
    pub user_id: String,
    pub name: String,
    /// `last_picture_update`, so a changed avatar is a different URL.
    pub avatar_at: Timestamp,
}

/// What a thread footer shows.
///
/// The reply count and participants are derived from the posts held locally;
/// the unread counts are the server's, because a reply that arrived while the
/// app was closed still has to count and only the server knows what was read on
/// another device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadSummary {
    pub reply_count: i64,
    pub last_reply_at: Timestamp,
    pub participants: Vec<String>,
    pub unread_replies: i64,
    pub unread_mentions: i64,
    pub following: bool,
}

/// The row immediately older than this page, when a page is not the oldest.
///
/// A plan built for a page in isolation cannot know whether its first post
/// continues an author's run, or whether its day has already been announced --
/// so it would grow a duplicate author header and a stray date separator at
/// every page seam. This carries just enough of the previous page's last post
/// to answer both.
#[derive(Debug, Clone)]
pub struct Preceding {
    pub user_id: String,
    pub create_at: Timestamp,
}

pub struct PlanOptions {
    /// The viewer's offset, so day boundaries land where they see them.
    pub utc_offset_minutes: i32,
    pub collapse_window_ms: i64,
    pub thread_mode: ThreadMode,
    /// From the channel member record. Zero means "no divider".
    pub last_viewed_at: Timestamp,
    pub me_id: String,
    /// user id -> the name to show, already resolved against the display
    /// preference by the caller.
    pub author_names: HashMap<String, String>,
    /// `last_picture_update` per author, for avatar URLs.
    pub author_avatars: HashMap<String, Timestamp>,
    /// Already-parsed message bodies, keyed by post id.
    ///
    /// Parsing measured at 78% of a plan build once the two SQL costs were
    /// fixed, so the caller supplies whatever it has cached by
    /// `post.id + update_at` and anything absent is parsed here.
    pub parsed: HashMap<String, Arc<Vec<Node>>>,
    /// Post ids that exist only in memory as optimistic sends.
    pub pending: HashSet<String>,
    /// Of those, the ones whose send failed.
    pub failed: HashSet<String>,
    /// What sits directly above this page, when it is not the oldest one.
    pub preceding: Option<Preceding>,
    /// Posts this reader has saved, by id.
    pub saved: HashSet<String>,
    /// Threads this reader follows, by root post id. Keyed by root so a reply
    /// answers the same as the root it belongs to.
    pub followed: HashSet<String>,
    /// Draw a lone image from the file as uploaded rather than the server's
    /// preview rendition. The reader's setting.
    pub full_res: bool,
    /// The server's `EnableSVGs`; false means an SVG is a file, not a picture.
    pub allow_svg: bool,
    /// The viewer's `devicePixelRatio`, so a thumbnail is not asked to cover
    /// more device pixels than it has.
    pub pixel_ratio: f32,
    /// The channels the reader has, by lowercased slug, with what each is
    /// called: with the ones the server names in a post's `channel_mentions`
    /// (public ones only), what a `~name` must be to be a link, and what the
    /// link reads as. Empty when the caller cannot say, and then every
    /// `~name` is taken as written.
    pub channel_names: HashMap<String, String>,
    /// The `:name:`s the server says are no emoji of its own, and which have no
    /// character either: written out as typed rather than left a blank.
    pub not_emoji: HashSet<String>,
    /// The reader's username and the words that mention them written without
    /// an `@`, which are drawn as mentions. Empty when the caller cannot say.
    pub reader_name: String,
    pub reader_words: Vec<String>,
    /// What each poll is to this reader, by poll id. A poll missing here shows
    /// its answers and nothing only some readers may press.
    pub polls: HashMap<String, PollSeen>,
}

impl PlanOptions {
    pub fn new(thread_mode: ThreadMode, me_id: impl Into<String>) -> Self {
        Self {
            utc_offset_minutes: 0,
            collapse_window_ms: DEFAULT_COLLAPSE_WINDOW_MS,
            thread_mode,
            last_viewed_at: 0,
            me_id: me_id.into(),
            author_names: HashMap::new(),
            author_avatars: HashMap::new(),
            parsed: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            preceding: None,
            saved: HashSet::new(),
            followed: HashSet::new(),
            full_res: false,
            allow_svg: false,
            pixel_ratio: 1.0,
            channel_names: HashMap::new(),
            not_emoji: HashSet::new(),
            reader_name: String::new(),
            reader_words: Vec::new(),
            polls: HashMap::new(),
        }
    }
}

/// Which name to show for a user, per the server's `TeammateNameDisplay`.
/// Phase 0 measured this deployment on `username`.
pub fn display_name(user: &matterless_core::User, mode: &str) -> String {
    let full = format!("{} {}", user.first_name, user.last_name)
        .trim()
        .to_string();
    match mode {
        "full_name" if !full.is_empty() => full,
        "nickname_full_name" => {
            if !user.nickname.is_empty() {
                user.nickname.clone()
            } else if !full.is_empty() {
                full
            } else {
                user.username.clone()
            }
        }
        _ => user.username.clone(),
    }
}

fn epoch_day(create_at: Timestamp, utc_offset_minutes: i32) -> i64 {
    let shifted = create_at + i64::from(utc_offset_minutes) * 60_000;
    shifted.div_euclid(MS_PER_DAY)
}

fn summarise_reactions(post: &Post, options: &PlanOptions) -> Vec<ReactionSummary> {
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<&str, (usize, bool)> = HashMap::new();
    let mut reactors: HashMap<&str, Vec<String>> = HashMap::new();
    let mut ids: HashMap<&str, Vec<String>> = HashMap::new();
    for reaction in &post.metadata.reactions {
        ids.entry(reaction.emoji_name.as_str())
            .or_default()
            .push(reaction.user_id.clone());
        let entry = counts
            .entry(reaction.emoji_name.as_str())
            .or_insert_with(|| {
                order.push(reaction.emoji_name.clone());
                (0, false)
            });
        entry.0 += 1;
        let mine = reaction.user_id == options.me_id;
        entry.1 |= mine;

        reactors
            .entry(reaction.emoji_name.as_str())
            .or_default()
            .push(if mine {
                "You".to_string()
            } else {
                // Falls back to the id rather than blank: a name that failed to
                // hydrate should be visible as one, not silently missing.
                options
                    .author_names
                    .get(&reaction.user_id)
                    .cloned()
                    .unwrap_or_else(|| reaction.user_id.clone())
            });
    }
    order
        .into_iter()
        .map(|emoji| {
            let (count, mine) = counts.get(emoji.as_str()).copied().unwrap_or((0, false));
            let unicode = emoji::character_for(&emoji);
            let names = reactors.remove(emoji.as_str()).unwrap_or_default();
            let user_ids = ids.remove(emoji.as_str()).unwrap_or_default();
            ReactionSummary {
                emoji,
                count,
                mine,
                unicode,
                names,
                user_ids,
            }
        })
        .collect()
}

fn attachment_string(value: &serde_json::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|found| found.as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// An attachment's buttons, the ones this reader can press.
///
/// Only buttons: a menu is another kind of action and is not drawn. A poll
/// carries buttons not every reader sees -- ending and deleting it, for its
/// owner -- and adding an answer, which opens a form this window has not got.
fn buttons_of(
    raw: &serde_json::Value,
    poll: Option<&PollSeen>,
    is_poll: bool,
) -> Vec<AttachmentButton> {
    let Some(actions) = raw.get("actions").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    actions
        .iter()
        .filter_map(|action| {
            let id = attachment_string(action, "id")?;
            let name = attachment_string(action, "name")?;
            let kind = attachment_string(action, "type").unwrap_or_else(|| "button".to_string());
            let owners = kind == "custom_matterpoll_admin_button"
                || (is_poll && matches!(id.as_str(), "endPoll" | "deletePoll"));
            let shown = match () {
                _ if is_poll && id == "addOption" => false,
                _ if owners => poll.is_some_and(|poll| poll.manage),
                _ => kind == "button",
            };
            if !shown {
                return None;
            }
            // With progress on, an answer's name carries its count, and so do
            // the reader's votes -- at the count when they voted, which has
            // moved on since. Compared without it on both sides.
            let answer = uncounted(&name);
            let chosen = is_poll
                && id.starts_with("vote")
                && poll
                    .is_some_and(|poll| poll.voted.iter().any(|voted| uncounted(voted) == answer));
            Some(AttachmentButton {
                id,
                style: attachment_string(action, "style").unwrap_or_else(|| "default".to_string()),
                name,
                chosen,
            })
        })
        .collect()
}

/// A poll answer's name without the ` (12)` matterpoll puts after it.
fn uncounted(name: &str) -> &str {
    match name.rsplit_once(" (") {
        Some((answer, count))
            if count.strip_suffix(')').is_some_and(|count| {
                !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit())
            }) =>
        {
            answer
        }
        _ => name,
    }
}

fn parse_attachments(
    props: &serde_json::Value,
    poll: Option<&PollSeen>,
    is_poll: bool,
) -> Vec<Attachment> {
    props
        .get("attachments")
        .and_then(|value| value.as_array())
        .map(|array| {
            array
                .iter()
                .map(|raw| Attachment {
                    color: attachment_string(raw, "color"),
                    author: attachment_string(raw, "author_name"),
                    pretext: attachment_string(raw, "pretext")
                        .map(|text| markdown::parse(&text))
                        .unwrap_or_default(),
                    title: attachment_string(raw, "title"),
                    title_link: attachment_string(raw, "title_link"),
                    // `fallback` is the plain-text version an integration
                    // supplies for notifications, and on this server 76
                    // attachments populate it while leaving `text` empty -- so
                    // without it those posts render as nothing at all. Used
                    // only when the attachment would otherwise be blank, since
                    // it usually duplicates `pretext` word for word.
                    text: attachment_string(raw, "text")
                        .or_else(|| {
                            let has_other_content = attachment_string(raw, "pretext").is_some()
                                || attachment_string(raw, "title").is_some()
                                || raw
                                    .get("fields")
                                    .and_then(|value| value.as_array())
                                    .is_some_and(|fields| !fields.is_empty());
                            if has_other_content {
                                None
                            } else {
                                attachment_string(raw, "fallback")
                            }
                        })
                        .map(|text| markdown::parse(&text))
                        .unwrap_or_default(),
                    fields: raw
                        .get("fields")
                        .and_then(|value| value.as_array())
                        .map(|fields| {
                            fields
                                .iter()
                                .map(|field| AttachmentField {
                                    title: attachment_string(field, "title").unwrap_or_default(),
                                    value: attachment_string(field, "value")
                                        .map(|text| markdown::parse(&text))
                                        .unwrap_or_default(),
                                    short: field
                                        .get("short")
                                        .and_then(|value| value.as_bool())
                                        .unwrap_or(false),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    buttons: buttons_of(raw, poll, is_poll),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The matterpoll poll a post is, by its poll id.
pub fn poll_of(post: &Post) -> Option<String> {
    (post.post_type == "custom_matterpoll")
        .then(|| prop(&post.props, "poll_id"))
        .flatten()
}

/// A string from a post's props, empty treated as absent.
fn prop(props: &serde_json::Value, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// What to call the author, and whether it is an integration.
///
/// A webhook carries its own display name in props -- `webhook_display_name` on
/// this server, which is what it actually sends; `override_username` is the
/// other name the API allows and is honoured too, but was not seen once in 5101
/// posts. Showing the owning user's name instead would credit a colleague with
/// everything CI says.
fn author_of(post: &Post, options: &PlanOptions) -> (String, bool) {
    let from_webhook = prop(&post.props, "from_webhook").as_deref() == Some("true");
    let from_bot = prop(&post.props, "from_bot").as_deref() == Some("true");
    let overridden = prop(&post.props, "webhook_display_name")
        .or_else(|| prop(&post.props, "override_username"));

    let name = overridden.unwrap_or_else(|| {
        options
            .author_names
            .get(&post.user_id)
            .cloned()
            .unwrap_or_else(|| post.user_id.clone())
    });
    (name, from_webhook || from_bot)
}

/// A system message as a sentence.
///
/// The types and props here are the ones this server actually sends, counted
/// across 5101 posts: joins (119), adds (90), leaves (35), team joins (7),
/// header changes (5), team removals (2). Anything else falls back to a
/// readable form of its type rather than a slug, so a new type is odd-looking
/// instead of meaningless.
fn system_message(post: &Post) -> String {
    let who = prop(&post.props, "username").unwrap_or_else(|| "Someone".to_string());
    let target = prop(&post.props, "addedUsername")
        .or_else(|| prop(&post.props, "removedUsername"))
        .unwrap_or_else(|| "someone".to_string());

    match post.post_type.as_str() {
        "system_join_channel" => format!("{who} joined the channel"),
        "system_leave_channel" => format!("{who} left the channel"),
        "system_add_to_channel" => format!("{who} added {target} to the channel"),
        "system_remove_from_channel" => format!("{target} was removed from the channel"),
        "system_join_team" => format!("{who} joined the team"),
        "system_leave_team" => format!("{who} left the team"),
        "system_add_to_team" => format!("{who} added {target} to the team"),
        "system_remove_from_team" => format!("{target} was removed from the team"),
        "system_header_change" => match (
            prop(&post.props, "old_header"),
            prop(&post.props, "new_header"),
        ) {
            (_, Some(_)) => format!("{who} updated the channel header"),
            (Some(_), None) => format!("{who} removed the channel header"),
            _ => format!("{who} changed the channel header"),
        },
        "system_purpose_change" => format!("{who} updated the channel purpose"),
        "system_displayname_change" => format!("{who} renamed the channel"),
        "system_channel_deleted" => format!("{who} archived the channel"),
        "system_channel_restored" => format!("{who} unarchived the channel"),
        // The post's own message, when it has one, beats any guess.
        _ if !post.message.trim().is_empty() => post.message.trim().to_string(),
        other => {
            let words = other.trim_start_matches("system_").replace('_', " ");
            format!("{who}: {words}")
        }
    }
}

/// Somebody coming or going, which is the run worth merging.
///
/// Only these: a rename or a header change is a thing that happened to the
/// channel, and folding one into a count reads as a message having gone
/// missing rather than as nobody having said anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Movement {
    JoinedChannel,
    LeftChannel,
    AddedToChannel,
    RemovedFromChannel,
    JoinedTeam,
    LeftTeam,
    AddedToTeam,
    RemovedFromTeam,
}

fn a_coming_or_going(post_type: &str) -> Option<Movement> {
    Some(match post_type {
        "system_join_channel" => Movement::JoinedChannel,
        "system_leave_channel" => Movement::LeftChannel,
        "system_add_to_channel" => Movement::AddedToChannel,
        "system_remove_from_channel" => Movement::RemovedFromChannel,
        "system_join_team" => Movement::JoinedTeam,
        "system_leave_team" => Movement::LeftTeam,
        "system_add_to_team" => Movement::AddedToTeam,
        "system_remove_from_team" => Movement::RemovedFromTeam,
        _ => return None,
    })
}

impl Movement {
    /// Who the sentence is *about*, which for an add or a remove is not the
    /// person who did it.
    fn about(self, post: &Post) -> String {
        let named = match self {
            Movement::AddedToChannel | Movement::AddedToTeam => prop(&post.props, "addedUsername"),
            Movement::RemovedFromChannel | Movement::RemovedFromTeam => {
                prop(&post.props, "removedUsername")
            }
            _ => prop(&post.props, "username"),
        };
        named.unwrap_or_else(|| "Someone".to_string())
    }

    /// Who did it, when that is somebody other than the subject and worth
    /// keeping. Only an add says it: the server does not name who removed.
    fn by(self, post: &Post) -> Option<String> {
        match self {
            Movement::AddedToChannel | Movement::AddedToTeam => prop(&post.props, "username"),
            _ => None,
        }
    }

    /// The rest of the sentence, agreeing with how many it is about.
    fn said(self, several: bool) -> &'static str {
        match (self, several) {
            (Movement::JoinedChannel, _) => "joined the channel",
            (Movement::LeftChannel, _) => "left the channel",
            (Movement::JoinedTeam, _) => "joined the team",
            (Movement::LeftTeam, _) => "left the team",
            (Movement::AddedToChannel, false) => "was added to the channel",
            (Movement::AddedToChannel, true) => "were added to the channel",
            (Movement::AddedToTeam, false) => "was added to the team",
            (Movement::AddedToTeam, true) => "were added to the team",
            (Movement::RemovedFromChannel, false) => "was removed from the channel",
            (Movement::RemovedFromChannel, true) => "were removed from the channel",
            (Movement::RemovedFromTeam, false) => "was removed from the team",
            (Movement::RemovedFromTeam, true) => "were removed from the team",
        }
    }
}

/// Names as somebody would say them, counting the rest once there are too many
/// to read at a glance.
fn named(names: &[String]) -> String {
    match names {
        [] => "Someone".to_string(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, three] => format!("{one}, {two} and {three}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} others", rest.len()),
    }
}

/// A run of comings and goings as one line per kind of them.
///
/// Grouped by kind rather than left in order, so eight people leaving is one
/// line and not eight -- which is the whole point of merging. A kind keeps the
/// place it first appeared, and a name repeated within a kind is said once: a
/// reader who joined and left twice is still one person.
fn merged(run: &[&Post]) -> String {
    // Kind, who it was about, and who did it while they all agree.
    let mut kinds: Vec<(Movement, Vec<String>, Option<String>)> = Vec::new();

    for post in run {
        let Some(movement) = a_coming_or_going(&post.post_type) else {
            continue;
        };
        let about = movement.about(post);
        let by = movement.by(post);
        match kinds.iter_mut().find(|(kind, ..)| *kind == movement) {
            Some((_, names, adder)) => {
                if !names.contains(&about) {
                    names.push(about);
                }
                // One name only while every add in the group shares it. Two
                // people adding is "were added", full stop.
                if *adder != by {
                    *adder = None;
                }
            }
            None => kinds.push((movement, vec![about], by)),
        }
    }

    kinds
        .into_iter()
        .map(|(movement, names, adder)| {
            let said = movement.said(names.len() > 1);
            let who = named(&names);
            match adder {
                Some(adder) => format!("{who} {said} by {adder}"),
                None => format!("{who} {said}"),
            }
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

fn build_post_row(post: &Post, options: &PlanOptions) -> PostRow {
    let poll_id = poll_of(post);
    let poll = poll_id.as_ref().and_then(|id| options.polls.get(id));
    let attachments = parse_attachments(&post.props, poll, poll_id.is_some());
    let nodes = match options.parsed.get(&post.id) {
        // Arc::clone: a counter increment, not a tree copy.
        Some(cached) => Arc::clone(cached),
        None => Arc::new(markdown::parse(&post.message)),
    };
    // Pictures the text links to are drawn as pictures, and their alt text
    // leaves the prose: a GIF from the picker read as "Sad Mad Men GIF".
    let linked = linked_pictures(&nodes, post);
    let nodes = match linked.is_empty() {
        true => nodes,
        false => {
            let urls: std::collections::HashSet<&str> =
                linked.iter().map(|file| file.id.as_str()).collect();
            Arc::new(without_pictures(&nodes, &urls))
        }
    };
    // A `~name` is a channel only when there is one by that name: the tilde
    // before a number or a word is otherwise just a tilde. Likewise a `:name:`
    // the server has no emoji for.
    let channels = known_channels(post, options);
    let typed = |node: &markdown::Node| match node {
        markdown::Node::ChannelLink { name, shown } => {
            let known = channels.as_ref()?;
            match known.get(&name.to_lowercase()) {
                None => Some(markdown::Node::Text {
                    value: format!("~{name}"),
                }),
                Some(called) if !called.is_empty() && called != shown => {
                    Some(markdown::Node::ChannelLink {
                        name: name.clone(),
                        shown: called.clone(),
                    })
                }
                Some(_) => None,
            }
        }
        markdown::Node::Emoji {
            name,
            unicode: None,
        } if options.not_emoji.contains(name) => Some(markdown::Node::Text {
            value: format!(":{name}:"),
        }),
        _ => None,
    };
    let nodes = match names_unknown(&nodes, &typed) {
        true => Arc::new(only_known(&nodes, &typed)),
        false => nodes,
    };
    let name = |nodes: &[Node]| {
        markdown::name_the_reader(nodes, &options.reader_words, &options.reader_name)
    };
    let nodes = name(&nodes).map_or(nodes, Arc::new);
    let attachments: Vec<Attachment> = attachments
        .into_iter()
        .map(|mut attachment| {
            if let Some(named) = name(&attachment.pretext) {
                attachment.pretext = named;
            }
            if let Some(named) = name(&attachment.text) {
                attachment.text = named;
            }
            for field in &mut attachment.fields {
                if let Some(named) = name(&field.value) {
                    field.value = named;
                }
            }
            attachment
        })
        .collect();
    let (author_name, bot) = author_of(post, options);
    PostRow {
        post_id: post.id.clone(),
        root_id: post.root_id.clone(),
        author_name,
        bot,
        poll_id,
        avatar_at: options
            .author_avatars
            .get(&post.user_id)
            .copied()
            .unwrap_or(0),
        author_id: post.user_id.clone(),
        create_at: post.create_at,
        update_at: post.update_at,
        edited: post.edit_at != 0,
        body_is_attachment_only: nodes.is_empty() && !attachments.is_empty(),
        nodes,
        reactions: summarise_reactions(post, options),
        files: linked.into_iter().chain(files_of(post, options)).collect(),
        attachments,
        pending: options.pending.contains(&post.id),
        failed: options.failed.contains(&post.id),
        previews: previews_of(post, options),
        pinned: post.is_pinned,
        saved: options.saved.contains(&post.id),
        following: options.followed.contains(thread_root_of(post)),
    }
}

/// The root of the thread a post belongs to: itself, if it is one.
fn thread_root_of(post: &Post) -> &str {
    if post.root_id.is_empty() {
        &post.id
    } else {
        &post.root_id
    }
}

/// Builds the channel stream.
///
/// `posts` arrive as `Store::channel_page` returns them -- **newest first** --
/// and the rows come back oldest first, in reading order.
pub fn plan_channel(
    posts: &[Post],
    threads: &HashMap<String, ThreadSummary>,
    options: &PlanOptions,
) -> Vec<Row> {
    let mut ordered: Vec<&Post> = posts.iter().collect();
    ordered.sort_by(|left, right| {
        left.create_at
            .cmp(&right.create_at)
            .then_with(|| left.id.cmp(&right.id))
    });

    let mut rows: Vec<Row> = Vec::with_capacity(ordered.len() + 4);
    // Seeded from the previous page, so a run of messages and a day both carry
    // across a seam instead of restarting at it.
    let mut current_day: Option<i64> = options
        .preceding
        .as_ref()
        .map(|preceding| epoch_day(preceding.create_at, options.utc_offset_minutes));
    // The divider belongs above the first post newer than the watermark. If the
    // page above already contains such a post, it carries the divider, and
    // emitting another here would put one on every page.
    //
    // Never above somebody coming or going: the server counts none of them as
    // unread and leaves the watermark before them, so the divider sat on a
    // join notice every time the channel was opened.
    let mut divider_placed = options.last_viewed_at == 0
        || options
            .preceding
            .as_ref()
            .is_some_and(|preceding| preceding.create_at > options.last_viewed_at);
    // Author and timestamp of the last row eligible to be continued.
    let mut previous: Option<(&str, Timestamp)> = options
        .preceding
        .as_ref()
        .map(|preceding| (preceding.user_id.as_str(), preceding.create_at));

    // What a post contributes to the stream, decided before any separator is
    // emitted: a separator above a post that turns out to be invisible would
    // hang there with nothing under it.
    #[derive(Clone, Copy)]
    enum Payload {
        DeletedRoot,
        System,
        Post,
    }

    // Decided for every post before any of them is emitted, because a run of
    // comings and goings is only visible from outside a loop over one post: a
    // post that contributes nothing does not break the run, since nothing of
    // it stands between them on screen.
    let mut showing: Vec<(&Post, Payload)> = Vec::with_capacity(ordered.len());
    for post in ordered {
        // A reply belongs to its thread, not the stream, when threads collapse.
        if options.thread_mode == ThreadMode::Collapsed && post.is_reply() {
            continue;
        }

        let payload = if post.is_deleted() {
            // Only a root still holding replies survives as a placeholder.
            if threads
                .get(&post.id)
                .is_some_and(|thread| thread.reply_count > 0)
            {
                Some(Payload::DeletedRoot)
            } else {
                None
            }
        } else if post.is_system() {
            Some(Payload::System)
        } else {
            Some(Payload::Post)
        };
        let Some(payload) = payload else { continue };
        showing.push((post, payload));
    }

    /// Where a run of comings and goings ends, from where it starts.
    fn run_ends(showing: &[(&Post, Payload)], from: usize) -> usize {
        let mut end = from;
        while end < showing.len()
            && matches!(showing[end].1, Payload::System)
            && a_coming_or_going(&showing[end].0.post_type).is_some()
        {
            end += 1;
        }
        end
    }

    let mut at = 0;
    while at < showing.len() {
        let (post, payload) = showing[at];
        at += 1;

        // People coming and going, merged however many days the run spans.
        //
        // No separator above it, and the day is left where it was: the line
        // summarises a span rather than an event on a date, and a run whose
        // members are months apart earned a separator each -- which cost more
        // height than the notices did, so merging under one heading per day
        // would have saved nothing at all.
        let ends = run_ends(&showing, at - 1);
        if ends - (at - 1) > 1 {
            let run: Vec<&Post> = showing[at - 1..ends]
                .iter()
                .map(|(post, _)| *post)
                .collect();
            rows.push(Row::System {
                post_id: post.id.clone(),
                // Mattermost's own name for the same row, so a reader of this
                // plan meets a familiar word rather than an invented one.
                post_type: "system_combined_user_activity".to_string(),
                nodes: Vec::new(),
                text: merged(&run),
            });
            previous = None;
            at = ends;
            continue;
        }

        let summary = threads.get(&post.id);
        let day = epoch_day(post.create_at, options.utc_offset_minutes);
        let mut broke_run = false;
        if current_day != Some(day) {
            rows.push(Row::DateSeparator { epoch_day: day });
            current_day = Some(day);
            broke_run = true;
        }
        if !divider_placed
            && post.create_at > options.last_viewed_at
            && a_coming_or_going(&post.post_type).is_none()
        {
            rows.push(Row::UnreadDivider);
            divider_placed = true;
            broke_run = true;
        }

        if matches!(payload, Payload::DeletedRoot) {
            rows.push(Row::DeletedRoot {
                post_id: post.id.clone(),
            });
            previous = None;
            continue;
        }
        if matches!(payload, Payload::System) {
            rows.push(Row::System {
                post_id: post.id.clone(),
                post_type: post.post_type.clone(),
                nodes: markdown::parse(&post.message),
                text: system_message(post),
            });
            previous = None;
            continue;
        }

        let continues = !broke_run
            && previous.is_some_and(|(author, at)| {
                author == post.user_id && post.create_at - at <= options.collapse_window_ms
            });
        let row = build_post_row(post, options);
        rows.push(if continues {
            Row::Continuation { post: row }
        } else {
            Row::Post { post: row }
        });
        previous = Some((post.user_id.as_str(), post.create_at));

        // A root with replies grows a footer. Only meaningful when collapsed;
        // in flat mode the replies are in the stream already.
        //
        // Unread on its own is enough: a followed thread can have unread replies
        // that are not held locally, and suppressing the footer then would
        // recreate exactly the gap this row exists to close.
        if options.thread_mode == ThreadMode::Collapsed
            && let Some(thread) = summary
            && (thread.reply_count > 0 || thread.unread_replies > 0)
        {
            rows.push(Row::ThreadFooter {
                root_id: post.id.clone(),
                reply_count: thread.reply_count,
                last_reply_at: thread.last_reply_at,
                participants: thread
                    .participants
                    .iter()
                    .map(|user_id| ThreadFace {
                        name: options
                            .author_names
                            .get(user_id)
                            .cloned()
                            .unwrap_or_else(|| user_id.clone()),
                        avatar_at: options.author_avatars.get(user_id).copied().unwrap_or(0),
                        user_id: user_id.clone(),
                    })
                    .collect(),
                unread_replies: thread.unread_replies,
                unread_mentions: thread.unread_mentions,
                following: thread.following,
            });
            // A footer ends the run: the next post gets its own header.
            previous = None;
        }
    }

    rows
}

/// The thread pane: one root and its replies, always flat and always ordered.
pub fn plan_thread(root: &Post, replies: &[Post], options: &PlanOptions) -> Vec<Row> {
    let mut flat = PlanOptions {
        channel_names: options.channel_names.clone(),
        not_emoji: options.not_emoji.clone(),
        utc_offset_minutes: options.utc_offset_minutes,
        collapse_window_ms: options.collapse_window_ms,
        thread_mode: ThreadMode::Flat,
        last_viewed_at: options.last_viewed_at,
        me_id: options.me_id.clone(),
        author_names: options.author_names.clone(),
        author_avatars: options.author_avatars.clone(),
        parsed: options.parsed.clone(),
        pending: options.pending.clone(),
        failed: options.failed.clone(),
        // A thread pane is never paged: it holds one root and all its replies.
        preceding: None,
        saved: options.saved.clone(),
        followed: options.followed.clone(),
        full_res: options.full_res,
        allow_svg: options.allow_svg,
        pixel_ratio: options.pixel_ratio,
        reader_name: options.reader_name.clone(),
        reader_words: options.reader_words.clone(),
        polls: options.polls.clone(),
    };
    // The divider belongs here now: `threads.last_viewed_at` is a real
    // per-thread watermark from the server, where in Phase 3 there was nothing
    // to place it against and it was zeroed out.
    flat.last_viewed_at = options.last_viewed_at;

    let mut posts: Vec<Post> = Vec::with_capacity(replies.len() + 1);
    posts.push(root.clone());
    posts.extend_from_slice(replies);
    let mut rows = plan_channel(&posts, &HashMap::new(), &flat);
    if replies.is_empty() {
        return rows;
    }
    let Some(at) = rows.iter().position(|row| match row {
        Row::Post { post } | Row::Continuation { post } => post.post_id == root.id,
        _ => false,
    }) else {
        return rows;
    };
    rows.insert(
        at + 1,
        Row::Replies {
            count: replies.len(),
        },
    );
    // The first reply under its own name, though its author wrote the root a
    // minute before: across the line it is an answer, not more of the root.
    if let Some(row) = rows.get_mut(at + 2)
        && let Row::Continuation { post } = row
    {
        *row = Row::Post { post: post.clone() };
    }
    rows
}

#[cfg(test)]
mod tests;
