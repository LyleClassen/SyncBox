//! AcoustID's web service (<https://acoustid.org/webservice>): Fingerprint in,
//! MusicBrainz recordings out.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{LookupError, Match, Query, ReferenceSource};

const URL: &str = "https://api.acoustid.org/v2/lookup";
/// AcoustID asks for no more than 3 requests a second.
const MIN_INTERVAL: Duration = Duration::from_millis(340);
const TIMEOUT: Duration = Duration::from_secs(20);

/// Results below this score are ignored.
const MIN_SCORE: f64 = 0.8;
/// A recording whose length differs from the Track's by more than this is
/// another version, such as a radio edit.
const MAX_LENGTH_DIFFERENCE_SEC: f64 = 7.0;

/// SyncBox's application key, which `build.rs` takes from
/// `ACOUSTID_CLIENT_KEY`. `None` in a build made without it.
pub fn app_key() -> Option<&'static str> {
    option_env!("SYNCBOX_ACOUSTID_APP_KEY").filter(|k| !k.is_empty())
}

pub struct AcoustId {
    app_key: String,
    agent: ureq::Agent,
    /// When the last request was allowed to start.
    last: Mutex<Option<Instant>>,
}

impl AcoustId {
    pub fn new(app_key: &str) -> Self {
        Self {
            app_key: app_key.into(),
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(TIMEOUT))
                .https_only(true)
                // An error's body says what went wrong.
                .http_status_as_error(false)
                .user_agent(concat!("SyncBox/", env!("CARGO_PKG_VERSION")))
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
}

/// How long to wait at `now` when the last request started at `last`.
fn wait_before_next(last: Option<Instant>, now: Instant) -> Duration {
    last.map_or(Duration::ZERO, |last| {
        MIN_INTERVAL.saturating_sub(now.saturating_duration_since(last))
    })
}

impl ReferenceSource for AcoustId {
    fn look_up(&self, query: &Query) -> Result<Option<Match>, LookupError> {
        self.throttle();
        let duration = query.duration_sec.round().max(1.0).to_string();
        // The keys go in headers, so they stay out of URLs and proxy logs.
        let mut response = self
            .agent
            .post(URL)
            .header("Acoustid-App-Key", &self.app_key)
            .header("Acoustid-User-Key", query.user_key)
            .send_form([
                ("meta", "recordings"),
                ("duration", duration.as_str()),
                ("fingerprint", query.fingerprint),
            ])
            .map_err(|_| unreachable())?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|_| unreachable())?;
        choose(parse(status, &body)?, query.duration_sec).map_or(Ok(None), |m| Ok(Some(m)))
    }
}

fn unreachable() -> LookupError {
    LookupError::Retryable("Could not reach AcoustID. Check your internet connection.".into())
}

#[derive(Debug, Deserialize)]
struct Response {
    #[serde(default)]
    results: Vec<Candidate>,
    error: Option<ServiceError>,
}

#[derive(Debug, Deserialize)]
struct ServiceError {
    code: u32,
}

/// An AcoustID the Fingerprint fits, and the recordings linked to it.
#[derive(Debug, Deserialize)]
struct Candidate {
    id: String,
    score: f64,
    #[serde(default)]
    recordings: Vec<Recording>,
}

#[derive(Debug, Deserialize)]
struct Recording {
    id: String,
    title: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    artists: Vec<Artist>,
}

#[derive(Debug, Deserialize)]
struct Artist {
    name: String,
    /// What goes between this artist and the next, such as " feat. ".
    joinphrase: Option<String>,
}

/// The results in a response, or what its error means for the user.
fn parse(status: u16, body: &str) -> Result<Vec<Candidate>, LookupError> {
    let response: Option<Response> = serde_json::from_str(body).ok();
    let code = response
        .as_ref()
        .and_then(|r| r.error.as_ref())
        .map(|e| e.code);
    match (code, status) {
        (Some(4), _) => Err(LookupError::KeyRefused(
            "AcoustID refused SyncBox's application key.".into(),
        )),
        (Some(6 | 21), _) => Err(LookupError::KeyRefused(
            "AcoustID refused your user key. Check it in Settings.".into(),
        )),
        (Some(14), _) | (_, 429) => Err(LookupError::Retryable(
            "AcoustID is busy. Try again later.".into(),
        )),
        (Some(3), _) => Err(LookupError::Permanent(
            "AcoustID could not read the Fingerprint. Re-analyse the Track.".into(),
        )),
        // 5 is an internal error, 13 "service unavailable".
        (Some(5 | 13), _) | (_, 500..) => Err(LookupError::Retryable(
            "AcoustID has a problem. Try again later.".into(),
        )),
        (Some(code), _) => Err(LookupError::Permanent(format!(
            "AcoustID refused the lookup (error {code})."
        ))),
        (None, 200) => response.map(|r| r.results).ok_or_else(|| {
            LookupError::Retryable("AcoustID sent an answer SyncBox could not read.".into())
        }),
        (None, _) => Err(LookupError::Retryable(format!(
            "AcoustID could not answer (HTTP {status})."
        ))),
    }
}

