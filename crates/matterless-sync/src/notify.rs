//! Whether a post should raise a Windows toast, and why.
//!
//! Firing the toast is one call; deciding is the feature. Mattermost keeps the
//! policy server-side in two places -- the user's global `notify_props` and a
//! per-channel `channel_members.notify_props` that overrides it -- and a client
//! that ignores either is worse than no client at all.
//!
//! Mention detection is the part most often got wrong, so it is tested against
//! the awkward cases rather than the easy one.

use matterless_core::model::{Post, ThreadMode, User};
use matterless_core::text::is_username_char;
use std::collections::HashMap;

/// Why a mention counted, in ascending order of how much it should interrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MentionVerdict {
    None,
    /// A custom keyword or the user's first name.
    Keyword,
    /// `@all`, `@here` or `@channel`.
    ChannelWide,
    /// `@username`.
    Direct,
}

impl MentionVerdict {
    pub fn is_mention(self) -> bool {
        self != MentionVerdict::None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyReason {
    OwnPost,
    SystemMessage,
    DoNotDisturb,
    AlreadyLooking,
    ChannelMuted,
    LevelNone,
    NoMentionAtMentionLevel,
    UnfollowedThread,
    /// A reply in a thread the reader follows, with "notify me about threads
    /// I'm following" on.
    FollowedThread,
    Mentioned,
    AllMessages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifyDecision {
    pub notify: bool,
    pub reason: NotifyReason,
    pub mention: MentionVerdict,
}

/// Everything the decision needs, gathered by the caller so this stays pure.
pub struct NotifyContext<'a> {
    pub me: &'a User,
    /// From `channel_members.notify_props` for this channel.
    pub channel_notify_props: &'a HashMap<String, String>,
    /// "online", "away", "dnd", "offline", "ooo".
    pub status: &'a str,
    pub active_channel: Option<&'a str>,
    pub window_focused: bool,
    pub thread_mode: ThreadMode,
    /// Only consulted for replies under collapsed threads.
    pub following_thread: bool,
    /// Whether the server's own list of who a live post mentions has this
    /// reader on it. The answer when there is one: the text is only read to
    /// say what kind of mention, and to guess when nothing was said.
    pub named_by_server: Option<bool>,
    /// When the server leaves the reader off, whether a mention the words
    /// show -- a keyword, an `@` in a bot's card -- still counts.
    pub count_words: bool,
    /// A direct or group message: addressed to the reader by their being in
    /// it, which Mattermost counts as a mention -- so it notifies at the
    /// mentions-only level, which is the default.
    pub direct: bool,
}

/// True when `needle` appears in `haystack` on word boundaries, case-insensitive.
fn contains_word(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(found) = haystack_lower[from..].find(needle_lower) {
        let start = from + found;
        let end = start + needle_lower.len();
        let before_ok = start == 0
            || !haystack_lower[..start]
                .chars()
                .next_back()
                .is_some_and(|character| character.is_alphanumeric());
        let after_ok = end == haystack_lower.len()
            || !haystack_lower[end..]
                .chars()
                .next()
                .is_some_and(|character| character.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
        if from >= haystack_lower.len() {
            break;
        }
    }
    false
}

/// Every `@token` in the message, lowercased, with trailing punctuation trimmed
/// progressively -- `@ada.` must match the username `gaetan`, while
/// `@adai` must not.
fn at_mentions(message: &str) -> Vec<String> {
    let mut found = Vec::new();
    let characters: Vec<char> = message.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        if characters[index] != '@' {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < characters.len() && is_username_char(characters[end]) {
            end += 1;
        }
        if end > index + 1 {
            let token: String = characters[index + 1..end]
                .iter()
                .collect::<String>()
                .to_lowercase();
            // The full token plus each trailing-punctuation trim.
            let mut candidate = token.as_str();
            found.push(candidate.to_string());
            while let Some(trimmed) = candidate
                .strip_suffix('.')
                .or_else(|| candidate.strip_suffix('-'))
                .or_else(|| candidate.strip_suffix('_'))
            {
                found.push(trimmed.to_string());
                candidate = trimmed;
            }
        }
        index = end.max(index + 1);
    }
    found
}

/// Resolves the strongest mention the post contains for this user.
pub fn resolve_mention(post: &Post, context: &NotifyContext<'_>) -> MentionVerdict {
    let read = read_mention(post, context);
    let verdict = match context.named_by_server {
        Some(false) if !context.count_words => MentionVerdict::None,
        Some(true) if read == MentionVerdict::None => MentionVerdict::Direct,
        _ => read,
    };
    match (verdict, context.direct) {
        (MentionVerdict::None, true) => MentionVerdict::Direct,
        (verdict, _) => verdict,
    }
}

/// What the words say, which is a guess at what the server decided.
fn read_mention(post: &Post, context: &NotifyContext<'_>) -> MentionVerdict {
    let said = mentionable(post);
    let message_lower = said.to_lowercase();
    let mentions = at_mentions(&said);
    let username_lower = context.me.username.to_lowercase();

    if !username_lower.is_empty() && mentions.iter().any(|token| token == &username_lower) {
        return MentionVerdict::Direct;
    }

    // @all/@here/@channel are suppressible per user.
    let channel_wide_enabled =
        context.me.notify_props.get("channel").map(String::as_str) != Some("false");
    if channel_wide_enabled
        && mentions
            .iter()
            .any(|token| matches!(token.as_str(), "all" | "here" | "channel"))
    {
        return MentionVerdict::ChannelWide;
    }

    for keyword in mention_words(context.me) {
        if contains_word(&message_lower, &keyword.to_lowercase()) {
            return MentionVerdict::Keyword;
        }
    }

    MentionVerdict::None
}

/// The desktop notification level in force, after the per-channel override.
fn desktop_level(context: &NotifyContext<'_>) -> String {
    let channel_level = context
        .channel_notify_props
        .get("desktop")
        .map(String::as_str)
        .unwrap_or("default");
    if channel_level != "default" {
        return channel_level.to_string();
    }
    context
        .me
        .notify_props
        .get("desktop")
        .cloned()
        .unwrap_or_else(|| "mention".to_string())
}

/// Whether replies in followed threads notify: the channel's own choice
/// unless it defers, then the reader's, and on when neither says, which is the
/// official client's default.
fn threads_level(context: &NotifyContext<'_>) -> String {
    let channel_level = context
        .channel_notify_props
        .get("desktop_threads")
        .map(String::as_str)
        .unwrap_or("default");
    if channel_level != "default" {
        return channel_level.to_string();
    }
    context
        .me
        .notify_props
        .get("desktop_threads")
        .cloned()
        .unwrap_or_else(|| "all".to_string())
}

/// The words that mention this reader without an `@`: their mention keys,
/// and their first name when they asked for it.
pub fn mention_words(me: &User) -> Vec<String> {
    let mut words: Vec<String> = me
        .notify_props
        .get("mention_keys")
        .map(String::as_str)
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|keyword| !keyword.is_empty())
        .map(str::to_string)
        .collect();
    if me.notify_props.get("first_name").map(String::as_str) == Some("true")
        && !me.first_name.is_empty()
    {
        words.push(me.first_name.clone());
    }
    words
}

/// The words a mention can be in: the message, and what a bot put in its
/// attachments -- a build failure names whoever broke it in the card, with an
/// `@`, and the message above it never does.
fn mentionable(post: &Post) -> String {
    let mut said = post.message.clone();
    let attachments = post
        .props
        .get("attachments")
        .and_then(|value| value.as_array());
    for attachment in attachments.into_iter().flatten() {
        let fields = attachment
            .get("fields")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
            .flat_map(|field| [field.get("title"), field.get("value")]);
        let parts = ["pretext", "title", "text"]
            .into_iter()
            .map(|key| attachment.get(key))
            .chain(fields);
        for part in parts.flatten().filter_map(|value| value.as_str()) {
            said.push('\n');
            said.push_str(part);
        }
    }
    said
}

fn is_muted(context: &NotifyContext<'_>) -> bool {
    context
        .channel_notify_props
        .get("mark_unread")
        .map(String::as_str)
        == Some("mention")
}

/// The whole policy, in the order the checks have to happen.
pub fn decide(post: &Post, context: &NotifyContext<'_>) -> NotifyDecision {
    let mention = resolve_mention(post, context);
    let decision = |notify: bool, reason: NotifyReason| NotifyDecision {
        notify,
        reason,
        mention,
    };

    if post.user_id == context.me.id {
        // Includes the optimistic echo of a message we just sent.
        return decision(false, NotifyReason::OwnPost);
    }
    if post.is_system() {
        return decision(false, NotifyReason::SystemMessage);
    }
    if matches!(context.status, "dnd" | "ooo") {
        return decision(false, NotifyReason::DoNotDisturb);
    }
    if context.window_focused && context.active_channel == Some(post.channel_id.as_str()) {
        // The webapp stays quiet for the channel you are already reading.
        return decision(false, NotifyReason::AlreadyLooking);
    }

    // Under collapsed threads a reply only notifies if the thread is followed,
    // unless it mentions you: a keyword or @here is a mention too, and the
    // server follows the thread for you on any of them.
    if context.thread_mode == ThreadMode::Collapsed
        && post.is_reply()
        && !context.following_thread
        && !mention.is_mention()
    {
        return decision(false, NotifyReason::UnfollowedThread);
    }

    if is_muted(context) && !mention.is_mention() {
        return decision(false, NotifyReason::ChannelMuted);
    }

    let level = desktop_level(context);
    // A followed thread is its own setting, beside the channel's level: with
    // the level at mentions, which is most people's, a reply in a thread
    // the reader follows was dropped, where the official client notifies.
    if context.thread_mode == ThreadMode::Collapsed
        && post.is_reply()
        && context.following_thread
        && level != "none"
        && !mention.is_mention()
        && threads_level(context) == "all"
    {
        return decision(true, NotifyReason::FollowedThread);
    }

    match level.as_str() {
        "none" => decision(false, NotifyReason::LevelNone),
        "mention" => {
            if mention.is_mention() {
                decision(true, NotifyReason::Mentioned)
            } else {
                decision(false, NotifyReason::NoMentionAtMentionLevel)
            }
        }
        // "all" and anything unrecognised behave as all.
        _ => {
            if mention.is_mention() {
                decision(true, NotifyReason::Mentioned)
            } else {
                decision(true, NotifyReason::AllMessages)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matterless_core::model::PostMetadata;

    fn me() -> User {
        let mut notify_props = HashMap::new();
        notify_props.insert("desktop".into(), "mention".into());
        notify_props.insert("first_name".into(), "false".into());
        notify_props.insert("mention_keys".into(), String::new());
        User {
            props: Default::default(),
            id: "me".into(),
            username: "ada".into(),
            first_name: "Gaetan".into(),
            last_name: "Deturche".into(),
            nickname: String::new(),
            email: String::new(),
            position: String::new(),
            last_picture_update: 0,
            notify_props,
            roles: String::new(),
        }
    }

    fn post_from(author: &str, message: &str) -> Post {
        Post {
            id: "p1".into(),
            channel_id: "c1".into(),
            user_id: author.into(),
            root_id: String::new(),
            create_at: 100,
            update_at: 100,
            edit_at: 0,
            delete_at: 0,
            message: message.into(),
            post_type: String::new(),
            file_ids: Vec::new(),
            props: serde_json::Value::Null,
            metadata: PostMetadata::default(),
            pending_post_id: String::new(),
            is_pinned: false,
        }
    }

    fn context<'a>(
        user: &'a User,
        channel_props: &'a HashMap<String, String>,
    ) -> NotifyContext<'a> {
        NotifyContext {
            me: user,
            channel_notify_props: channel_props,
            status: "online",
            active_channel: None,
            window_focused: false,
            thread_mode: ThreadMode::Flat,
            following_thread: false,
            named_by_server: None,
            count_words: false,
            direct: false,
        }
    }

    /// A direct message asks the reader whatever it says, so it notifies at
    /// the mentions-only level that is most people's -- and the taskbar
    /// button flashes for it, which it did not.
    #[test]
    fn a_direct_message_notifies_at_the_mention_level() {
        let user = me();
        let props = HashMap::new();
        let hello = post_from("other", "salut, une question");
        let mut ctx = context(&user, &props);
        assert!(
            !decide(&hello, &ctx).notify,
            "a channel's plain message does not"
        );
        ctx.direct = true;
        ctx.named_by_server = Some(false);
        let decided = decide(&hello, &ctx);
        assert_eq!(decided.mention, MentionVerdict::Direct);
        assert!(decided.notify, "{:?}", decided.reason);
    }

    /// What the server says a live post mentions outranks what the words
    /// seem to: a name in a bot's list of recent changes is not a mention
    /// when the server does not count it, and a mention the words do not
    /// show -- a group the reader is in -- is one when it does.
    #[test]
    fn the_server_decides_who_a_live_post_mentions() {
        let user = me();
        let props = HashMap::new();
        let mut card = post_from("bot", "Failed");
        card.props = serde_json::json!({
            "attachments": [{"text": "Previous changes:\n- 216211 by @ada"}]
        });
        let mut ctx = context(&user, &props);
        ctx.named_by_server = Some(false);
        assert_eq!(decide(&card, &ctx).mention, MentionVerdict::None);
        // Unless the reader asked for what the words say to count too.
        ctx.count_words = true;
        assert_eq!(decide(&card, &ctx).mention, MentionVerdict::Direct);
        ctx.count_words = false;

        let grouped = post_from("other", "@rendering can someone look?");
        ctx.named_by_server = Some(true);
        let decided = decide(&grouped, &ctx);
        assert_eq!(decided.mention, MentionVerdict::Direct);
        assert!(decided.notify, "{:?}", decided.reason);
    }

    #[test]
    fn a_direct_mention_wins() {
        let user = me();
        let props = HashMap::new();
        let decision = decide(
            &post_from("other", "hey @ada look at this"),
            &context(&user, &props),
        );
        assert_eq!(decision.mention, MentionVerdict::Direct);
        assert!(decision.notify);
    }

    #[test]
    fn trailing_punctuation_still_mentions_but_a_longer_name_does_not() {
        let user = me();
        let props = HashMap::new();
        let ctx = context(&user, &props);

        assert_eq!(
            resolve_mention(&post_from("other", "thanks @ada."), &ctx),
            MentionVerdict::Direct,
            "a trailing period must not break the match"
        );
        assert_eq!(
            resolve_mention(&post_from("other", "ping @ada, please"), &ctx),
            MentionVerdict::Direct
        );
        assert_eq!(
            resolve_mention(&post_from("other", "cc @adai"), &ctx),
            MentionVerdict::None,
            "a longer username must NOT match -- this is the classic false positive"
        );
        assert_eq!(
            resolve_mention(&post_from("other", "mail ada@example.com"), &ctx),
            MentionVerdict::None,
            "an email address is not a mention of gaetan"
        );
    }

    #[test]
    fn channel_wide_mentions_can_be_suppressed_by_the_user() {
        let mut user = me();
        let props = HashMap::new();
        assert_eq!(
            resolve_mention(
                &post_from("other", "@here standup in 5"),
                &context(&user, &props)
            ),
            MentionVerdict::ChannelWide
        );

        user.notify_props.insert("channel".into(), "false".into());
        assert_eq!(
            resolve_mention(
                &post_from("other", "@here standup in 5"),
                &context(&user, &props)
            ),
            MentionVerdict::None
        );
    }

    #[test]
    fn keywords_and_first_name_match_on_word_boundaries() {
        let mut user = me();
        user.notify_props
            .insert("mention_keys".into(), "nanite, lumen".into());
        let props = HashMap::new();

        assert_eq!(
            resolve_mention(
                &post_from("other", "the Nanite path is slow"),
                &context(&user, &props)
            ),
            MentionVerdict::Keyword
        );
        assert_eq!(
            resolve_mention(
                &post_from("other", "nanitex is not a word"),
                &context(&user, &props)
            ),
            MentionVerdict::None,
            "keywords must not match inside a longer word"
        );

        user.notify_props.insert("first_name".into(), "true".into());
        assert_eq!(
            resolve_mention(
                &post_from("other", "ask Gaetan about it"),
                &context(&user, &props)
            ),
            MentionVerdict::Keyword,
            "first-name matching is opt-in and this user opted in"
        );
    }

    #[test]
    fn own_posts_and_system_messages_never_notify() {
        let user = me();
        let props = HashMap::new();
        let ctx = context(&user, &props);

        let mine = post_from("me", "@ada talking to myself");
        assert_eq!(decide(&mine, &ctx).reason, NotifyReason::OwnPost);

        let mut joined = post_from("other", "someone joined");
        joined.post_type = "system_join_channel".into();
        assert_eq!(decide(&joined, &ctx).reason, NotifyReason::SystemMessage);
    }

    #[test]
    fn dnd_and_the_channel_youre_reading_stay_quiet() {
        let user = me();
        let props = HashMap::new();

        let mut ctx = context(&user, &props);
        ctx.status = "dnd";
        assert_eq!(
            decide(&post_from("other", "@ada urgent"), &ctx).reason,
            NotifyReason::DoNotDisturb
        );

        let mut ctx = context(&user, &props);
        ctx.active_channel = Some("c1");
        ctx.window_focused = true;
        assert_eq!(
            decide(&post_from("other", "@ada hi"), &ctx).reason,
            NotifyReason::AlreadyLooking
        );

        // Same channel but the window is elsewhere: notify.
        let mut ctx = context(&user, &props);
        ctx.active_channel = Some("c1");
        ctx.window_focused = false;
        assert!(decide(&post_from("other", "@ada hi"), &ctx).notify);
    }

    #[test]
    fn the_per_channel_override_beats_the_global_level() {
        let mut user = me();
        user.notify_props.insert("desktop".into(), "all".into());

        // Global "all" would notify, but this channel says mentions only.
        let mut channel_props = HashMap::new();
        channel_props.insert("desktop".to_string(), "mention".to_string());
        let ctx = context(&user, &channel_props);
        assert_eq!(
            decide(&post_from("other", "just chatting"), &ctx).reason,
            NotifyReason::NoMentionAtMentionLevel
        );

        // "default" defers back to the global level.
        let mut channel_props = HashMap::new();
        channel_props.insert("desktop".to_string(), "default".to_string());
        let ctx = context(&user, &channel_props);
        assert_eq!(
            decide(&post_from("other", "just chatting"), &ctx).reason,
            NotifyReason::AllMessages
        );
    }

    #[test]
    fn a_muted_channel_only_notifies_on_a_mention() {
        let mut user = me();
        user.notify_props.insert("desktop".into(), "all".into());
        let mut channel_props = HashMap::new();
        channel_props.insert("mark_unread".to_string(), "mention".to_string());
        let ctx = context(&user, &channel_props);

        assert_eq!(
            decide(&post_from("other", "background noise"), &ctx).reason,
            NotifyReason::ChannelMuted
        );
        assert!(decide(&post_from("other", "@ada look"), &ctx).notify);
    }

    #[test]
    fn collapsed_threads_mute_unfollowed_replies_but_not_direct_mentions() {
        let mut user = me();
        user.notify_props.insert("desktop".into(), "all".into());
        let props = HashMap::new();

        let mut reply = post_from("other", "more on this");
        reply.root_id = "root1".into();

        let mut ctx = context(&user, &props);
        ctx.thread_mode = ThreadMode::Collapsed;
        ctx.following_thread = false;
        assert_eq!(decide(&reply, &ctx).reason, NotifyReason::UnfollowedThread);

        ctx.following_thread = true;
        assert!(decide(&reply, &ctx).notify, "a followed thread notifies");

        // Being named outright cuts through regardless.
        let mut named = post_from("other", "@ada thoughts?");
        named.root_id = "root1".into();
        ctx.following_thread = false;
        assert!(decide(&named, &ctx).notify);
    }

    /// A bot's card names people in its attachment, not its message: the
    /// failed build says who broke it there, and that is a mention.
    #[test]
    fn a_name_in_an_attachment_is_a_mention() {
        let user = me();
        let props: HashMap<String, String> =
            [("mark_unread".to_string(), "mention".to_string())].into();
        let mut card = post_from("bot", "### Client Build Failed");
        card.props = serde_json::json!({
            "attachments": [{"text": "Previous changes:\n- 216211 by @ada"}]
        });
        let decided = decide(&card, &context(&user, &props));
        assert_eq!(decided.mention, MentionVerdict::Direct);
        assert!(decided.notify, "{:?}", decided.reason);
    }

    /// A keyword is a mention as much as `@name` is: through a muted channel
    /// and an unfollowed thread both, the way a bot's "by ada" asks the
    /// person it names.
    #[test]
    fn a_keyword_reaches_through_a_muted_channel_and_an_unfollowed_thread() {
        let mut user = me();
        user.notify_props
            .insert("mention_keys".into(), "ada.lovelace".into());
        let props: HashMap<String, String> =
            [("mark_unread".to_string(), "mention".to_string())].into();
        let mut reply = post_from("bot", "Cook failed on commit 216324 by ada.lovelace");
        reply.root_id = "root1".into();

        let mut ctx = context(&user, &props);
        ctx.thread_mode = ThreadMode::Collapsed;
        ctx.following_thread = false;
        let decided = decide(&reply, &ctx);
        assert_eq!(decided.mention, MentionVerdict::Keyword);
        assert!(decided.notify, "{:?}", decided.reason);
    }

    /// A followed thread notifies at the mentions-only level too, as long as
    /// "threads I'm following" is on -- which it is unless turned off.
    #[test]
    fn a_followed_thread_notifies_at_the_mention_level() {
        let mut user = me();
        user.notify_props.insert("desktop".into(), "mention".into());
        let props = HashMap::new();
        let mut reply = post_from("other", "more on this");
        reply.root_id = "root1".into();

        let mut ctx = context(&user, &props);
        ctx.thread_mode = ThreadMode::Collapsed;
        ctx.following_thread = true;
        assert_eq!(decide(&reply, &ctx).reason, NotifyReason::FollowedThread);

        user.notify_props
            .insert("desktop_threads".into(), "mention".into());
        let ctx = NotifyContext {
            thread_mode: ThreadMode::Collapsed,
            following_thread: true,
            ..context(&user, &props)
        };
        assert_eq!(
            decide(&reply, &ctx).reason,
            NotifyReason::NoMentionAtMentionLevel
        );
    }
}

/// What a notification says, read from the store.
///
/// Beside `decide` because they are two halves of one thing: that answers
/// whether to interrupt somebody, and this answers what to interrupt them with.
/// Both shells need both, and a second copy of either would drift.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Announcement {
    /// False when the author is still an id rather than a name, so a caller can
    /// fetch the profile and say it properly a moment later.
    pub resolved: bool,
    pub author: String,
    pub author_id: String,
    /// The conversation it came from, for the title.
    pub channel: String,
    pub preview: String,
    /// Which of the three kinds it came from, because each is announced
    /// differently.
    pub kind: Kind,
    /// A reply in a thread, which says so: otherwise it reads as a message in
    /// the channel, and the reader looks for it there.
    pub reply: bool,
}

/// What sort of conversation a notification came from.
///
/// Three, not a `direct` flag. The flag treated a group as a direct message,
/// and for a direct message the author *is* the conversation -- so a group's
/// notification said a name and nothing about which group, which is no use
/// when you are in nine of them with overlapping membership.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Channel,
    Direct,
    Group,
}

/// Reads what a notification for this post should say.
///
/// Falls back to ids rather than failing: a notification with an ugly name
/// still tells you something happened, where no notification tells you nothing.
pub fn announce(store: &matterless_store::Store, post_id: &str, me_id: &str) -> Announcement {
    let Ok(Some(post)) = store.post(post_id) else {
        return Announcement::default();
    };
    let known = store
        .users_by_ids(std::slice::from_ref(&post.user_id))
        .ok()
        .and_then(|found| {
            found
                .get(&post.user_id)
                .map(|user| matterless_render::display_name(user, &store.name_display(me_id)))
        });
    // The reader's own name, so it can be taken out of a group's membership:
    // a group is called by everybody in it *except* you, and reading your own
    // name in the title of a notification addressed to you says nothing.
    let names = store
        .users_by_ids(std::slice::from_ref(&me_id.to_string()))
        .map(|found| {
            found
                .into_iter()
                .map(|(id, user)| (id, user.username))
                .collect()
        })
        .unwrap_or_default();
    let (channel, kind) = conversation_label(
        store.channel(&post.channel_id).ok().flatten(),
        me_id,
        &names,
    );
    Announcement {
        resolved: known.is_some(),
        reply: !post.root_id.is_empty(),
        author: known.unwrap_or_else(|| post.user_id.clone()),
        author_id: post.user_id,
        channel,
        preview: preview_of(&post.message),
        kind,
    }
}

/// What to call the conversation a notification came from.
///
/// Through the sidebar's own `label`, which is the one place that knows: a
/// group is its membership less the reader, a direct message is the other
/// person, and a channel is its name. A second answer here is how a toast
/// comes to name a conversation the sidebar calls something else.
pub fn conversation_label(
    channel: Option<matterless_core::Channel>,
    me_id: &str,
    names: &std::collections::HashMap<String, String>,
) -> (String, Kind) {
    let Some(channel) = channel else {
        // Not held locally yet. An empty title leaves the caller to fall back.
        return (String::new(), Kind::Channel);
    };
    let kind = match channel.channel_type.as_str() {
        "D" => Kind::Direct,
        "G" => Kind::Group,
        _ => Kind::Channel,
    };
    (matterless_sidebar::label(&channel, me_id, names), kind)
}

/// One line of the message, short enough for a toast, as it reads rather than
/// as it was written.
///
/// Windows puts a notification's text on screen exactly as given, so the
/// markdown went with it: `**`, backticks and `[text](url)` in the middle of
/// the one line a reader gets. Flattened first and cut after, so the cut
/// never leaves half a mark behind either.
pub fn preview_of(message: &str) -> String {
    let read =
        matterless_render::markdown::plain_text(&matterless_render::markdown::parse(message));
    let single_line: String = read.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = single_line.chars().take(140).collect();
    if single_line.chars().count() > 140 {
        short.push('…');
    }
    short
}

#[cfg(test)]
mod announcing {
    use super::{Kind, conversation_label, preview_of};
    use matterless_core::Channel;
    use std::collections::HashMap;

