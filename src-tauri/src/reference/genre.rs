//! How an Engine's genre labels compare with MusicBrainz's genres, for the
//! Accuracy tab.
//!
//! Engines and MusicBrainz name the same style differently (`Hip-Hop`,
//! `hip hop`; `Electronic---Drum n Bass`, `drum and bass`), so labels are
//! compared once case, punctuation and spacing are gone. Labels that still
//! differ are related when they share a broad [`Family`], from the small
//! mapping below. It covers the oximedia labels, every Discogs genre that
//! essentia's `Genre---Style` labels start with, and MusicBrainz's main
//! genres; anything else is unmapped.

use super::accuracy::Outcome;
use crate::analysis::MAX_RANKED;

/// A broad family of genres: Discogs' fifteen top genres, which are also
/// MusicBrainz's main families. Metal and punk are rock, as on Discogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Blues,
    BrassMilitary,
    Childrens,
    Classical,
    Electronic,
    FolkCountry,
    FunkSoul,
    HipHop,
    Jazz,
    Latin,
    NonMusic,
    Pop,
    Reggae,
    Rock,
    StageScreen,
}

use Family::*;

/// The label lowercased with only its letters and digits kept, so case,
/// punctuation and spacing are ignored: `Hip-Hop`, `hip hop` and `HipHop`
/// are all `hiphop`. `&`, `'n'` and a lone `n` first become `and`, so
/// `Drum n Bass` and `drum and bass` are both `drumandbass`.
pub fn normalise(label: &str) -> String {
    let lower = label.to_lowercase().replace('&', " and ");
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| if w == "n" { "and" } else { w })
        .collect()
}

/// Other spellings of the same genre, normalised.
const ALIASES: &[(&str, &str)] = &[
    ("dnb", "drumandbass"),
    ("dandb", "drumandbass"),
    ("drumnbass", "drumandbass"),
    ("rnb", "rhythmandblues"),
    ("randb", "rhythmandblues"),
    ("electronica", "electronic"),
    ("electronicdancemusic", "edm"),
    ("rocknroll", "rockandroll"),
    ("ukg", "ukgarage"),
    ("twostep", "2step"),
    ("hiphoprap", "hiphop"),
];

fn alias(name: String) -> String {
    ALIASES
        .iter()
        .find(|(from, _)| *from == name)
        .map_or(name, |(_, to)| (*to).to_owned())
}

/// The Discogs genre and the style of an essentia `Genre---Style` label.
fn split_discogs(label: &str) -> Option<(&str, &str)> {
    label.split_once("---")
}

/// The name a label is compared under for a match. For an essentia label,
/// only its style: the Discogs genre before it counts for the family only.
fn match_name(label: &str) -> String {
    let name = split_discogs(label).map_or(label, |(_, style)| style);
    alias(normalise(name))
}

/// Discogs' top genres, normalised, as essentia's labels start with them.
const DISCOGS: &[(&str, Family)] = &[
    ("blues", Blues),
    ("brassandmilitary", BrassMilitary),
    ("childrens", Childrens),
    ("classical", Classical),
    ("electronic", Electronic),
    ("folkworldandcountry", FolkCountry),
    ("funksoul", FunkSoul),
    ("hiphop", HipHop),
    ("jazz", Jazz),
    ("latin", Latin),
    ("nonmusic", NonMusic),
    ("pop", Pop),
    ("reggae", Reggae),
    ("rock", Rock),
    ("stageandscreen", StageScreen),
];

