//! Real messages, read from the app's own database.
//!
//! A hardcoded conversation proves the renderer draws. It does not prove the
//! port: the heights that went wrong in the DOM list went wrong on real
//! messages -- long wraps, mentions, code, one-word replies, five hundred rows
//! of them -- and those are the only ones worth measuring against.
//!
//! Read-only, and through the same `plan_channel` the app uses, so the rows here
//! are the rows the app would draw rather than an approximation of them.

use matterless_core::model::ThreadMode;
use matterless_render::pending::PendingPost;
use matterless_render::{PlanOptions, Row, plan_channel};
use matterless_store::Store;
use std::collections::HashMap;
use std::path::Path;

/// How many messages a channel opens with. Well past a screenful, so scrolling
/// has somewhere to go, and far short of the whole history, which is unbounded.
pub const PAGE: u32 = 400;

/// The reader's username, and the words that name them without an `@`: drawn
/// as mentions of them, so a bot's "by gaetan.deturche" is seen.
/// Where what a poll is to this reader is kept.
pub fn poll_setting(poll_id: &str) -> String {
    format!("poll/{poll_id}")
}

/// What each poll among these posts is to this reader, as matterpoll last
/// said: the answers they voted for, and whether they may end it.
pub fn polls_seen(
    store: &Store,
    posts: &[matterless_core::model::Post],
) -> HashMap<String, matterless_render::PollSeen> {
    posts
        .iter()
        .filter_map(matterless_render::poll_of)
        .filter_map(|poll_id| {
            let saved = store.setting(&poll_setting(&poll_id)).ok().flatten()?;
            let said: serde_json::Value = serde_json::from_str(&saved).ok()?;
            let seen = matterless_render::PollSeen {
                voted: said
                    .get("voted_answers")
                    .and_then(|voted| voted.as_array())
                    .map(|voted| {
                        voted
                            .iter()
                            .filter_map(|answer| answer.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                manage: said
                    .get("can_manage_poll")
                    .and_then(|manage| manage.as_bool())
                    .unwrap_or(false),
            };
            Some((poll_id, seen))
        })
        .collect()
}

pub fn reader_words(store: &Store, me_id: &str) -> (String, Vec<String>) {
    store
        .users_by_ids(&[me_id.to_string()])
        .ok()
        .and_then(|mut people| people.remove(me_id))
        .map(|me| {
            let words = matterless_sync::notify::mention_words(&me);
            (me.username, words)
        })
        .unwrap_or_default()
}

/// Where the installed program keeps its database.
///
/// The folder is called `.dev` and that is a misnomer kept on purpose: every
/// build has written here since the beginning and the reader's whole history
/// is in it. Renaming it needs a migration that moves a live database, which
/// is not worth the tidiness.
pub fn installed_store() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(
        Path::new(&base)
            .join("com.gaetandeturche.matterless.dev")
            .join("matterless.db"),
    )
}

/// Where *this* build keeps its database.
///
/// A build that was not installed gets one of its own. The two shared a file
/// until 2026-09-23, which is how an experiment run out of `target\` came to
/// write to the database the reader's real client had open -- and it cost
/// that database. A dev run is an experiment by definition: it must not be
/// able to reach the history somebody is actually reading.
///
/// The keyring entry is shared, so a sandbox run still signs in, and
/// `stored_server` borrows the server address from the installed folder when
/// the sandbox has none. Everything else is separate, pictures included.
/// To work against real data on purpose, pass a path: `matterless-view <db>`.
pub fn default_store() -> Option<std::path::PathBuf> {
    match crate::identity::installed() {
        true => installed_store(),
        false => {
            let base = std::env::var_os("APPDATA")?;
            Some(
                Path::new(&base)
                    .join("com.gaetandeturche.matterless.sandbox")
                    .join("matterless.db"),
            )
        }
    }
}

/// Where the pictures fetched for the atlas are kept between runs.
///
/// Beside the store, because it is the same kind of thing: what this account
/// has already been told, held so it does not have to be asked for twice.
pub fn pictures_dir() -> Option<std::path::PathBuf> {
    Some(default_store()?.parent()?.join("files"))
}

/// Opens the store, read-only.
pub fn open(path: &Path) -> Result<Store, String> {
    if !path.is_file() {
        return Err(format!("{} is not a database", path.display()));
    }
    Store::open(path).map_err(|error| format!("open {}: {error}", path.display()))
}

/// The channel with the most recent message, which is the one worth opening.
/// Where the reader was when the window last closed, if they can still go
/// back there.
///
/// Checked rather than trusted: a channel left, archived or forgotten since is
/// a channel this would open onto an old conversation nobody can post to. The
/// membership is asked with the id the row was written by, because at this
/// point in the start-up nobody has signed in and the window does not yet know
/// who it is.
///
/// Answered from the store, so it costs no network at all -- which is the
/// whole point of opening where somebody left off rather than a second later.
fn where_they_were(store: &Store) -> Option<String> {
    let (who, channel) = store.left_off().ok()??;
    let still_there = store
        .channel(&channel)
        .ok()?
        .is_some_and(|c| c.delete_at == 0);
    (still_there && store.is_member(&channel, &who).unwrap_or(false)).then_some(channel)
}

fn busiest(store: &Store) -> Option<String> {
    // Every channel the reader is in, newest first. The user id is only used to
    // join the membership, and an unknown one simply finds nothing -- which is
    // why the caller is told to pass the real one.
    store
        .channels_with_unread("")
        .ok()
        .and_then(|channels| channels.first().map(|(channel, _)| channel.id.clone()))
}

/// Reads a page of a channel and plans it into rows.
///
/// `me_id` only decides which messages count as the reader's own and which
/// mentions are theirs; an empty one draws every message as somebody else's,
/// which is wrong in styling but not in height.
/// Reads a channel from an already-open store and plans it.
/// Where the "New messages" divider goes, given what the window is already
/// holding for this channel and what the store's watermark now says.
///
/// `held` is `None` on the way into a channel, and then the watermark is
/// simply believed. After that it is only ever allowed to move *back*: opening
/// a channel reads it, which pushes the watermark in the store to the newest
/// post, and a divider that followed would appear for the frame before the
/// marking landed and then go. Moving back is the reader marking a message
/// unread, which is precisely the request to put the divider above it.
///
/// A watermark of zero is the store saying it does not know -- a membership
/// row that has not arrived yet -- and is never allowed to take a divider away
/// from a channel that has one.
///
/// A divider already taken away (`held` of zero) stays away while the reader
/// is `looking`. With the window not focused, what arrives is not read -- the
/// sidebar counts it -- so the divider comes back to say where it starts.
pub fn watermark(held: Option<i64>, seen: i64, looking: bool) -> i64 {
    match held {
        Some(0) if !looking => seen,
        Some(held) if seen > 0 => held.min(seen),
        Some(held) => held,
        None => seen,
    }
}

/// One channel's rows.
///
/// `viewed_at` is where the reader had got to *before* they opened it, which
/// is what the "New messages" divider is placed against. The caller holds it
/// rather than reading it here, because opening a channel marks it read and
/// moves the watermark to the newest post: read afresh, it would always be the
/// end of the conversation and the divider would never appear.
/// Links still to be looked up, as `(url, youtube)`: noted while posts are
/// planned, and taken by the window, which asks for them.
static WANTED: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());

/// The links noted since the last time this was asked.
pub fn wanted_links() -> Vec<(String, bool)> {
    std::mem::take(&mut *WANTED.lock().unwrap_or_else(|held| held.into_inner()))
}

/// Every https address a message's words hold.
pub fn links_in(message: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in message.split(|c: char| c.is_whitespace() || "()<>[]".contains(c)) {
        let Some(at) = word.find("https://") else {
            continue;
        };
        let link = word[at..].trim_end_matches(|c: char| ".,;:!?'\"*_".contains(c));
        if link.len() > "https://".len() && !found.iter().any(|seen| seen == link) {
            found.push(link.to_string());
        }
    }
    found
}

/// Whether an address names a picture, by the end of its path.
pub fn is_picture_link(url: &str) -> bool {
    let Some(path) = url
        .strip_prefix("https://")
        .map(|rest| rest.split(['?', '#']).next().unwrap_or(rest))
    else {
        return false;
    };
    let path = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|end| path.ends_with(end))
}

