//! AcousticBrainz's API (<https://acousticbrainz.readthedocs.io/api.html>):
//! a MusicBrainz recording id in, the BPM and key its submissions published
//! out. AcousticBrainz stopped taking submissions in 2022, so many newer
//! recordings have none. Its data is CC0.
//!
//! AcousticBrainz also publishes its genre classifiers' guesses. They aren't
//! read: when checked, they gave contradictory answers for the same
//! recording. Genres come from MusicBrainz instead (ADR-0012).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{LookupError, ReferenceValues, ValueSource};
use crate::analysis::key::Key;

/// The source name stored with each Reference Value.
pub const SOURCE: &str = "acousticbrainz";

const URL: &str = "https://acousticbrainz.org/api/v1/low-level";
/// Only the fields that are read, so a submission is a few hundred bytes
/// rather than about 100 KB. The filter only returns plain values, so the
/// newer extractors' `key_edma` objects can't be asked for; [`submission`]
/// still reads them if a response holds them.
const FEATURES: &str = "rhythm.bpm;tonal.key_key;tonal.key_scale";
const TIMEOUT: Duration = Duration::from_secs(20);
/// Submissions read per recording.
const SUBMISSIONS: usize = 5;
/// Waited when the limit is used up but the reset time isn't given.
const DEFAULT_RESET: Duration = Duration::from_secs(10);
/// No header makes SyncBox wait longer than this between two requests.
const MAX_RESET: Duration = Duration::from_secs(60);

pub struct AcousticBrainz {
    agent: ureq::Agent,
    /// When the rate limit allows the next request.
    next_allowed: Mutex<Option<Instant>>,
}

impl Default for AcousticBrainz {
    fn default() -> Self {
        Self::new()
    }
}

impl AcousticBrainz {
    pub fn new() -> Self {
        Self {
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(TIMEOUT))
                .https_only(true)
                .http_status_as_error(false)
                .user_agent(concat!("SyncBox/", env!("CARGO_PKG_VERSION")))
                .build()
                .into(),
            next_allowed: Mutex::new(None),
        }
    }

    /// Waits until the rate limit allows the next request.
    fn throttle(&self) {
        // Held while waiting, so callers on other threads queue up behind.
        let mut next = self.next_allowed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = next.take() {
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
        }
    }

    fn wait_from(&self, wait: Duration) {
        if !wait.is_zero() {
            *self.next_allowed.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(Instant::now() + wait);
        }
    }
}

impl ValueSource for AcousticBrainz {
    fn source(&self) -> &'static str {
        SOURCE
    }

    fn values(&self, recording_id: &str) -> Result<Option<ReferenceValues>, LookupError> {
        // An id that isn't one would be refused anyway; this keeps the URL clean.
        if recording_id.is_empty()
            || !recording_id
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return Err(LookupError::Permanent(
                "The matched recording has no id AcousticBrainz can use.".into(),
            ));
        }
        self.throttle();
        let ids: Vec<String> = (0..SUBMISSIONS)
            .map(|n| format!("{recording_id}:{n}"))
            .collect();
        let mut response = self
            .agent
            .get(URL)
            .query("recording_ids", ids.join(";"))
            .query("features", FEATURES)
            .call()
            .map_err(|_| unreachable())?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        let remaining = header("X-RateLimit-Remaining");
        let reset_in = header("X-RateLimit-Reset-In");
        // A 429 means the limit is used up whatever the other header says.
        let remaining = if status == 429 { Some(0) } else { remaining };
        self.wait_from(wait_after(remaining, reset_in));
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|_| unreachable())?;
        Ok(summarise(&parse(status, &body, recording_id)?))
    }
}

/// How long to wait before the next request, from the rate-limit headers.
fn wait_after(remaining: Option<u64>, reset_in: Option<u64>) -> Duration {
    match remaining {
        Some(0) => reset_in
            .map_or(DEFAULT_RESET, Duration::from_secs)
            .min(MAX_RESET),
        _ => Duration::ZERO,
    }
}

fn unreachable() -> LookupError {
    LookupError::Retryable("Could not reach AcousticBrainz. Check your internet connection.".into())
}

/// What one submission published. Either may be missing.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Submission {
    bpm: Option<f64>,
    /// Pitch class (C = 0) and whether it is minor.
    key: Option<(u8, bool)>,
}