/// The recording to match a Track of `duration_sec` to: the best score, then
/// the closest length. One of unknown length is only taken when no other with
/// that score has a length that fits.
fn choose(candidates: Vec<Candidate>, duration_sec: f64) -> Option<Match> {
    candidates
        .into_iter()
        .filter(|c| c.score >= MIN_SCORE)
        .flat_map(|c| {
            let (acoustid, score) = (c.id, c.score);
            c.recordings
                .into_iter()
                .map(move |r| (acoustid.clone(), score, r))
        })
        .map(|(acoustid, score, r)| {
            let difference = r.duration.map(|d| (d - duration_sec).abs());
            (acoustid, score, difference, r)
        })
        .filter(|(_, _, difference, _)| difference.is_none_or(|d| d <= MAX_LENGTH_DIFFERENCE_SEC))
        // Ties go by id, so the same answer always gives the same match.
        .min_by(|a, b| {
            let length = |d: Option<f64>| d.unwrap_or(f64::INFINITY);
            b.1.total_cmp(&a.1)
                .then(length(a.2).total_cmp(&length(b.2)))
                .then_with(|| a.3.id.cmp(&b.3.id))
        })
        .map(|(acoustid, score, _, r)| Match {
            acoustid,
            score: score.clamp(0.0, 1.0),
            recording_id: r.id,
            title: r.title.filter(|t| !t.is_empty()),
            artist: artist_name(&r.artists),
        })
}

