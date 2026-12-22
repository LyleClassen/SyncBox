//! Musical keys as Analysis Results store them.

const SHARP_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

// Camelot wheel number for each pitch class (0 = C). Copied from
// `src/library/camelot.ts`, which the track table uses to show keys.
const MAJOR_CAMELOT: [u8; 12] = [8, 3, 10, 5, 12, 7, 2, 9, 4, 11, 6, 1];
const MINOR_CAMELOT: [u8; 12] = [5, 12, 7, 2, 9, 4, 11, 6, 1, 8, 3, 10];

/// How two keys sit on the Camelot wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRelation {
    /// The same key, whatever its spelling.
    Same,
    /// A major key and its relative minor: the same Camelot number.
    Relative,
    /// The same root, the other mode.
    Parallel,
    /// A fifth up or down in the same mode: one step round the wheel.
    Fifth,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// 0–11, C = 0.
    pub pitch_class: u8,
    pub minor: bool,
}

impl Key {
    pub fn new(pitch_class: u8, minor: bool) -> Self {
        Self {
            pitch_class: pitch_class % 12,
            minor,
        }
    }

    /// The stored form: the root with sharps, plus `m` for minor (`Am`,
    /// `F#`). The UI parses this like a Rekordbox key name and shows Camelot.
    pub fn canonical(self) -> String {
        let root = SHARP_NAMES[usize::from(self.pitch_class)];
        if self.minor {
            format!("{root}m")
        } else {
            root.to_owned()
        }
    }

    /// Reads a key in musical notation: a root with any sharps or flats,
    /// plus `m` for minor (`Am`, `F#`, `Db`, `Bbm`). Enharmonic spellings
    /// read as the same key. Mirrors the musical part of `parseAnyKey` in
    /// `src/library/camelot.ts`.
    pub fn parse(s: &str) -> Option<Key> {
        let s = s.trim();
        let mut chars = s.chars();
        let letter = chars.next()?.to_ascii_uppercase();
        let base = SHARP_NAMES
            .iter()
            .position(|n| n.len() == 1 && n.starts_with(letter))?;
        let mut pc = base as i32;
        let mut rest = chars.as_str();
        loop {
            let mut it = rest.chars();
            match it.next() {
                Some('#' | '♯') => pc += 1,
                Some('b' | '♭') => pc -= 1,
                _ => break,
            }
            rest = it.as_str();
        }
        let rest = rest.trim().to_ascii_lowercase();
        let minor = if rest.is_empty() || rest.starts_with("maj") {
            false
        } else if rest == "m" || rest.starts_with("min") {
            true
        } else {
            return None;
        };
        Some(Key::new(pc.rem_euclid(12) as u8, minor))
    }

    /// How `other` sits from this key. The same either way round.
    pub fn relation(self, other: Key) -> KeyRelation {
        let up = (other.pitch_class + 12 - self.pitch_class) % 12;
        match (self.minor == other.minor, up) {
            (true, 0) => KeyRelation::Same,
            (true, 5 | 7) => KeyRelation::Fifth,
            (false, 0) => KeyRelation::Parallel,
            // A major key's relative minor is a minor third down (9 up).
            (false, 9) if !self.minor => KeyRelation::Relative,
            (false, 3) if self.minor => KeyRelation::Relative,
            _ => KeyRelation::Other,
        }
    }

    pub fn camelot(self) -> String {
        let pc = usize::from(self.pitch_class);
        if self.minor {
            format!("{}A", MINOR_CAMELOT[pc])
        } else {
            format!("{}B", MAJOR_CAMELOT[pc])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_names_use_sharps() {
        assert_eq!(Key::new(9, true).canonical(), "Am");
        assert_eq!(Key::new(6, false).canonical(), "F#");
        assert_eq!(Key::new(10, true).canonical(), "A#m");
        assert_eq!(Key::new(12, false).canonical(), "C");
    }

    #[test]
    fn parses_sharps_flats_and_minor() {
        let cases = [
            ("C", Some(Key::new(0, false))),
            ("Am", Some(Key::new(9, true))),
            ("F#", Some(Key::new(6, false))),
            ("Gb", Some(Key::new(6, false))),
            ("Db", Some(Key::new(1, false))),
            ("Bbm", Some(Key::new(10, true))),
            ("A#m", Some(Key::new(10, true))),
            ("Cb", Some(Key::new(11, false))),
            (" e minor ", Some(Key::new(4, true))),
            ("F major", Some(Key::new(5, false))),
            ("", None),
            ("H", None),
            ("8A", None),
            ("Cx", None),
        ];
        for (s, expected) in cases {
            assert_eq!(Key::parse(s), expected, "{s:?}");
        }
        // Every canonical name reads back as itself.
        for minor in [false, true] {
            for pc in 0..12 {
                let k = Key::new(pc, minor);
                assert_eq!(Key::parse(&k.canonical()), Some(k));
            }
        }
    }

    #[test]
    fn relations_on_the_wheel() {
        use KeyRelation::*;
        let cases = [
            ("Am", "Am", Same),
            ("C#", "Db", Same),
            ("C", "Am", Relative),
            ("C", "Cm", Parallel),
            ("C", "G", Fifth),
            ("C", "F", Fifth),
            ("Am", "Em", Fifth),
            ("C", "Em", Other),
            ("C", "F#", Other),
            ("C", "Gm", Other),
        ];
        for (a, b, expected) in cases {
            let (ka, kb) = (Key::parse(a).unwrap(), Key::parse(b).unwrap());
            assert_eq!(ka.relation(kb), expected, "{a} → {b}");
            assert_eq!(kb.relation(ka), expected, "{b} → {a}");
        }
    }

    #[test]
    fn all_24_keys_in_camelot() {
        // The wheel as camelot.test.ts states it, by canonical name.
        let expected = [
            ("C", "8B"),
            ("C#", "3B"),
            ("D", "10B"),
            ("D#", "5B"),
            ("E", "12B"),
            ("F", "7B"),
            ("F#", "2B"),
            ("G", "9B"),
            ("G#", "4B"),
            ("A", "11B"),
            ("A#", "6B"),
            ("B", "1B"),
            ("Cm", "5A"),
            ("C#m", "12A"),
            ("Dm", "7A"),
            ("D#m", "2A"),
            ("Em", "9A"),
            ("Fm", "4A"),
            ("F#m", "11A"),
            ("Gm", "6A"),
            ("G#m", "1A"),
            ("Am", "8A"),
            ("A#m", "3A"),
            ("Bm", "10A"),
        ];
        let actual: Vec<(String, String)> = [false, true]
            .into_iter()
            .flat_map(|minor| (0..12).map(move |pc| Key::new(pc, minor)))
            .map(|k| (k.canonical(), k.camelot()))
            .collect();
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        assert_eq!(actual, expected);
    }
}