/// What the server left out of these posts, filled in from what this window
/// looked up: a card for a YouTube link, and the size of a picture linked by
/// its address, which is what lets the row make room for it. A link not yet
/// looked up is noted for the window to ask about.
pub fn fill_links(store: &Store, posts: &mut [matterless_core::model::Post]) {
    let links: Vec<Vec<String>> = posts.iter().map(|post| links_in(&post.message)).collect();
    let every: Vec<String> = links.iter().flatten().cloned().collect();
    if every.is_empty() {
        return;
    }
    let known = store.link_previews(&every).unwrap_or_default();
    let mut wanted = Vec::new();
    for (post, links) in posts.iter_mut().zip(links) {
        let removed = post
            .props
            .get(matterless_render::REMOVE_LINK_PREVIEW)
            .and_then(|value| value.as_str())
            == Some("true");
        for url in links {
            let found = known.get(&url);
            if let Some(video) = crate::youtube::video_of(&url) {
                let carded = post
                    .metadata
                    .embeds
                    .iter()
                    .any(|embed| embed.embed_type == "opengraph" && embed.url == url);
                if carded || removed {
                    continue;
                }
                if found.is_none() {
                    wanted.push((url.clone(), true));
                }
                let title = found
                    .map(|found| found.title.clone())
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "YouTube".to_string());
                let author = found.map(|found| found.author.clone()).unwrap_or_default();
                // The thumbnail is at an address the id alone gives.
                let thumbnail = format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", video.id);
                post.metadata.embeds.push(matterless_core::model::Embed {
                    embed_type: "opengraph".to_string(),
                    url: url.clone(),
                    data: serde_json::json!({
                        "title": title,
                        "description": author,
                        "site_name": "YouTube",
                        "images": [{ "secure_url": thumbnail, "width": 320, "height": 180 }],
                    }),
                });
            } else if found.is_some_and(|found| found.failed) {
                // Gone since the server measured it: no room for it.
                post.metadata.images.remove(&url);
            } else if is_picture_link(&url) && !post.metadata.images.contains_key(&url) {
                match found {
                    Some(found) if found.width > 0 && found.height > 0 => {
                        post.metadata.images.insert(
                            url.clone(),
                            matterless_core::model::ImageMeta {
                                width: found.width,
                                height: found.height,
                                format: found.format.clone(),
                                frame_count: 0,
                            },
                        );
                    }
                    Some(_) => {}
                    None => wanted.push((url.clone(), false)),
                }
            }
        }
    }
    if !wanted.is_empty() {
        WANTED
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .extend(wanted);
    }
}