fn artist_name(artists: &[Artist]) -> Option<String> {
    let mut name = String::new();
    for (i, artist) in artists.iter().enumerate() {
        name.push_str(&artist.name);
        if i + 1 < artists.len() {
            name.push_str(artist.joinphrase.as_deref().unwrap_or(", "));
        }
    }
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AcoustID's answer for the example Fingerprint in its documentation.
    const REAL: &str = r#"{"results": [
        {"id": "9ff43b6a-4f16-427c-93c2-92307ca505e0", "recordings": [{"artists": [{"id": "6d7b7cd4-254b-4c25-83f6-dd20f98ceacd", "name": "M83"}], "duration": 637.333, "id": "cd2e7c47-16f5-46c6-a37c-a1eb7bf599ff", "title": "Lower Your Eyelids to Die With the Sun"}], "score": 1.0},
        {"id": "be6fa248-97d1-4a18-845b-7c6a070b764c", "recordings": [{"artists": [{"id": "6d7b7cd4-254b-4c25-83f6-dd20f98ceacd", "name": "M83"}], "duration": 637.333, "id": "cd2e7c47-16f5-46c6-a37c-a1eb7bf599ff", "title": "Lower Your Eyelids to Die With the Sun"}], "score": 1.0}
        ], "status": "ok"}"#;

    fn chosen(body: &str, duration_sec: f64) -> Option<String> {
        choose(parse(200, body).unwrap(), duration_sec).map(|m| m.recording_id)
    }

    /// A recording's id and length.
    type Linked<'a> = (&'a str, Option<f64>);

    /// One result per `(score, recordings)`.
    fn body(results: &[(f64, &[Linked])]) -> String {
        let results: Vec<_> = results
            .iter()
            .map(|(score, recordings)| {
                let recordings: Vec<_> = recordings
                    .iter()
                    .map(|(id, duration)| serde_json::json!({"id": id, "duration": duration}))
                    .collect();
                serde_json::json!({"id": "a", "score": score, "recordings": recordings})
            })
            .collect();
        serde_json::json!({"status": "ok", "results": results}).to_string()
    }

    #[test]
    fn reads_a_real_answer() {
        assert_eq!(
            choose(parse(200, REAL).unwrap(), 641.0),
            Some(Match {
                acoustid: "9ff43b6a-4f16-427c-93c2-92307ca505e0".into(),
                score: 1.0,
                recording_id: "cd2e7c47-16f5-46c6-a37c-a1eb7bf599ff".into(),
                title: Some("Lower Your Eyelids to Die With the Sun".into()),
                artist: Some("M83".into()),
            })
        );
    }

    #[test]
    fn low_scores_are_ignored() {
        let at = |score| chosen(&body(&[(score, &[("r", Some(200.0))])]), 200.0);
        assert_eq!(at(0.79), None);
        assert_eq!(at(0.8).as_deref(), Some("r"));
    }

    #[test]
    fn another_length_is_another_version() {
        let at = |sec| chosen(&body(&[(0.95, &[("r", Some(200.0))])]), sec);
        assert_eq!(at(207.0).as_deref(), Some("r"));
        assert_eq!(at(193.0).as_deref(), Some("r"));
        assert_eq!(at(207.1), None);
        assert_eq!(at(320.0), None);
    }

    #[test]
    fn the_best_score_wins_then_the_closest_length() {
        let b = body(&[
            (0.9, &[("exact", Some(200.0))]),
            (
                0.95,
                &[
                    ("far", Some(205.0)),
                    ("near", Some(201.0)),
                    ("unknown", None),
                ],
            ),
        ]);
        assert_eq!(chosen(&b, 200.0).as_deref(), Some("near"));
        // The best score doesn't help a recording of the wrong length.
        let b = body(&[
            (0.9, &[("fits", Some(200.0))]),
            (1.0, &[("edit", Some(90.0))]),
        ]);
        assert_eq!(chosen(&b, 200.0).as_deref(), Some("fits"));
        // An unknown length is accepted when there is nothing better.
        assert_eq!(
            chosen(&body(&[(0.9, &[("r", None)])]), 200.0).as_deref(),
            Some("r")
        );
    }

    #[test]
    fn no_result_or_no_recording_is_no_match() {
        assert_eq!(chosen(r#"{"status": "ok", "results": []}"#, 200.0), None);
        // An AcoustID nobody has linked to a recording.
        let unlinked = r#"{"status": "ok", "results": [{"id": "a", "score": 1.0}]}"#;
        assert_eq!(chosen(unlinked, 200.0), None);
    }

    #[test]
    fn several_artists_read_as_credited() {
        let artist = |name: &str, join: Option<&str>| Artist {
            name: name.into(),
            joinphrase: join.map(Into::into),
        };
        let names = [
            artist("A", Some(" feat. ")),
            artist("B", None),
            artist("C", None),
        ];
        assert_eq!(artist_name(&names).as_deref(), Some("A feat. B, C"));
        assert_eq!(artist_name(&[]), None);
    }

    #[test]
    fn errors_say_what_to_do() {
        let error = |status, code: u32| {
            let body = format!(
                r#"{{"error": {{"code": {code}, "message": "SECRET"}}, "status": "error"}}"#
            );
            parse(status, &body).unwrap_err()
        };
        assert!(matches!(error(400, 4), LookupError::KeyRefused(m) if m.contains("application")));
        assert!(matches!(error(400, 6), LookupError::KeyRefused(m) if m.contains("user key")));
        assert!(matches!(error(400, 21), LookupError::KeyRefused(m) if m.contains("user key")));
        assert!(matches!(error(400, 3), LookupError::Permanent(_)));
        assert!(matches!(error(429, 14), LookupError::Retryable(_)));
        assert!(matches!(error(500, 5), LookupError::Retryable(_)));
        // The service's own words aren't passed on.
        assert!(!error(400, 99).to_string().contains("SECRET"));
        assert!(matches!(
            parse(502, "<html>"),
            Err(LookupError::Retryable(_))
        ));
        assert!(matches!(
            parse(200, "<html>"),
            Err(LookupError::Retryable(_))
        ));
    }

    #[test]
    fn requests_are_at_least_a_third_of_a_second_apart() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(wait_before_next(None, start), Duration::ZERO);
        assert_eq!(
            wait_before_next(Some(start), at(100)),
            Duration::from_millis(240)
        );
        assert_eq!(wait_before_next(Some(start), at(500)), Duration::ZERO);
        assert!(MIN_INTERVAL * 3 >= Duration::from_secs(1));
    }
}