    /// The reader, by the only name a group's membership is written in.
    fn me() -> HashMap<String, String> {
        HashMap::from([("u-me".to_string(), "gaetan".to_string())])
    }

    fn channel(kind: &str, display: &str, name: &str) -> Channel {
        Channel {
            id: "c1".into(),
            team_id: String::new(),
            channel_type: kind.into(),
            name: name.into(),
            display_name: display.into(),
            total_msg_count: 0,
            total_msg_count_root: 0,
            last_post_at: 0,
            delete_at: 0,
        }
    }

    /// A channel is named by itself, and knows it is one.
    #[test]
    fn a_channel_is_named_by_itself() {
        assert_eq!(
            conversation_label(Some(channel("O", "Dev", "dev")), "u-me", &me()),
            ("Dev".to_string(), Kind::Channel)
        );
        // No display name at all: its name is at least readable.
        assert_eq!(
            conversation_label(Some(channel("O", "", "dev")), "u-me", &me()),
            ("dev".to_string(), Kind::Channel)
        );
        // Not held locally yet, which leaves the caller to fall back.
        assert_eq!(
            conversation_label(None, "u-me", &me()),
            (String::new(), Kind::Channel)
        );
    }

    /// A group is named by everybody in it except the reader.
    ///
    /// It used to be named "Group Message" -- the kind, not the group -- and
    /// announced as though it were a direct message, so a toast said one
    /// person's name and nothing about which conversation. With nine groups of
    /// overlapping membership that is the whole question a reader has.
    #[test]
    fn a_group_is_named_by_who_is_in_it() {
        let (label, kind) = conversation_label(
            Some(channel("G", "alex, florine, gaetan, leo", "hashed")),
            "u-me",
            &me(),
        );
        assert_eq!(kind, Kind::Group);
        assert_eq!(
            label, "alex, florine, leo",
            "the reader is not in the title"
        );
    }