pub fn rows_of(
    store: &Store,
    channel_id: &str,
    me_id: &str,
    outstanding: &[PendingPost],
    depth: u32,
    viewed_at: i64,
) -> Result<Vec<Row>, String> {
    let mut posts = store
        .channel_page(channel_id, None, depth)
        .map_err(|error| format!("read {channel_id}: {error}"))?;
    fill_links(store, &mut posts);
    let mut authors: Vec<String> = posts
        .iter()
        .map(|post| post.user_id.clone())
        .chain(matterless_render::reactors(&posts))
        .chain(matterless_render::quoted_authors(&posts))
        .collect();
    authors.sort();
    authors.dedup();
    let people = store.users_by_ids(&authors).unwrap_or_default();
    let mut options = PlanOptions::new(ThreadMode::Collapsed, me_id);
    options.last_viewed_at = viewed_at;
    // Every timestamp in the store is UTC. Without this the day a message
    // belongs to is decided in UTC too, and a conversation that ran across
    // midnight local time is separated in the wrong place.
    options.utc_offset_minutes = crate::clock::utc_offset_minutes();
    options.channel_names = store.channel_names().unwrap_or_default();
    options.not_emoji = store.not_custom_emoji().unwrap_or_default();
    (options.reader_name, options.reader_words) = reader_words(store, me_id);
    let shown = store.name_display(me_id);
    options.author_names = people
        .iter()
        .map(|(id, user)| (id.clone(), matterless_render::display_name(user, &shown)))
        .collect();
    options.polls = polls_seen(store, &posts);
    options.author_avatars = people
        .iter()
        .map(|(id, user)| (id.clone(), user.last_picture_update))
        .collect();

    // Optimistic sends are merged here so they reach the screen through the
    // same plan as everything else. A guess is never written to SQLite: if the
    // send fails, or the window dies mid-flight, the database looks exactly as
    // it did before.
    for held in outstanding {
        options.pending.insert(held.pending_post_id.clone());
        if held.failed {
            options.failed.insert(held.pending_post_id.clone());
        }
        posts.push(held.as_post(me_id));
    }
    Ok(plan_channel(
        &posts,
        &summaries(store, channel_id, &posts),
        &options,
    ))
}

/// What each root on this page has hanging off it.
///
/// Stubbed to an empty map for a long time, which is why the thread footer --
/// built by the planner, measured by the layout -- had never once appeared:
/// with no summary a root grows no footer, and the only way left to open a
/// thread was to press the whole message.
fn summaries(
    store: &Store,
    channel_id: &str,
    posts: &[matterless_core::Post],
) -> HashMap<String, matterless_render::ThreadSummary> {
    let roots: Vec<String> = posts
        .iter()
        .filter(|post| post.root_id.is_empty())
        .map(|post| post.id.clone())
        .collect();
    let mut summaries: HashMap<String, matterless_render::ThreadSummary> = store
        .thread_summaries_for(channel_id, &roots)
        .unwrap_or_default()
        .into_iter()
        .map(|(root_id, (reply_count, last_reply_at, participants))| {
            (
                root_id,
                matterless_render::ThreadSummary {
                    reply_count,
                    last_reply_at,
                    participants,
                    ..Default::default()
                },
            )
        })
        .collect();

    // Read state is the server's, and it can describe a thread whose replies
    // are not held locally at all -- so a state without a local summary still
    // earns an entry, or the footer that explains an unread badge would never
    // be built.
    for (root_id, state) in store.thread_states_for(&roots).unwrap_or_default() {
        let summary = summaries.entry(root_id).or_default();
        summary.reply_count = summary.reply_count.max(state.reply_count);
        summary.last_reply_at = summary.last_reply_at.max(state.last_reply_at);
        summary.unread_replies = state.unread_replies;
        summary.unread_mentions = state.unread_mentions;
        summary.following = state.following;
    }
    summaries
}

