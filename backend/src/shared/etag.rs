use axum::{
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use sha1::{Digest, Sha1};

use crate::shared::game::GameListEntry;
use crate::shared::wire::encode_game_list;
use scoreboard_wire as wire;

/// First 16 hex chars of SHA-1 over a list body as it is sent, so the tag
/// changes with every field the body carries. Its version byte is one of them:
/// a unit that cannot read this version must never be told 304, or it would
/// count its poll as good and not find out that it needs an update.
pub(crate) fn list_body_etag(body: &[u8]) -> String {
    hex::encode(&Sha1::digest(body)[..8])
}

/// True when the client asked for the packed binary format (see `wire.rs`). A
/// substring match, so parameters after the media type are ignored: released
/// firmware asks for game details with `; ext=2` and must keep being served.
pub(crate) fn wants_struct(headers: &HeaderMap) -> bool {
    headers.get_all(header::ACCEPT).iter().any(|v| {
        v.to_str()
            .map(|s| s.contains(wire::STRUCT_CONTENT_TYPE))
            .unwrap_or(false)
    })
}

/// Build a 200-or-304 response for a games-list endpoint from the entries,
/// the client's `If-None-Match` header, and the negotiated format. Shared by
/// every sport — the list wire encoding is sport-agnostic.
///
/// Each representation has its own ETag (with `Vary: Accept`), over its own
/// body, because they do not carry the same things: the packed list leaves out
/// the rows a unit has no room for, and under its tag a browser would be told
/// that a score in one of those had not changed.
pub(crate) fn games_response(
    entries: Vec<GameListEntry>,
    if_none_match: Option<&str>,
    use_struct: bool,
) -> Response {
    let (content_type, body) = if use_struct {
        (wire::STRUCT_CONTENT_TYPE, encode_game_list(&entries))
    } else {
        let body = serde_json::to_vec(&entries).expect("plain fields always serialize");
        ("application/json", body)
    };
    let quoted = format!("\"{}\"", list_body_etag(&body));

    if if_none_match == Some(quoted.as_str()) {
        return (
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, quoted.as_str()), (header::VARY, "Accept")],
        )
            .into_response();
    }

    (
        [
            (header::ETAG, quoted.as_str()),
            (header::VARY, "Accept"),
            (header::CONTENT_TYPE, content_type),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::game::GameState;
    use axum::body::to_bytes;

    fn entries(xs: &[(&str, GameState)]) -> Vec<GameListEntry> {
        xs.iter()
            .map(|(id, state)| GameListEntry {
                id: id.to_string(),
                state: *state,
                stopped: false,
                arrow: None,
                called_off: false,
                row: None,
            })
            .collect()
    }

    fn etag_header(resp: &Response) -> &str {
        resp.headers()
            .get(header::ETAG)
            .expect("etag header present")
            .to_str()
            .unwrap()
    }

    #[tokio::test]
    async fn returns_200_with_etag_when_no_if_none_match() {
        let resp = games_response(
            entries(&[
                ("401570001", GameState::Live),
                ("401570002", GameState::Final),
            ]),
            None,
            false,
        );
        assert_eq!(resp.status(), StatusCode::OK);
        let tag = etag_header(&resp).to_string();
        assert!(tag.starts_with('"') && tag.ends_with('"'));
        assert_eq!(tag.len(), 18);
        let body = to_bytes(resp.into_body(), 4096).await.unwrap();
        assert!(!body.is_empty());
    }

    #[tokio::test]
    async fn returns_304_without_body_when_if_none_match_matches() {
        let list = entries(&[
            ("401570002", GameState::Live),
            ("401570001", GameState::Pregame),
        ]);
        let tag = etag_header(&games_response(list.clone(), None, true)).to_string();
        let resp = games_response(list, Some(tag.as_str()), true);
        assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(etag_header(&resp), tag);
        let body = to_bytes(resp.into_body(), 4096).await.unwrap();
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn etag_busts_when_a_game_flips_state_with_identical_ids() {
        // Same id set, one game pregame → live: the 304 must break.
        let before = entries(&[
            ("401570001", GameState::Pregame),
            ("401570002", GameState::Live),
        ]);
        let before_tag = etag_header(&games_response(before, None, true)).to_string();

        let after = entries(&[
            ("401570001", GameState::Live),
            ("401570002", GameState::Live),
        ]);
        let resp = games_response(after, Some(before_tag.as_str()), true);

        assert_eq!(resp.status(), StatusCode::OK);
        assert_ne!(etag_header(&resp), before_tag);
    }

    #[tokio::test]
    async fn struct_list_opens_with_its_version_and_count() {
        let list = entries(&[
            ("401570729", GameState::Pregame),
            ("401570001", GameState::Live),
        ]);
        let resp = games_response(list, None, true);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            wire::STRUCT_CONTENT_TYPE
        );
        let body = to_bytes(resp.into_body(), 4096).await.unwrap();
        assert_eq!(body[0], wire::games::LIST_VERSION);
        assert_eq!(body[1], 2); // count
        assert_eq!(body[2], wire::GameState::Pregame.code()); // first game's state byte
    }
}