    /// A direct message knows what it is, which is what decides that the
    /// person is the title and not the body.
    #[test]
    fn a_direct_message_says_so() {
        let (_, kind) = conversation_label(Some(channel("D", "", "a__b")), "u-me", &me());
        assert_eq!(kind, Kind::Direct);
    }

    /// A toast is one line, so a message that is many becomes one.
    #[test]
    fn a_preview_is_a_single_line() {
        assert_eq!(preview_of("one\n\n  two  \nthree"), "one two three");
    }

    /// What a reader sees, not the marks that make it: emphasis, code,
    /// strikethrough and a link's words rather than its address.
    #[test]
    fn a_preview_reads_without_its_markdown() {
        assert_eq!(
            preview_of(
                "**Fixed** the `bake` in [CL 208350](https://swarm.example/208350), ~~not~~ yet :tada:"
            ),
            "Fixed the bake in CL 208350, not yet 🎉"
        );
        assert_eq!(
            preview_of(
                "# Heading

> quoted

```rust
fn main() {}
```"
            ),
            "Heading quoted fn main() {}"
        );
        assert_eq!(
            preview_of(
                "- one
- two"
            ),
            "one two"
        );
    }

    #[test]
    fn a_long_preview_is_cut_and_marked() {
        let long = "x".repeat(200);
        let preview = preview_of(&long);
        assert_eq!(preview.chars().count(), 141);
        assert!(preview.ends_with('…'));
    }
}