pub fn rows_from(
    path: &Path,
    channel_id: Option<String>,
    me_id: &str,
) -> Result<(String, Vec<Row>), String> {
    // Checked rather than left to `Store::open`, which would create an empty
    // database at whatever path it was handed and then report no messages in it.
    if !path.is_file() {
        return Err(format!("{} is not a database", path.display()));
    }
    let store = Store::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    rows_in(&store, channel_id, me_id)
}

/// The same, from a store already open: the window's own, or one a test made.
pub fn rows_in(
    store: &Store,
    channel_id: Option<String>,
    me_id: &str,
) -> Result<(String, Vec<Row>), String> {
    // An id on the command line beats everything: it is somebody saying which
    // conversation to look at. Then where they left off, then the busiest
    // channel, which is all a first run has to go on.
    let channel_id = channel_id
        .or_else(|| where_they_were(store))
        .or_else(|| busiest(store))
        .ok_or_else(|| "no channel in the store; pass one as an argument".to_string())?;

    let posts = store
        .channel_page(&channel_id, None, PAGE)
        .map_err(|error| format!("read {channel_id}: {error}"))?;
    if posts.is_empty() {
        return Err(format!("{channel_id} has no messages in the local store"));
    }

    // The names come from the store rather than the post: which name to show is
    // a server-side preference, and the plan wants it already resolved.
    let authors: Vec<String> = {
        let mut ids: Vec<String> = posts
            .iter()
            .map(|post| post.user_id.clone())
            .chain(matterless_render::reactors(&posts))
            .chain(matterless_render::quoted_authors(&posts))
            .collect();
        ids.sort();
        ids.dedup();
        ids
    };
    let people = store.users_by_ids(&authors).unwrap_or_default();

    let mut options = PlanOptions::new(ThreadMode::Collapsed, me_id);
    // Every timestamp in the store is UTC. Without this the day a message
    // belongs to is decided in UTC too, and a conversation that ran across
    // midnight local time is separated in the wrong place.
    options.utc_offset_minutes = crate::clock::utc_offset_minutes();
    options.channel_names = store.channel_names().unwrap_or_default();
    options.not_emoji = store.not_custom_emoji().unwrap_or_default();
    (options.reader_name, options.reader_words) = reader_words(store, me_id);
    let shown = store.name_display(me_id);
    options.author_names = people
        .iter()
        .map(|(id, user)| (id.clone(), matterless_render::display_name(user, &shown)))
        .collect();
    options.polls = polls_seen(store, &posts);
    options.author_avatars = people
        .iter()
        .map(|(id, user)| (id.clone(), user.last_picture_update))
        .collect();

    // No thread summaries: a footer is a fixed-height row, and its absence
    // changes what is drawn but not whether the heights are right.
    let rows = plan_channel(&posts, &HashMap::new(), &options);
    Ok((channel_id, rows))
}

/// Every emoji name a page of rows mentions that has no character of its own.
fn named_by(rows: &[Row]) -> Vec<String> {
    let mut wanted: Vec<String> = Vec::new();
    for row in rows {
        let (Row::Post { post } | Row::Continuation { post }) = row else {
            continue;
        };
        for reaction in &post.reactions {
            if reaction.unicode.is_none() {
                wanted.push(reaction.emoji.clone());
            }
        }
        wanted.extend(named_in(&post.nodes));
    }
    wanted.sort();
    wanted.dedup();
    wanted
}

/// A link to one message that will open anywhere.
///
/// The team is part of the path even though a message belongs to a channel,
/// which is how Mattermost's own links are shaped. A direct message has no
/// team of its own, and any team the reader is on resolves the link -- which
/// is what the official client does too.
///
/// `None` when the store cannot name a team, rather than a link with a hole in
/// it: a URL that 404s is worse than an action that says it cannot.
/// A link to a conversation itself, for the clipboard.
///
/// By name rather than by id, the way the app builds it: a channel link the
/// reader can read tells them where it goes before they follow it.
pub fn channel_link(store: &Store, server: &str, channel_id: &str) -> Option<String> {
    let channel = store.channel(channel_id).ok().flatten()?;
    // A direct message belongs to no team; any team the reader is on resolves
    // the link, as it does for a post permalink.
    let team = if channel.team_id.is_empty() {
        store.any_team_name().ok().flatten()?
    } else {
        store.team_name(&channel.team_id).ok().flatten()?
    };
    Some(format!(
        "{}/{team}/channels/{}",
        server.trim_end_matches('/'),
        channel.name
    ))
}