/// The main MusicBrainz genres and the oximedia labels, normalised.
const GENRES: &[(&str, &[Family])] = &[
    // Electronic.
    ("electronic", &[Electronic]),
    ("edm", &[Electronic]),
    ("dance", &[Electronic]),
    ("house", &[Electronic]),
    ("deephouse", &[Electronic]),
    ("techhouse", &[Electronic]),
    ("acidhouse", &[Electronic]),
    ("techno", &[Electronic]),
    ("trance", &[Electronic]),
    ("drumandbass", &[Electronic]),
    ("jungle", &[Electronic]),
    ("liquidfunk", &[Electronic]),
    ("neurofunk", &[Electronic]),
    ("dubstep", &[Electronic]),
    ("ukgarage", &[Electronic]),
    ("2step", &[Electronic]),
    ("ukfunky", &[Electronic]),
    ("breakbeat", &[Electronic]),
    ("breaks", &[Electronic]),
    ("bigbeat", &[Electronic]),
    ("ambient", &[Electronic]),
    ("idm", &[Electronic]),
    ("electro", &[Electronic]),
    ("electroclash", &[Electronic]),
    ("downtempo", &[Electronic]),
    ("chillout", &[Electronic]),
    ("glitch", &[Electronic]),
    ("ebm", &[Electronic]),
    ("hardstyle", &[Electronic]),
    ("gabber", &[Electronic]),
    ("eurodance", &[Electronic]),
    ("hinrg", &[Electronic]),
    ("italodisco", &[Electronic]),
    ("synthwave", &[Electronic]),
    ("vaporwave", &[Electronic]),
    ("chiptune", &[Electronic]),
    ("footwork", &[Electronic]),
    ("bassmusic", &[Electronic]),
    ("futurebass", &[Electronic]),
    ("moombahton", &[Electronic]),
    ("leftfield", &[Electronic]),
    ("industrial", &[Electronic, Rock]),
    ("disco", &[Electronic, FunkSoul]),
    ("nudisco", &[Electronic, FunkSoul]),
    ("synthpop", &[Electronic, Pop]),
    ("electropop", &[Electronic, Pop]),
    ("dancepop", &[Electronic, Pop]),
    ("triphop", &[Electronic, HipHop]),
    ("grime", &[Electronic, HipHop]),
    // Rock, metal and punk.
    ("rock", &[Rock]),
    ("indierock", &[Rock]),
    ("alternativerock", &[Rock]),
    ("indie", &[Rock]),
    ("punk", &[Rock]),
    ("postpunk", &[Rock]),
    ("hardcorepunk", &[Rock]),
    ("metal", &[Rock]),
    ("heavymetal", &[Rock]),
    ("grunge", &[Rock]),
    ("shoegaze", &[Rock]),
    ("postrock", &[Rock]),
    ("hardrock", &[Rock]),
    ("rockandroll", &[Rock]),
    ("emo", &[Rock]),
    ("krautrock", &[Rock]),
    ("poppunk", &[Rock, Pop]),
    ("newwave", &[Rock, Pop]),
    ("britpop", &[Rock, Pop]),
    ("dreampop", &[Rock, Pop]),
    ("powerpop", &[Rock, Pop]),
    ("softrock", &[Rock, Pop]),
    // Pop.
    ("pop", &[Pop]),
    ("indiepop", &[Pop]),
    ("kpop", &[Pop]),
    ("jpop", &[Pop]),
    ("europop", &[Pop]),
    ("artpop", &[Pop]),
    // Hip hop.
    ("hiphop", &[HipHop]),
    ("rap", &[HipHop]),
    ("trap", &[HipHop]),
    ("gangstarap", &[HipHop]),
    ("boombap", &[HipHop]),
    ("drill", &[HipHop]),
    ("jazzrap", &[HipHop, Jazz]),
    // Jazz.
    ("jazz", &[Jazz]),
    ("bebop", &[Jazz]),
    ("swing", &[Jazz]),
    ("bigband", &[Jazz]),
    ("fusion", &[Jazz]),
    ("jazzfusion", &[Jazz]),
    ("freejazz", &[Jazz]),
    ("jazzfunk", &[Jazz, FunkSoul]),
    ("acidjazz", &[Jazz, FunkSoul]),
    ("bossanova", &[Jazz, Latin]),
    // Blues.
    ("blues", &[Blues]),
    ("bluesrock", &[Blues, Rock]),
    ("rhythmandblues", &[FunkSoul, Blues]),
    // Funk, soul and R&B.
    ("funk", &[FunkSoul]),
    ("soul", &[FunkSoul]),
    ("neosoul", &[FunkSoul]),
    ("contemporaryrandb", &[FunkSoul]),
    ("rnbswing", &[FunkSoul]),
    ("newjackswing", &[FunkSoul]),
    ("motown", &[FunkSoul]),
    ("gospel", &[FunkSoul]),
    ("boogie", &[FunkSoul]),
    ("afrobeat", &[FunkSoul, Jazz]),
    // Reggae.
    ("reggae", &[Reggae]),
    ("dub", &[Reggae]),
    ("dancehall", &[Reggae]),
    ("ska", &[Reggae]),
    ("rocksteady", &[Reggae]),
    ("ragga", &[Reggae]),
    // Latin.
    ("latin", &[Latin]),
    ("salsa", &[Latin]),
    ("reggaeton", &[Latin, Reggae]),
    ("bachata", &[Latin]),
    ("merengue", &[Latin]),
    ("cumbia", &[Latin]),
    ("samba", &[Latin]),
    ("tango", &[Latin]),
    ("latinpop", &[Latin, Pop]),
    // Classical.
    ("classical", &[Classical]),
    ("baroque", &[Classical]),
    ("opera", &[Classical]),
    ("modernclassical", &[Classical]),
    ("contemporaryclassical", &[Classical]),
    ("orchestral", &[Classical]),
    ("choral", &[Classical]),
    ("chambermusic", &[Classical]),
    // Folk, world and country.
    ("folk", &[FolkCountry]),
    ("country", &[FolkCountry]),
    ("bluegrass", &[FolkCountry]),
    ("americana", &[FolkCountry]),
    ("singersongwriter", &[FolkCountry]),
    ("world", &[FolkCountry]),
    ("worldmusic", &[FolkCountry]),
    ("celtic", &[FolkCountry]),
    ("folkrock", &[FolkCountry, Rock]),
    ("flamenco", &[FolkCountry, Latin]),
    // Stage and screen.
    ("soundtrack", &[StageScreen]),
    ("score", &[StageScreen]),
    ("filmscore", &[StageScreen]),
    ("musical", &[StageScreen]),
    ("showtunes", &[StageScreen]),
    ("videogamemusic", &[StageScreen]),
    // The rest.
    ("spokenword", &[NonMusic]),
    ("comedy", &[NonMusic]),
    ("fieldrecording", &[NonMusic]),
    ("audiobook", &[NonMusic]),
    ("childrensmusic", &[Childrens]),
    ("marchingband", &[BrassMilitary]),
    ("brassband", &[BrassMilitary]),
];

