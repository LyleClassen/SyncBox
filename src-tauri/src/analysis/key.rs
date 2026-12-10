//! Musical keys as Analysis Results store them.

const SHARP_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

// Camelot wheel number for each pitch class (0 = C). Copied from
// `src/library/camelot.ts`, which the track table uses to show keys.
const MAJOR_CAMELOT: [u8; 12] = [8, 3, 10, 5, 12, 7, 2, 9, 4, 11, 6, 1];
const MINOR_CAMELOT: [u8; 12] = [5, 12, 7, 2, 9, 4, 11, 6, 1, 8, 3, 10];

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