pub fn permalink(store: &Store, server: &str, post_id: &str) -> Option<String> {
    let post = store.post(post_id).ok().flatten()?;
    let channel = store.channel(&post.channel_id).ok().flatten()?;
    let team = if channel.team_id.is_empty() {
        store.any_team_name().ok().flatten()?
    } else {
        store.team_name(&channel.team_id).ok().flatten()?
    };
    Some(format!(
        "{}/{team}/pl/{post_id}",
        server.trim_end_matches('/')
    ))
}

/// The message a link names, when it is a permalink on this server:
/// `<server>/<team>/pl/<post id>`, which is what `permalink` writes.
pub fn permalinked(server: &str, href: &str) -> Option<String> {
    let server = server.trim_end_matches('/');
    if server.is_empty() {
        return None;
    }
    let path = href.strip_prefix(server)?.strip_prefix('/')?;
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/');
    let (Some(team), Some("pl"), Some(post_id), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let id_like = post_id.len() == 26 && post_id.chars().all(|c| c.is_ascii_alphanumeric());
    (!team.is_empty() && id_like).then(|| post_id.to_string())
}

/// The team and channel a link names, when it is one on this server:
/// `<server>/<team>/channels/<name>`, what the web client's address bar says
/// and what people paste.
pub fn channel_linked(server: &str, href: &str) -> Option<(String, String)> {
    let server = server.trim_end_matches('/');
    if server.is_empty() {
        return None;
    }
    let path = href.strip_prefix(server)?.strip_prefix('/')?;
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.trim_end_matches('/').split('/');
    let (Some(team), Some("channels"), Some(name), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    (!team.is_empty() && !name.is_empty()).then(|| (team.to_string(), name.to_string()))
}

/// The custom emoji a page of rows uses, by name to the id behind their image.
///
/// A standard emoji is a character the parser already resolved. A custom one is
/// an image behind the session token and has no character at all, so without
/// this a reaction reads ":bongo:" and a message body says the name out loud.
pub fn custom_emoji(store: &Store, rows: &[Row]) -> HashMap<String, String> {
    store
        .known_emoji(&named_by(rows))
        .unwrap_or_default()
        .into_iter()
        // An empty id means the store looked and it is a standard one, which is
        // a real answer and not a miss.
        .filter(|(_, id)| !id.is_empty())
        .collect()
}

/// The names on this page nobody has asked the server about yet.
///
/// Absent from the table entirely, which is not the same as present with an
/// empty id: that is the remembered answer "the server does not know this as
/// custom", and asking again would be asking a question already answered.
pub fn unknown_emoji(store: &Store, rows: &[Row]) -> Vec<String> {
    let wanted = named_by(rows);
    let known = store.known_emoji(&wanted).unwrap_or_default();
    wanted
        .into_iter()
        .filter(|name| !known.contains_key(name))
        .collect()
}

/// Every `:name:` in a parsed body that had no character of its own.
fn named_in(nodes: &[matterless_render::markdown::Node]) -> Vec<String> {
    use matterless_render::markdown::Node;
    let mut found = Vec::new();
    for node in nodes {
        match node {
            Node::Emoji { name, unicode } if unicode.is_none() => found.push(name.clone()),
            // Every wrapper, including the two that were missing: a link,
            // because an emoji is a perfectly ordinary thing to make the label
            // of one, and a table, because nothing stops a cell holding one.
            //
            // A name this misses is not drawn at all. The span still reserves
            // the room, so what a reader sees is the blank the picture should
            // have filled -- and under a link, the underline across that blank,
            // which is how this surfaced: a message ending in an emoji linking
            // to a video read as two stray underscores.
            Node::Paragraph { children }
            | Node::Heading { children, .. }
            | Node::Blockquote { children }
            | Node::Strong { children }
            | Node::Emphasis { children }
            | Node::Strike { children }
            | Node::Link { children, .. } => found.extend(named_in(children)),
            Node::List { items, .. } => {
                for item in items {
                    found.extend(named_in(item));
                }
            }
            Node::Table { head, rows } => {
                for cell in head.iter().chain(rows.iter().flatten()) {
                    found.extend(named_in(cell));
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use matterless_render::{PostRow, ReactionSummary};
    use std::sync::Arc;

    fn linking(id: &str, message: &str) -> matterless_core::model::Post {
        serde_json::from_value(serde_json::json!({
            "id": id, "channel_id": "c1", "user_id": "u1", "root_id": "",
            "create_at": 1000, "update_at": 1000, "message": message
        }))
        .expect("a post")
    }

    /// The addresses in a message, as typed: in brackets, in a markdown link,
    /// at the end of a sentence.
    #[test]
    fn the_links_in_a_message_are_found() {
        assert_eq!(
            links_in("see https://youtu.be/abc. and [x](https://a.b/c.png) (https://d.e/f)"),
            ["https://youtu.be/abc", "https://a.b/c.png", "https://d.e/f"]
        );
        assert!(links_in("http://not.secure/x.png and nothing").is_empty());
        assert!(is_picture_link(
            "https://media0.giphy.com/media/x/200.gif?cid=1"
        ));
        assert!(is_picture_link("https://cdn.example.com/Shot.JPG"));
        assert!(!is_picture_link("https://example.com/page"));
        assert!(!is_picture_link("http://example.com/a.png"));
    }

    /// A YouTube link the server left without a card gets one at once, titled
    /// once its title is known; a picture linked by its address gets its size
    /// once measured; and a link that could not be read is not asked again.
    #[test]
    fn links_the_server_left_without_a_card_are_filled_in() {
        let store = Store::open_in_memory().expect("a store");
        let video = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let picture = "https://media0.giphy.com/media/x/200.gif";
        let gone = "https://example.com/gone.png";
        let _ = wanted_links();
        let mut posts = vec![linking("p1", &format!("{video} and {picture} and {gone}"))];
        fill_links(&store, &mut posts);
        let card = &posts[0].metadata.embeds[0];
        assert_eq!(
            (card.embed_type.as_str(), card.url.as_str()),
            ("opengraph", video)
        );
        assert_eq!(card.data["title"], "YouTube");
        assert_eq!(
            card.data["images"][0]["secure_url"],
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"
        );
        assert!(
            posts[0].metadata.images.is_empty(),
            "measured before it was looked up"
        );
        // Only this test's: the queue is shared with any test that plans.
        let ours = |url: &str| [video, picture, gone].contains(&url);
        let mut asked: Vec<(String, bool)> = wanted_links()
            .into_iter()
            .filter(|(url, _)| ours(url))
            .collect();
        asked.sort();
        assert_eq!(
            asked,
            [
                (gone.to_string(), false),
                (picture.to_string(), false),
                (video.to_string(), true)
            ]
        );

        for (url, title, size, failed) in [
            (video, "Never Gonna", (0, 0), false),
            (picture, "", (200, 150), false),
            (gone, "", (0, 0), true),
        ] {
            store
                .keep_link_preview(&matterless_store::LinkPreview {
                    url: url.to_string(),
                    title: title.to_string(),
                    author: "Rick".to_string(),
                    width: size.0,
                    height: size.1,
                    format: "gif".to_string(),
                    failed,
                })
                .expect("kept");
        }
        let mut posts = vec![linking("p1", &format!("{video} and {picture} and {gone}"))];
        // Measured by the server when it was posted, and gone since.
        posts[0].metadata.images.insert(
            gone.to_string(),
            matterless_core::model::ImageMeta {
                width: 10,
                height: 10,
                format: "png".into(),
                frame_count: 0,
            },
        );
        fill_links(&store, &mut posts);
        assert_eq!(posts[0].metadata.embeds[0].data["title"], "Never Gonna");
        assert_eq!(
            posts[0]
                .metadata
                .images
                .get(picture)
                .map(|meta| (meta.width, meta.height)),
            Some((200, 150))
        );
        assert!(!posts[0].metadata.images.contains_key(gone));
        assert!(
            !wanted_links().iter().any(|(url, _)| ours(url)),
            "asked again for what is known"
        );
    }

    /// A card its author took away stays away.
    #[test]
    fn a_removed_card_is_not_put_back() {
        let store = Store::open_in_memory().expect("a store");
        let mut post = linking("p1", "https://youtu.be/dQw4w9WgXcQ");
        post.props = serde_json::json!({ "remove_link_preview": "true" });
        let mut posts = vec![post];
        fill_links(&store, &mut posts);
        assert!(posts[0].metadata.embeds.is_empty());
    }

    #[test]
    fn a_link_to_a_message_on_this_server_names_it() {
        let server = "https://mattermost.sloclap.net/";
        let id = "xa71fj6dr3ro78b518ji61kuua";
        assert_eq!(
            permalinked(
                server,
                &format!("https://mattermost.sloclap.net/p4/pl/{id}")
            ),
            Some(id.to_string())
        );
        assert_eq!(
            permalinked(
                server,
                &format!("https://mattermost.sloclap.net/p4/pl/{id}?x=1")
            ),
            Some(id.to_string())
        );
        for other in [
            format!("https://elsewhere.net/p4/pl/{id}"),
            "https://mattermost.sloclap.net/p4/pl/short".to_string(),
            format!("https://mattermost.sloclap.net/p4/channels/{id}"),
            format!("https://mattermost.sloclap.net/p4/pl/{id}/more"),
        ] {
            assert_eq!(permalinked(server, &other), None, "{other}");
        }
        assert_eq!(permalinked("", &format!("/p4/pl/{id}")), None);
    }

    /// A pasted address of a channel on this server is that channel.
    #[test]
    fn a_link_to_a_channel_on_this_server_names_it() {
        let server = "https://mattermost.sloclap.net";
        for (href, name) in [
            (
                "https://mattermost.sloclap.net/sloclap/channels/perforce",
                "perforce",
            ),
            (
                "https://mattermost.sloclap.net/sloclap/channels/ask--ugs/",
                "ask--ugs",
            ),
            (
                "https://mattermost.sloclap.net/sloclap/channels/tools?x=1",
                "tools",
            ),
        ] {
            assert_eq!(
                channel_linked(server, href),
                Some(("sloclap".to_string(), name.to_string())),
                "{href}"
            );
        }
        for other in [
            "https://elsewhere.net/sloclap/channels/perforce",
            "https://mattermost.sloclap.net/sloclap/pl/perforce",
            "https://mattermost.sloclap.net/sloclap/channels/perforce/more",
            "https://mattermost.sloclap.net/channels/perforce",
        ] {
            assert_eq!(channel_linked(server, other), None, "{other}");
        }
    }

    fn reacted_with(names: &[&str]) -> Vec<Row> {
        vec![Row::Post {
            post: PostRow {
                post_id: "p1".into(),
                root_id: String::new(),
                author_id: "u1".into(),
                author_name: "ada".into(),
                create_at: 1,
                update_at: 1,
                edited: false,
                nodes: Arc::new(Vec::new()),
                reactions: names
                    .iter()
                    .map(|name| ReactionSummary {
                        emoji: (*name).to_string(),
                        count: 1,
                        mine: false,
                        // No character, so it is either custom or a name the
                        // table has never heard of -- the two this asks about.
                        unicode: None,
                        names: Vec::new(),
                        user_ids: Vec::new(),
                    })
                    .collect(),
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
            },
        }]
    }

    fn stored(store: &Store, channel_id: &str, team_id: &str) {
        let channel: matterless_core::model::Channel = serde_json::from_value(serde_json::json!({
            "id": channel_id, "team_id": team_id, "type": "O", "name": "dev",
        }))
        .expect("a channel");
        store.upsert_channels(&[channel]).expect("stored");
        store
            .upsert_posts(&[said("p1", channel_id)])
            .expect("stored");
    }

    fn said(id: &str, channel_id: &str) -> matterless_core::Post {
        serde_json::from_value(serde_json::json!({
            "id": id, "channel_id": channel_id, "user_id": "u1",
            "create_at": 1, "update_at": 1, "message": "hello",
        }))
        .expect("a post")
    }

    fn team(id: &str, name: &str) -> matterless_core::model::Team {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "display_name": name,
        }))
        .expect("a team")
    }

    /// The shape Mattermost's own links have, and the trailing slash a server
    /// address may or may not carry.
    #[test]
    fn a_permalink_names_the_team_the_channel_is_in() {
        let store = Store::open_in_memory().expect("a store");
        store
            .upsert_teams(&[team("t1", "voyager"), team("t2", "northwind")])
            .expect("teams");
        stored(&store, "c1", "t1");

        assert_eq!(
            permalink(&store, "https://chat.invalid", "p1").as_deref(),
            Some("https://chat.invalid/voyager/pl/p1")
        );
        assert_eq!(
            permalink(&store, "https://chat.invalid/", "p1").as_deref(),
            Some("https://chat.invalid/voyager/pl/p1")
        );
    }

    /// A direct message has no team of its own, so any team the reader is on
    /// resolves the link rather than the link being unbuildable.
    #[test]
    fn a_direct_message_borrows_a_team() {
        let store = Store::open_in_memory().expect("a store");
        store
            .upsert_teams(&[team("t2", "northwind")])
            .expect("teams");
        stored(&store, "c1", "");
        assert_eq!(
            permalink(&store, "https://chat.invalid", "p1").as_deref(),
            Some("https://chat.invalid/northwind/pl/p1")
        );
    }

    /// No team at all means no link, rather than one with a hole where the
    /// team should be: a URL that 404s is worse than an action that says it
    /// cannot.
    #[test]
    fn no_team_means_no_link() {
        let store = Store::open_in_memory().expect("a store");
        stored(&store, "c1", "");
        assert_eq!(permalink(&store, "https://chat.invalid", "p1"), None);
        // And a message this store has never met is not a link either.
        assert_eq!(permalink(&store, "https://chat.invalid", "nope"), None);
    }

    /// A name nobody has asked about is asked about; one already answered is
    /// not. Without the second half every frame would ask the server the same
    /// question again, and the answer to "is `53` an emoji" does not change.
    #[test]
    fn only_names_nobody_has_asked_about_are_asked_about() {
        let store = Store::open_in_memory().expect("a store");
        store.remember_emoji("bongo", "abc123").expect("custom");
        store.remember_emoji("53", "").expect("not custom");
        let rows = reacted_with(&["bongo", "53", "shipit"]);

        assert_eq!(unknown_emoji(&store, &rows), vec!["shipit".to_string()]);
        // And the one with an id behind it is the one that can be drawn.
        let known = custom_emoji(&store, &rows);
        assert_eq!(known.get("bongo").map(String::as_str), Some("abc123"));
        assert!(!known.contains_key("53"));
    }

    /// A custom emoji is found wherever it is written, not only in a bare
    /// paragraph.
    ///
    /// The walk knew about every wrapper except a link and a table, so an
    /// emoji used as a link's label was never asked about and never drawn: the
    /// reader got the underline under the room reserved for it and nothing
    /// else. Written as a whole message, because the shape that broke it is
    /// one somebody actually posts.
    #[test]
    fn an_emoji_is_found_inside_a_link_and_inside_a_table() {
        let store = Store::open_in_memory().expect("a store");
        store.remember_emoji("blobmorning", "3f5a").expect("custom");
        store.remember_emoji("bongo", "abc123").expect("custom");

        for body in [
            "##### Thread du Vendredi~[:blobmorning:](https://youtu.be/7SUHh)",
            "| who | mood |\n| --- | --- |\n| ada | :blobmorning: |",
            "> quoting [a **:blobmorning:** of sorts](https://example.invalid/x)",
        ] {
            let rows = wrote(body);
            assert_eq!(
                custom_emoji(&store, &rows)
                    .get("blobmorning")
                    .map(String::as_str),
                Some("3f5a"),
                "no picture for the emoji in {body:?}"
            );
        }

        // And a name nobody knows yet is still asked about from in there.
        let rows = wrote("[:bongo: :notyet:](https://example.invalid/x)");
        assert_eq!(unknown_emoji(&store, &rows), vec!["notyet".to_string()]);
    }

    /// Opening a channel marks it read, and the window replans it more than
    /// once while it is open -- on the socket signing in, say. Reading the
    /// watermark afresh each time put the divider below everything, so it
    /// flashed up and went.
    #[test]
    fn the_watermark_is_not_carried_forward_by_the_reading_of_the_channel() {
        let before = 1_783_001_649_901;
        let newest = 1_789_396_342_658;
        assert_eq!(
            super::watermark(None, before, true),
            before,
            "on the way in"
        );
        assert_eq!(
            super::watermark(Some(before), newest, true),
            before,
            "the divider stays where the reader left off"
        );
    }

    /// The one thing that does move it: asking for it.
    #[test]
    fn marking_a_message_unread_moves_the_watermark_back() {
        let before = 1_789_396_342_658;
        let asked_for = 1_783_001_649_901;
        assert_eq!(super::watermark(Some(before), asked_for, true), asked_for);
    }

    /// A membership row the sync has not fetched yet reads as zero, which is
    /// "no divider" to the planner. It must not take away one already placed.
    #[test]
    fn an_unknown_watermark_leaves_the_divider_alone() {
        assert_eq!(
            super::watermark(Some(1_783_001_649_901), 0, true),
            1_783_001_649_901
        );
        assert_eq!(
            super::watermark(None, 0, true),
            0,
            "but it is honest on the way in"
        );
    }

    /// A divider gone because the reader looked stays gone while they look,
    /// and comes back for what arrives while the window is elsewhere: the
    /// sidebar counts that as unread, and the channel has to agree.
    #[test]
    fn what_arrives_unwatched_brings_the_divider_back() {
        let seen = 1_789_396_342_658;
        assert_eq!(super::watermark(Some(0), seen, true), 0, "still looking");
        assert_eq!(super::watermark(Some(0), seen, false), seen, "looked away");
    }

    /// One post whose body is `body`, parsed the way the app parses it.
    fn wrote(body: &str) -> Vec<Row> {
        let mut rows = reacted_with(&[]);
        let Some(Row::Post { post }) = rows.first_mut() else {
            unreachable!("reacted_with makes a post")
        };
        post.nodes = Arc::new(matterless_render::markdown::parse(body));
        rows
    }
}
