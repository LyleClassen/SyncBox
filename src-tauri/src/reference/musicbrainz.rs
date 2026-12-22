//! MusicBrainz's web service (<https://musicbrainz.org/doc/MusicBrainz_API>):
//! a recording id in, the genres its users voted for out. When the recording
//! has none, its release group's are used. Genres come from tags, which
//! MusicBrainz publishes under CC BY-NC-SA 3.0 (ADR-0012).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{GenreVotes, LookupError, ReferenceValues, ValueSource};
use crate::analysis::MAX_RANKED;

/// The source name stored with each Reference Value.
pub const SOURCE: &str = "musicbrainz";

const URL: &str = "https://musicbrainz.org/ws/2";
/// MusicBrainz allows 1 request a second from each address; the extra tenth
/// is a margin.
const MIN_INTERVAL: Duration = Duration::from_millis(1100);
const TIMEOUT: Duration = Duration::from_secs(20);
/// MusicBrainz asks for `App/Version ( contact-url )`. Nothing personal.
const USER_AGENT: &str = concat!(
    "SyncBox/",
    env!("CARGO_PKG_VERSION"),
    " ( ",
    env!("CARGO_PKG_REPOSITORY"),
    " )"
);

pub struct MusicBrainz {
    agent: ureq::Agent,
    /// When the last request was allowed to start.
    last: Mutex<Option<Instant>>,
}

impl Default for MusicBrainz {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicBrainz {
    pub fn new() -> Self {
        Self {
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(TIMEOUT))
                .https_only(true)
                .http_status_as_error(false)
                .user_agent(USER_AGENT)
                .build()
                .into(),
            last: Mutex::new(None),
        }
    }

    /// Waits until the next request may start.
    fn throttle(&self) {
        // Held while waiting, so callers on other threads queue up behind.
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::sleep(wait_before_next(*last, Instant::now()));
        *last = Some(Instant::now());
    }

    /// The status and body of a GET, waiting for the rate limit first.
    fn get(&self, path: &str, inc: &str) -> Result<(u16, String), LookupError> {
        self.throttle();
        let mut response = self
            .agent
            .get(format!("{URL}/{path}"))
            .query("inc", inc)
            .query("fmt", "json")
            .call()
            .map_err(|_| unreachable())?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|_| unreachable())?;
        Ok((status, body))
    }
}

/// How long to wait at `now` when the last request started at `last`.
fn wait_before_next(last: Option<Instant>, now: Instant) -> Duration {
    last.map_or(Duration::ZERO, |last| {
        MIN_INTERVAL.saturating_sub(now.saturating_duration_since(last))
    })
}