/// Endings that place a label the table doesn't list, such as `tech house`
/// or `liquid drum and bass`. Tried in order; normalised.
const SUFFIXES: &[(&str, &[Family])] = &[
    ("hiphop", &[HipHop]),
    ("drumandbass", &[Electronic]),
    ("house", &[Electronic]),
    ("techno", &[Electronic]),
    ("trance", &[Electronic]),
    ("step", &[Electronic]),
    ("breakbeat", &[Electronic]),
    ("garage", &[Electronic]),
    ("electronic", &[Electronic]),
    ("ambient", &[Electronic]),
    ("disco", &[Electronic, FunkSoul]),
    ("metal", &[Rock]),
    ("punk", &[Rock]),
    ("rock", &[Rock]),
    ("pop", &[Pop]),
    ("rap", &[HipHop]),
    ("jazz", &[Jazz]),
    ("blues", &[Blues]),
    ("soul", &[FunkSoul]),
    ("funk", &[FunkSoul]),
    ("reggae", &[Reggae]),
    ("folk", &[FolkCountry]),
    ("country", &[FolkCountry]),
    ("classical", &[Classical]),
    ("soundtrack", &[StageScreen]),
];

/// The broad families a label belongs to; empty when it isn't mapped.
pub fn families(label: &str) -> &'static [Family] {
    if let Some((genre, _)) = split_discogs(label) {
        let genre = normalise(genre);
        return DISCOGS
            .iter()
            .find(|(name, _)| *name == genre)
            .map_or(&[], |(_, family)| std::slice::from_ref(family));
    }
    let name = alias(normalise(label));
    if let Some((_, f)) = GENRES.iter().find(|(n, _)| *n == name) {
        return f;
    }
    SUFFIXES
        .iter()
        .find(|(end, _)| name.ends_with(end))
        .map_or(&[], |(_, f)| f)
}