/// The submissions for `recording_id` in a response, lowest offset first, or
/// what its error means for the user. The service's own messages are never
/// passed on.
fn parse(status: u16, body: &str, recording_id: &str) -> Result<Vec<Submission>, LookupError> {
    match status {
        200 => {}
        404 => return Ok(Vec::new()),
        429 => {
            return Err(LookupError::Retryable(
                "AcousticBrainz is busy. Try again later.".into(),
            ));
        }
        400 => {
            return Err(LookupError::Permanent(
                "AcousticBrainz refused the request.".into(),
            ));
        }
        500.. => {
            return Err(LookupError::Retryable(
                "AcousticBrainz has a problem. Try again later.".into(),
            ));
        }
        _ => {
            return Err(LookupError::Retryable(format!(
                "AcousticBrainz could not answer (HTTP {status})."
            )));
        }
    }
    let response: Value = serde_json::from_str(body).map_err(|_| {
        LookupError::Retryable("AcousticBrainz sent an answer SyncBox could not read.".into())
    })?;
    let Some(response) = response.as_object() else {
        return Err(LookupError::Retryable(
            "AcousticBrainz sent an answer SyncBox could not read.".into(),
        ));
    };
    // A recording AcousticBrainz has nothing for is left out.
    let Some(offsets) = response
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(recording_id))
        .and_then(|(_, v)| v.as_object())
    else {
        return Ok(Vec::new());
    };
    let mut docs: Vec<(u32, &Value)> = offsets
        .iter()
        .filter_map(|(n, doc)| Some((n.parse().ok()?, doc)))
        .collect();
    docs.sort_by_key(|(n, _)| *n);
    Ok(docs.into_iter().map(|(_, doc)| submission(doc)).collect())
}

/// Reads one low-level document. Older extractors publish `key_key` and
/// `key_scale`; newer ones `key_edma` and `key_krumhansl` objects.
fn submission(doc: &Value) -> Submission {
    let bpm = doc
        .pointer("/rhythm/bpm")
        .and_then(Value::as_f64)
        .filter(|b| b.is_finite() && *b > 0.0);
    let pair = |key: &str, scale: &str| {
        let key = doc.pointer(key)?.as_str()?;
        let scale = doc.pointer(scale)?.as_str()?;
        Some((pitch_class(key)?, minor(scale)?))
    };
    let key = pair("/tonal/key_key", "/tonal/key_scale")
        .or_else(|| pair("/tonal/key_edma/key", "/tonal/key_edma/scale"))
        .or_else(|| pair("/tonal/key_krumhansl/key", "/tonal/key_krumhansl/scale"));
    Submission { bpm, key }
}

/// A note name such as `C`, `F#` or `Bb`.
fn pitch_class(name: &str) -> Option<u8> {
    let mut chars = name.trim().chars();
    let natural: i32 = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let shift = match chars.as_str() {
        "" => 0,
        "#" | "♯" => 1,
        "b" | "♭" => -1,
        _ => return None,
    };
    Some((natural + shift).rem_euclid(12) as u8)
}

fn minor(scale: &str) -> Option<bool> {
    match scale.trim().to_ascii_lowercase().as_str() {
        "minor" => Some(true),
        "major" => Some(false),
        _ => None,
    }
}