/// Whether `id` looks like a MusicBrainz id, so it can go in a URL path.
fn is_mbid(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

impl ValueSource for MusicBrainz {
    fn source(&self) -> &'static str {
        SOURCE
    }

    fn values(&self, recording_id: &str) -> Result<Option<ReferenceValues>, LookupError> {
        if !is_mbid(recording_id) {
            return Err(LookupError::Permanent(
                "The matched recording has no id MusicBrainz can use.".into(),
            ));
        }
        let (status, body) = self.get(
            &format!("recording/{recording_id}"),
            "genres+releases+release-groups",
        )?;
        let Some(recording) = parse_recording(status, &body)? else {
            return Ok(None);
        };
        let genres = if !recording.genres.is_empty() {
            recording.genres
        } else if let Some(group) = recording.release_group.filter(|g| is_mbid(g)) {
            // Its genres aren't in the recording's answer, so it is asked for.
            let (status, body) = self.get(&format!("release-group/{group}"), "genres")?;
            parse_release_group(status, &body)?.unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(values(genres))
    }
}

/// Genres as Reference Values; `None` when there are none.
fn values(genres: Vec<GenreVotes>) -> Option<ReferenceValues> {
    if genres.is_empty() {
        return None;
    }
    let votes: u64 = genres.iter().map(|g| u64::from(g.votes)).sum();
    Some(ReferenceValues {
        bpm: None,
        key: None,
        submissions: usize::try_from(votes).unwrap_or(usize::MAX),
        genre: Some(genres),
    })
}

fn unreachable() -> LookupError {
    LookupError::Retryable("Could not reach MusicBrainz. Check your internet connection.".into())
}

fn unreadable() -> LookupError {
    LookupError::Retryable("MusicBrainz sent an answer SyncBox could not read.".into())
}

/// What a recording's answer says about its genres.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingAnswer {
    /// Ranked; empty when no genre has votes.
    pub genres: Vec<GenreVotes>,
    /// The release group to fall back to.
    pub release_group: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Genre {
    name: String,
    #[serde(default)]
    count: i64,
}

#[derive(Debug, Deserialize)]
struct Recording {
    #[serde(default)]
    genres: Vec<Genre>,
    #[serde(default)]
    releases: Vec<Release>,
}

#[derive(Debug, Deserialize)]
struct Release {
    status: Option<String>,
    date: Option<String>,
    #[serde(rename = "release-group")]
    release_group: Option<ReleaseGroupRef>,
}

#[derive(Debug, Deserialize)]
struct ReleaseGroupRef {
    id: String,
}

#[derive(Debug, Deserialize)]
struct ReleaseGroup {
    #[serde(default)]
    genres: Vec<Genre>,
}

/// What an error status means for the user, or `None` for an answer. A 404
/// is answered elsewhere. The service's own messages are never passed on.
fn status_error(status: u16) -> Option<LookupError> {
    match status {
        200 | 404 => None,
        400 => Some(LookupError::Permanent(
            "MusicBrainz refused the request.".into(),
        )),
        // MusicBrainz says it is rate limiting with a 503.
        429 | 503 => Some(LookupError::Retryable(
            "MusicBrainz is busy. Try again later.".into(),
        )),
        500.. => Some(LookupError::Retryable(
            "MusicBrainz has a problem. Try again later.".into(),
        )),
        _ => Some(LookupError::Retryable(format!(
            "MusicBrainz could not answer (HTTP {status})."
        ))),
    }
}

/// A recording's ranked genres and the release group to fall back to; `None`
/// when MusicBrainz has no such recording (merged or deleted).
pub fn parse_recording(status: u16, body: &str) -> Result<Option<RecordingAnswer>, LookupError> {
    if let Some(e) = status_error(status) {
        return Err(e);
    }
    if status == 404 {
        return Ok(None);
    }
    let recording: Recording = serde_json::from_str(body).map_err(|_| unreadable())?;
    Ok(Some(RecordingAnswer {
        genres: ranked(&pairs(&recording.genres)),
        release_group: pick_release_group(&recording.releases),
    }))
}

/// A release group's ranked genres; `None` when MusicBrainz has no such
/// release group.
pub fn parse_release_group(
    status: u16,
    body: &str,
) -> Result<Option<Vec<GenreVotes>>, LookupError> {
    if let Some(e) = status_error(status) {
        return Err(e);
    }
    if status == 404 {
        return Ok(None);
    }
    let group: ReleaseGroup = serde_json::from_str(body).map_err(|_| unreadable())?;
    Ok(Some(ranked(&pairs(&group.genres))))
}

fn pairs(genres: &[Genre]) -> Vec<(&str, i64)> {
    genres.iter().map(|g| (g.name.as_str(), g.count)).collect()
}

/// Genres with votes, most first, at most [`MAX_RANKED`]. A tie keeps
/// MusicBrainz's order.
pub fn ranked(raw: &[(&str, i64)]) -> Vec<GenreVotes> {
    let mut genres: Vec<GenreVotes> = raw
        .iter()
        .filter(|(name, count)| *count > 0 && !name.trim().is_empty())
        .map(|(name, count)| GenreVotes {
            label: name.trim().to_string(),
            votes: u32::try_from(*count).unwrap_or(u32::MAX),
        })
        .collect();
    // Stable, so ties stay in the order given.
    genres.sort_by_key(|g| std::cmp::Reverse(g.votes));
    genres.truncate(MAX_RANKED);
    genres
}

/// The release group of the earliest-dated official release, or else of the
/// first release listed.
fn pick_release_group(releases: &[Release]) -> Option<String> {
    let with_group = || releases.iter().filter(|r| r.release_group.is_some());
    let earliest_official = with_group()
        .filter(|r| r.status.as_deref() == Some("Official"))
        .filter_map(|r| Some((r.date.as_deref().filter(|d| !d.is_empty())?, r)))
        // ISO dates, maybe only a year, so they sort as text. The first of
        // equal dates wins.
        .fold(None::<(&str, &Release)>, |best, c| match best {
            Some(b) if b.0 <= c.0 => Some(b),
            _ => Some(c),
        })
        .map(|(_, r)| r);
    earliest_official
        .or_else(|| {
            with_group()
                .find(|r| r.status.as_deref() == Some("Official"))
                .or_else(|| with_group().next())
        })
        .and_then(|r| r.release_group.as_ref())
        .map(|g| g.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORDING_GENRES: &str =
        include_str!("../../tests/fixtures/musicbrainz/recording_genres.json");
    const RECORDING_NO_GENRES: &str =
        include_str!("../../tests/fixtures/musicbrainz/recording_no_genres.json");
    const GROUP_GENRES: &str =
        include_str!("../../tests/fixtures/musicbrainz/release_group_genres.json");
    const GROUP_NO_GENRES: &str =
        include_str!("../../tests/fixtures/musicbrainz/release_group_no_genres.json");

    fn genre(label: &str, votes: u32) -> GenreVotes {
        GenreVotes {
            label: label.into(),
            votes,
        }
    }

    #[test]
    fn a_recordings_genres_come_most_votes_first() {
        let answer = parse_recording(200, RECORDING_GENRES).unwrap().unwrap();
        // A tie keeps MusicBrainz's order.
        assert_eq!(
            answer.genres,
            [
                genre("electronic", 2),
                genre("house", 2),
                genre("deep house", 1)
            ]
        );
        let v = values(answer.genres).unwrap();
        assert_eq!((v.bpm, v.key, v.submissions), (None, None, 5));
    }

    #[test]
    fn a_recording_without_genres_falls_back_to_its_release_group() {
        let answer = parse_recording(200, RECORDING_NO_GENRES).unwrap().unwrap();
        assert!(answer.genres.is_empty());
        assert_eq!(
            answer.release_group.as_deref(),
            Some("5779aa67-4ade-3884-ae87-cedc1e9dcf53")
        );
        assert_eq!(
            parse_release_group(200, GROUP_GENRES).unwrap().unwrap(),
            [
                genre("deep house", 1),
                genre("electronic", 1),
                genre("house", 1),
                genre("tech house", 1)
            ]
        );
    }

    #[test]
    fn no_genres_anywhere_is_none() {
        assert_eq!(
            parse_release_group(200, GROUP_NO_GENRES).unwrap(),
            Some(vec![])
        );
        assert_eq!(values(Vec::new()), None);
        // Merged or deleted.
        assert_eq!(parse_recording(404, "").unwrap(), None);
        assert_eq!(parse_release_group(404, "").unwrap(), None);
    }

    #[test]
    fn genres_without_votes_are_dropped_and_at_most_five_kept() {
        assert_eq!(
            ranked(&[("a", 0), ("b", -1), ("c", 3), ("", 9), ("d", 1)]),
            [genre("c", 3), genre("d", 1)]
        );
        let many: Vec<(String, i64)> = (1..=8).map(|n| (format!("g{n}"), n)).collect();
        let many: Vec<(&str, i64)> = many.iter().map(|(n, c)| (n.as_str(), *c)).collect();
        let kept = ranked(&many);
        assert_eq!(kept.len(), MAX_RANKED);
        assert_eq!(kept[0], genre("g8", 8));
    }

    #[test]
    fn the_fallback_is_the_earliest_official_release() {
        let pick = |json: &str| {
            let r: Recording = serde_json::from_str(json).unwrap();
            pick_release_group(&r.releases)
        };
        let release = |status: &str, date: &str, group: &str| {
            format!(
                r#"{{"status": {status}, "date": {date}, "release-group": {{"id": "{group}"}}}}"#
            )
        };
        let body = |releases: &[String]| format!(r#"{{"releases": [{}]}}"#, releases.join(","));
        assert_eq!(
            pick(&body(&[
                release("\"Promotion\"", "\"1999\"", "promo"),
                release("\"Official\"", "\"2011-05-03\"", "late"),
                release("\"Official\"", "\"2005\"", "early"),
                release("\"Official\"", "\"2005-05-16\"", "same-year"),
            ]))
            .as_deref(),
            Some("early")
        );
        // Without a dated official release: the first official, then the first.
        assert_eq!(
            pick(&body(&[
                release("\"Bootleg\"", "\"1990\"", "bootleg"),
                release("\"Official\"", "null", "undated"),
            ]))
            .as_deref(),
            Some("undated")
        );
        assert_eq!(
            pick(&body(&[release("null", "null", "only")])).as_deref(),
            Some("only")
        );
        assert_eq!(pick(r#"{"releases": []}"#), None);
        assert_eq!(pick("{}"), None);
    }

    #[test]
    fn errors_say_what_to_do_without_the_services_words() {
        let body = r#"{"error": "SECRET"}"#;
        for parse in [
            |s, b| parse_recording(s, b).map(|_| ()),
            |s, b| parse_release_group(s, b).map(|_| ()),
        ] {
            let error = |status| parse(status, body).unwrap_err();
            assert!(matches!(error(400), LookupError::Permanent(_)));
            for status in [429, 500, 502, 503, 418] {
                assert!(matches!(error(status), LookupError::Retryable(_)));
            }
            for status in [400, 429, 500, 503, 418] {
                assert!(!error(status).to_string().contains("SECRET"));
            }
            assert!(matches!(
                parse(200, "<html>"),
                Err(LookupError::Retryable(_))
            ));
        }
    }

    #[test]
    fn an_id_that_is_not_one_is_never_sent() {
        let mb = MusicBrainz::new();
        for bad in ["", "../artist", "abc?inc=x"] {
            assert!(matches!(mb.values(bad), Err(LookupError::Permanent(_))));
        }
        // Refused before the throttle, so no request was counted.
        assert_eq!(*mb.last.lock().unwrap(), None);
    }

    #[test]
    fn requests_are_more_than_a_second_apart() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(wait_before_next(None, start), Duration::ZERO);
        assert_eq!(
            wait_before_next(Some(start), at(400)),
            Duration::from_millis(700)
        );
        assert_eq!(wait_before_next(Some(start), at(1200)), Duration::ZERO);
        assert!(MIN_INTERVAL >= Duration::from_secs(1));
    }

    #[test]
    fn the_user_agent_names_syncbox_and_nobody() {
        assert!(USER_AGENT.starts_with("SyncBox/"));
        assert!(USER_AGENT.contains(env!("CARGO_PKG_VERSION")));
        assert!(USER_AGENT.contains("https://github.com/LyleClassen/SyncBox"));
        assert!(!USER_AGENT.contains('@'));
    }
}