/// How many of an Engine's top labels are compared. `oximedia` ranks only six
/// broad genres, so its top five would match nearly any Track; it is judged
/// on its first one.
pub fn labels_compared(engine: &str) -> usize {
    match engine {
        "oximedia" => 1,
        _ => MAX_RANKED,
    }
}

/// The Engine's top labels against the reference genres, or `None` when
/// either side has none, so the Track isn't compared.
pub fn genre_outcome(engine: &[&str], reference: &[&str]) -> Option<Outcome> {
    let engine = &engine[..engine.len().min(MAX_RANKED)];
    if engine.is_empty() || reference.is_empty() {
        return None;
    }
    let names: Vec<String> = reference.iter().map(|l| match_name(l)).collect();
    if engine.iter().any(|l| names.contains(&match_name(l))) {
        return Some(Outcome::Match);
    }
    let engine_families: Vec<Family> = engine.iter().flat_map(|l| families(l)).copied().collect();
    let reference_families: Vec<Family> = reference
        .iter()
        .flat_map(|l| families(l))
        .copied()
        .collect();
    if engine_families.is_empty() || reference_families.is_empty() {
        return Some(Outcome::NotComparable);
    }
    Some(
        if engine_families
            .iter()
            .any(|f| reference_families.contains(f))
        {
            Outcome::Related
        } else {
            Outcome::Different
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genre_outcomes() {
        use Outcome::*;
        let cases: &[(&[&str], &[&str], Option<Outcome>)] = &[
            // Match, whatever the case, punctuation or spacing.
            (&["Hip-Hop"], &["hip hop"], Some(Match)),
            (&["HipHop"], &["hip hop"], Some(Match)),
            (&["electronic"], &["Electronic"], Some(Match)),
            (
                &["Electronic---Drum n Bass"],
                &["drum and bass"],
                Some(Match),
            ),
            (&["Electronic---Drum n Bass"], &["Drum & Bass"], Some(Match)),
            (&["Electronic---Deep House"], &["deep house"], Some(Match)),
            (&["Electronic---Synth-pop"], &["synthpop"], Some(Match)),
            (&["Funk / Soul---RnB/Swing"], &["rnb swing"], Some(Match)),
            (&["Rock---Rock & Roll"], &["rock and roll"], Some(Match)),
            // A lower-ranked label matches.
            (&["rock", "pop"], &["jazz", "pop"], Some(Match)),
            (
                &["a", "b", "c", "d", "Electronic---Techno"],
                &["v", "w", "x", "y", "techno"],
                Some(Match),
            ),
            // Only the top five count.
            (
                &["a", "b", "c", "d", "e", "techno"],
                &["techno"],
                Some(NotComparable),
            ),
            // Related: a shared family.
            (&["Electronic---Techno"], &["house"], Some(Related)),
            (&["electronic"], &["progressive house"], Some(Related)),
            (&["electronic"], &["hard techno"], Some(Related)),
            (&["rock"], &["heavy metal"], Some(Related)),
            (&["rock"], &["melodic death metal"], Some(Related)),
            (&["hip-hop"], &["trap"], Some(Related)),
            (&["pop"], &["synth-pop"], Some(Related)),
            // The Discogs genre is the family only, never a match.
            (&["Electronic---House"], &["electronic"], Some(Related)),
            // Different families.
            (&["jazz"], &["techno"], Some(Different)),
            (&["classical"], &["hip hop"], Some(Different)),
            (
                &["Electronic---House"],
                &["heavy metal", "punk"],
                Some(Different),
            ),
            // Not comparable: one side has no mapped label.
            (
                &["Electronic---House"],
                &["vaporwave-ish thing"],
                Some(NotComparable),
            ),
            (&["made-up label"], &["house"], Some(NotComparable)),
            // Some labels on a side mapping is enough.
            (
                &["made-up label", "rock"],
                &["house", "unmapped"],
                Some(Different),
            ),
            // Nothing to compare.
            (&[], &["house"], None),
            (&["house"], &[], None),
        ];
        for (engine, reference, expected) in cases {
            assert_eq!(
                genre_outcome(engine, reference),
                *expected,
                "{engine:?} vs {reference:?}"
            );
        }
    }

    #[test]
    fn normalises_case_punctuation_and_spacing() {
        for (label, expected) in [
            ("Hip-Hop", "hiphop"),
            ("hip hop", "hiphop"),
            ("HipHop", "hiphop"),
            ("Drum n Bass", "drumandbass"),
            ("drum 'n' bass", "drumandbass"),
            ("Drum & Bass", "drumandbass"),
            ("R&B", "randb"),
            ("Folk, World, & Country", "folkworldandcountry"),
            ("Funk / Soul", "funksoul"),
            ("Children's", "childrens"),
            ("  UK  Garage ", "ukgarage"),
        ] {
            assert_eq!(normalise(label), expected, "{label}");
        }
    }

    #[test]
    fn every_oximedia_label_maps() {
        for (label, family) in [
            ("electronic", Electronic),
            ("rock", Rock),
            ("classical", Classical),
            ("jazz", Jazz),
            ("hip-hop", HipHop),
            ("pop", Pop),
        ] {
            assert_eq!(families(label), &[family], "{label}");
        }
    }

    #[test]
    fn every_discogs_genre_maps() {
        for (genre, family) in [
            ("Blues", Blues),
            ("Brass & Military", BrassMilitary),
            ("Children's", Childrens),
            ("Classical", Classical),
            ("Electronic", Electronic),
            ("Folk, World, & Country", FolkCountry),
            ("Funk / Soul", FunkSoul),
            ("Hip Hop", HipHop),
            ("Jazz", Jazz),
            ("Latin", Latin),
            ("Non-Music", NonMusic),
            ("Pop", Pop),
            ("Reggae", Reggae),
            ("Rock", Rock),
            ("Stage & Screen", StageScreen),
        ] {
            let label = format!("{genre}---Some Style");
            assert_eq!(families(&label), &[family], "{label}");
        }
    }

    #[test]
    fn musicbrainz_genres_map() {
        for (label, expected) in [
            ("drum and bass", &[Electronic][..]),
            ("liquid drum and bass", &[Electronic]),
            ("psytrance", &[Electronic]),
            ("UK garage", &[Electronic]),
            ("dnb", &[Electronic]),
            ("electronica", &[Electronic]),
            ("disco", &[Electronic, FunkSoul]),
            ("r&b", &[FunkSoul, Blues]),
            ("rhythm and blues", &[FunkSoul, Blues]),
            ("indie rock", &[Rock]),
            ("conscious hip hop", &[HipHop]),
            ("dancehall", &[Reggae]),
            ("reggaeton", &[Latin, Reggae]),
            ("soundtrack", &[StageScreen]),
            ("country", &[FolkCountry]),
            ("vaporwave-ish thing", &[]),
        ] {
            assert_eq!(families(label), expected, "{label}");
        }
    }
}