/// The median BPM and the most common key of these submissions; `None` when
/// none of them published either.
fn summarise(submissions: &[Submission]) -> Option<ReferenceValues> {
    let mut bpms: Vec<f64> = submissions
        .iter()
        .filter_map(|s| s.bpm)
        .filter(|b| b.is_finite() && *b > 0.0)
        .collect();
    bpms.sort_by(f64::total_cmp);
    let bpm = match bpms.len() {
        0 => None,
        n if n % 2 == 1 => Some(bpms[n / 2]),
        n => Some((bpms[n / 2 - 1] + bpms[n / 2]) / 2.0),
    };
    // Counted in the order first seen, so a tie goes to the lowest offset.
    let mut counts: Vec<((u8, bool), usize)> = Vec::new();
    for key in submissions.iter().filter_map(|s| s.key) {
        match counts.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => counts.push((key, 1)),
        }
    }
    let key = counts
        .iter()
        .fold(None::<&((u8, bool), usize)>, |best, c| match best {
            Some(b) if b.1 >= c.1 => Some(b),
            _ => Some(c),
        })
        .map(|((pc, minor), _)| Key::new(*pc, *minor).canonical());
    (bpm.is_some() || key.is_some()).then_some(ReferenceValues {
        bpm,
        key,
        submissions: submissions.len(),
        genre: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORDING: &str = "96685213-a25c-4678-9a13-abd9ec81cf35";
    const SEVERAL: &str = include_str!("../../tests/fixtures/acousticbrainz/several.json");
    const MISSING_BPM: &str = include_str!("../../tests/fixtures/acousticbrainz/missing_bpm.json");
    const MISSING_KEY: &str = include_str!("../../tests/fixtures/acousticbrainz/missing_key.json");
    const EMPTY: &str = include_str!("../../tests/fixtures/acousticbrainz/empty.json");

    fn values(body: &str) -> Option<ReferenceValues> {
        summarise(&parse(200, body, RECORDING).unwrap())
    }

    fn sub(bpm: Option<f64>, key: Option<(u8, bool)>) -> Submission {
        Submission { bpm, key }
    }

    #[test]
    fn several_submissions_give_the_median_bpm_and_most_common_key() {
        assert_eq!(
            values(SEVERAL),
            Some(ReferenceValues {
                bpm: Some(128.39201355),
                key: Some("Fm".into()),
                submissions: 5,
                genre: None,
            })
        );
    }

    #[test]
    fn a_missing_bpm_or_key_leaves_only_the_other() {
        assert_eq!(
            values(MISSING_BPM),
            Some(ReferenceValues {
                bpm: None,
                // Spelt with a flat, stored with a sharp.
                key: Some("A#".into()),
                submissions: 2,
                genre: None,
            })
        );
        assert_eq!(
            values(MISSING_KEY),
            Some(ReferenceValues {
                bpm: Some(174.0),
                key: None,
                submissions: 2,
                genre: None,
            })
        );
    }

    #[test]
    fn a_recording_left_out_has_no_values() {
        assert_eq!(parse(200, EMPTY, RECORDING).unwrap(), []);
        assert_eq!(values(EMPTY), None);
        assert_eq!(parse(404, "", RECORDING).unwrap(), []);
        // Submissions that publish nothing usable are no values either.
        assert_eq!(
            summarise(&[sub(None, None), sub(Some(f64::NAN), None)]),
            None
        );
    }

    #[test]
    fn the_recording_is_found_whatever_its_case() {
        let upper = SEVERAL.replace(RECORDING, &RECORDING.to_uppercase());
        assert_eq!(parse(200, &upper, RECORDING).unwrap().len(), 5);
    }

    #[test]
    fn the_median_of_an_even_count_is_the_mean_of_the_middle_two() {
        let bpms = |b: &[f64]| {
            let s: Vec<_> = b.iter().map(|b| sub(Some(*b), None)).collect();
            summarise(&s).and_then(|v| v.bpm)
        };
        assert_eq!(bpms(&[120.0, 126.0, 124.0, 122.0]), Some(123.0));
        assert_eq!(bpms(&[90.0, 180.0, 91.0]), Some(91.0));
        assert_eq!(bpms(&[128.0]), Some(128.0));
    }

    #[test]
    fn a_tie_goes_to_the_key_seen_first() {
        let keys = |k: &[(u8, bool)]| {
            let s: Vec<_> = k.iter().map(|k| sub(None, Some(*k))).collect();
            summarise(&s).and_then(|v| v.key)
        };
        assert_eq!(keys(&[(9, true), (0, false)]).as_deref(), Some("Am"));
        assert_eq!(keys(&[(0, false), (9, true)]).as_deref(), Some("C"));
        assert_eq!(
            keys(&[(0, false), (9, true), (9, true)]).as_deref(),
            Some("Am")
        );
        // The mode counts: A minor and A major are different keys.
        assert_eq!(
            keys(&[(9, false), (9, true), (9, true)]).as_deref(),
            Some("Am")
        );
    }

    #[test]
    fn submissions_are_read_lowest_offset_first() {
        let body = format!(
            r#"{{"{RECORDING}": {{
                "10": {{"tonal": {{"key_key": "D", "key_scale": "major"}}}},
                "2": {{"tonal": {{"key_key": "E", "key_scale": "minor"}}}}
            }}}}"#
        );
        let subs = parse(200, &body, RECORDING).unwrap();
        assert_eq!(subs[0].key, Some((4, true)));
        assert_eq!(summarise(&subs).unwrap().key.as_deref(), Some("Em"));
    }

    #[test]
    fn note_names_with_flats_and_sharps() {
        let pcs: Vec<_> = [
            "C", "C#", "Db", "Eb", "E", "F#", "Gb", "Ab", "A", "Bb", "B", "Cb",
        ]
        .iter()
        .map(|n| pitch_class(n))
        .collect();
        assert_eq!(pcs, [0, 1, 1, 3, 4, 6, 6, 8, 9, 10, 11, 11].map(Some));
        assert_eq!(pitch_class("H"), None);
        assert_eq!(pitch_class("C##"), None);
        assert_eq!(pitch_class(""), None);
    }

    #[test]
    fn newer_extractors_key_fields_are_read_too() {
        let doc = |tonal: &str| {
            serde_json::from_str::<Value>(&format!(r#"{{"tonal": {tonal}}}"#)).unwrap()
        };
        let edma = doc(
            r#"{"key_edma": {"key": "Eb", "scale": "minor"}, "key_krumhansl": {"key": "G", "scale": "major"}}"#,
        );
        assert_eq!(submission(&edma).key, Some((3, true)));
        let krumhansl = doc(r#"{"key_krumhansl": {"key": "G", "scale": "major"}}"#);
        assert_eq!(submission(&krumhansl).key, Some((7, false)));
        // key_key comes first; an unreadable one falls back.
        let both = doc(
            r#"{"key_key": "A", "key_scale": "minor", "key_edma": {"key": "C", "scale": "major"}}"#,
        );
        assert_eq!(submission(&both).key, Some((9, true)));
        let bad = doc(
            r#"{"key_key": "A", "key_scale": "dorian", "key_edma": {"key": "C", "scale": "major"}}"#,
        );
        assert_eq!(submission(&bad).key, Some((0, false)));
    }

    #[test]
    fn a_bpm_that_is_not_one_is_missing() {
        for bpm in ["0", "-120", "\"128\"", "null"] {
            let doc: Value =
                serde_json::from_str(&format!(r#"{{"rhythm": {{"bpm": {bpm}}}}}"#)).unwrap();
            assert_eq!(submission(&doc).bpm, None, "{bpm}");
        }
    }

    #[test]
    fn errors_say_what_to_do_without_the_services_words() {
        let error = |status| parse(status, r#"{"message": "SECRET"}"#, RECORDING).unwrap_err();
        assert!(matches!(error(429), LookupError::Retryable(_)));
        assert!(matches!(error(500), LookupError::Retryable(_)));
        assert!(matches!(error(503), LookupError::Retryable(_)));
        assert!(matches!(error(400), LookupError::Permanent(_)));
        for status in [400, 429, 500, 418] {
            assert!(!error(status).to_string().contains("SECRET"));
        }
        assert!(matches!(
            parse(200, "<html>", RECORDING),
            Err(LookupError::Retryable(_))
        ));
        assert!(matches!(
            parse(200, "[]", RECORDING),
            Err(LookupError::Retryable(_))
        ));
    }

    #[test]
    fn the_rate_limit_headers_are_followed() {
        assert_eq!(wait_after(Some(99), Some(6)), Duration::ZERO);
        assert_eq!(wait_after(None, None), Duration::ZERO);
        assert_eq!(wait_after(Some(0), Some(6)), Duration::from_secs(6));
        assert_eq!(wait_after(Some(0), None), DEFAULT_RESET);
        assert_eq!(wait_after(Some(0), Some(3600)), MAX_RESET);
    }

    #[test]
    fn a_wait_is_kept_for_the_next_request() {
        let ab = AcousticBrainz::new();
        ab.wait_from(Duration::from_millis(30));
        let start = Instant::now();
        ab.throttle();
        assert!(start.elapsed() >= Duration::from_millis(25));
        // Used once only.
        let start = Instant::now();
        ab.throttle();
        assert!(start.elapsed() < Duration::from_millis(25));
    }
}
