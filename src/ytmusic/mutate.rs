//! Single-action, confirmation-token-gated YouTube Music account mutations.
//!
//! Every write function strictly refuses an empty `confirmed_token` and
//! requires authenticated cookie headers. No bulk write helpers exist.

use crate::ytmusic::{InnerTubeClient, YtError};
use serde_json::{json, Value};

fn require_token(confirmed_token: &str) -> Result<(), YtError> {
    if confirmed_token.trim().is_empty() {
        return Err(YtError::ConfirmationRequired(
            "confirmation token required for YouTube Music account mutation".to_string(),
        ));
    }
    Ok(())
}

pub fn like(
    client: &InnerTubeClient,
    video_id: &str,
    confirmed_token: &str,
) -> Result<Value, YtError> {
    require_token(confirmed_token)?;
    client.require_auth()?;
    client.post_json(
        "like/like",
        json!({ "target": { "videoId": video_id } }),
        true,
    )
}

pub fn unlike(
    client: &InnerTubeClient,
    video_id: &str,
    confirmed_token: &str,
) -> Result<Value, YtError> {
    require_token(confirmed_token)?;
    client.require_auth()?;
    client.post_json(
        "like/removelike",
        json!({ "target": { "videoId": video_id } }),
        true,
    )
}

pub fn create_playlist(
    client: &InnerTubeClient,
    title: &str,
    description: Option<&str>,
    confirmed_token: &str,
) -> Result<Value, YtError> {
    require_token(confirmed_token)?;
    client.require_auth()?;
    client.post_json(
        "playlist/create",
        json!({
            "title": title,
            "description": description.unwrap_or(""),
            "privacyStatus": "PRIVATE"
        }),
        true,
    )
}

pub fn add_to_playlist(
    client: &InnerTubeClient,
    playlist_id: &str,
    video_id: &str,
    confirmed_token: &str,
) -> Result<Value, YtError> {
    require_token(confirmed_token)?;
    client.require_auth()?;
    let pid = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    client.post_json(
        "browse/edit_playlist",
        json!({
            "playlistId": pid,
            "actions": [{
                "action": "ACTION_ADD_VIDEO",
                "addedVideoId": video_id
            }]
        }),
        true,
    )
}

pub fn remove_from_playlist(
    client: &InnerTubeClient,
    playlist_id: &str,
    set_video_id: &str,
    video_id: Option<&str>,
    confirmed_token: &str,
) -> Result<Value, YtError> {
    require_token(confirmed_token)?;
    client.require_auth()?;
    let pid = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let mut act = json!({
        "action": "ACTION_REMOVE_VIDEO",
        "setVideoId": set_video_id
    });
    if let Some(vid) = video_id {
        act["removedVideoId"] = Value::String(vid.to_string());
    }
    client.post_json(
        "browse/edit_playlist",
        json!({
            "playlistId": pid,
            "actions": [act]
        }),
        true,
    )
}
