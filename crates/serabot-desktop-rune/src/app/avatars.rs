//! Native bot and group avatar tiles for the Rune interface.
//!
//! The session already fetches avatar PNGs into `state.avatars`. This module
//! decodes those data URLs through Rune's image cache and draws the pixels;
//! the letter tile remains the fallback while an image is loading or missing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine as _;
use rune::{El, Image, ImageCache, SurfaceFit, el, text};
use rune_kit::Kit;
use serabot_desktop::avatars::{self, AvatarTarget};

use crate::app::App;

struct Cached {
    stamp: u64,
    loading: Image,
    shown: Option<Image>,
}

thread_local! {
    static IMAGES: RefCell<(Option<ImageCache>, HashMap<String, Cached>)> =
        RefCell::new((None, HashMap::new()));
}

fn stamp(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn decode_data_url(data_url: &str) -> Option<Vec<u8>> {
    let (head, body) = data_url.split_once(',')?;
    if !head.starts_with("data:image/") || !head.ends_with(";base64") {
        return None;
    }
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .ok()
}

/// The decoded image for `key`, or the previous one while a new version loads.
fn decoded(key: &str, stamp: u64, data_url: &str) -> Option<Image> {
    IMAGES.with_borrow_mut(|(cache, images)| {
        let cache = cache.get_or_insert_with(|| ImageCache::new(Arc::new(|| {})));
        if images.get(key).is_none_or(|cached| cached.stamp != stamp) {
            let bytes: Arc<[u8]> = Arc::from(decode_data_url(data_url)?);
            let loading = cache.load(bytes);
            let shown = images.remove(key).and_then(|cached| cached.shown);
            images.insert(
                key.to_owned(),
                Cached {
                    stamp,
                    loading,
                    shown,
                },
            );
        }
        let cached = images.get_mut(key)?;
        if cached.loading.is_ready() {
            cached.shown = Some(cached.loading.clone());
        }
        cached.shown.clone()
    })
}

fn tile(k: &Kit, glyph: &str, side: f32, image: Option<Image>) -> El {
    let mut tile = el()
        .size(side, side)
        .radius(k.radius.md)
        .center()
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_weak)
        .a11y_hidden();
    if let Some(image) = image {
        tile = tile
            .test_id("avatar-image")
            .pixels_fit(image.pixels(), SurfaceFit::Fill)
            .clip_rounded(k.radius.md);
    } else {
        let shown: String = glyph.chars().take(2).collect();
        tile = tile
            .test_id("avatar-letter")
            .child(text(shown).font(k.ty.small_medium).color(k.c.text_accent));
    }
    tile
}

/// The cached data URL for a bot or group, including bundled defaults.
pub fn data_url<'a>(app: &'a App, target: &AvatarTarget) -> Option<&'a str> {
    avatars::image_data_url(&target.key(), &app.session.state.avatars)
}

/// Never reuse decoded pixels across servers or signed-in users. The epoch is
/// a fallback before `/v1/me` has supplied the user id.
fn cache_key(app: &App, key: &str) -> String {
    let origin = app
        .session
        .credentials
        .as_ref()
        .map(|credentials| credentials.endpoint.origin().ascii_serialization())
        .unwrap_or_else(|| app.session.server.clone());
    let user = app
        .session
        .state
        .user
        .as_ref()
        .map(|user| user.id.clone())
        .unwrap_or_else(|| format!("epoch:{}", app.session.state.scope.epoch));
    format!("{origin}|{user}|{key}")
}

fn target_stamp(app: &App, key: &str, data_url: &str) -> u64 {
    let Some(image) = app.session.state.avatars.get(key) else {
        // A bundled default is immutable for the life of the process.
        return 0;
    };
    match &image.version {
        Some(version) => stamp(version),
        None if image.data_url.is_some() => stamp(data_url),
        None => 0,
    }
}

fn target(app: &App, k: &Kit, target: AvatarTarget, glyph: &str, side: f32) -> El {
    let key = target.key();
    let image = data_url(app, &target).and_then(|url| {
        let stamp = target_stamp(app, &key, url);
        decoded(&cache_key(app, &key), stamp, url)
    });
    tile(k, glyph, side, image)
}

/// A bot avatar in the chat, cards, groups and workflow surfaces.
pub fn bot(app: &App, k: &Kit, id: &str, glyph: &str, side: f32) -> El {
    target(app, k, AvatarTarget::Bot(id.to_owned()), glyph, side)
}

/// A group or channel avatar.
pub fn group(app: &App, k: &Kit, id: &str, glyph: &str, side: f32) -> El {
    target(app, k, AvatarTarget::Group(id.to_owned()), glyph, side)
}

/// The avatar for a conversation id, preferring its bot or group image.
pub fn conversation(app: &App, k: &Kit, id: &str, glyph: &str, side: f32) -> El {
    if id.starts_with("room:") {
        return group(app, k, id, glyph, side);
    }
    if let Some(bot) = id.strip_prefix("dir:") {
        return self::bot(app, k, bot, glyph, side);
    }
    if app.session.state.listed_bots.iter().any(|bot| bot.id == id) {
        return self::bot(app, k, id, glyph, side);
    }
    tile(k, glyph, side, None)
}

/// A newly picked image in the new-bot or new-group dialog.
pub fn preview(app: &App, k: &Kit, data_url: Option<&str>, glyph: &str, side: f32) -> El {
    let image = data_url.and_then(|url| {
        let stamp = stamp(url);
        let key = cache_key(app, &format!("preview:{stamp:016x}"));
        decoded(&key, stamp, url)
    });
    tile(k, glyph, side, image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serabot_desktop::avatars::{AvatarImage, png_data_url};

    #[test]
    fn cached_images_are_selected_for_native_tiles() {
        let mut app = App::offline();
        let target = AvatarTarget::Bot("analyst".into());
        assert!(data_url(&app, &target).is_some());
        app.session.state.avatars.insert(
            target.key(),
            AvatarImage {
                version: Some("v2".into()),
                data_url: Some(png_data_url(&[9, 8, 7])),
            },
        );
        assert_eq!(data_url(&app, &target), Some("data:image/png;base64,CQgH"));
    }

    #[test]
    fn cache_keys_are_scoped_to_server_and_user() {
        let user = |id: &str| serabot_desktop::AuthUser {
            id: id.into(),
            email: "member@example.invalid".into(),
            display_name: "Member".into(),
            role: "member".into(),
            session_expires_at: None,
        };
        let mut first = App::offline();
        first.session.server = "https://one.example".into();
        first.session.state.user = Some(user("u1"));
        let mut second = App::offline();
        second.session.server = "https://one.example".into();
        second.session.state.user = Some(user("u2"));
        assert_ne!(
            cache_key(&first, "bot-analyst"),
            cache_key(&second, "bot-analyst")
        );
        second.session.server = "https://two.example".into();
        assert_ne!(
            cache_key(&first, "bot-analyst"),
            cache_key(&second, "bot-analyst")
        );
    }

    #[test]
    fn invalid_data_urls_are_not_decoded() {
        assert!(decode_data_url("not a data url").is_none());
        assert!(decode_data_url("data:text/plain;base64,AA==").is_none());
        assert!(decode_data_url("data:image/png;base64,not base64").is_none());
    }
}
