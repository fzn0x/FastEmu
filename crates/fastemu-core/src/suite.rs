/// The most characters of a suite's name, vendor, version and MIDlet names
/// that [`SuiteInfo`] holds for display. The longest of them in the test
/// folder has 40. The attributes in [`SuiteInfo::properties`] stay whole.
/// The suite reader cuts them to this, and the app's library cuts them
/// again before it keeps them.
pub const MAX_DISPLAY_CHARS: usize = 100;

/// What a MIDlet suite (a `.jar`, optionally with its `.jad`) says about
/// itself, read without starting it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SuiteInfo {
    /// `MIDlet-Name`.
    pub name: String,
    /// `MIDlet-Vendor`.
    pub vendor: String,
    /// `MIDlet-Version`.
    pub version: String,
    /// `MIDlet-Description`.
    pub description: Option<String>,
    /// The suite's icon as stored in the JAR (PNG, most often), from
    /// `MIDlet-Icon` or else the first MIDlet's icon.
    pub icon: Option<Vec<u8>>,
    /// The MIDlets the suite lists as `MIDlet-1`, `MIDlet-2`, and so on.
    pub midlets: Vec<MidletInfo>,
    /// Every attribute of the descriptor and the manifest, the descriptor's
    /// first, as the application properties `MIDlet.getAppProperty` reads.
    pub properties: Vec<(String, String)>,
    /// The size of the JAR in bytes.
    pub jar_bytes: u64,
}

impl SuiteInfo {
    /// The value of attribute `name`. MIDP says descriptor attribute names
    /// are case-sensitive, but this lookup ignores case: suites in the wild
    /// spell names loosely, and a phone that found nothing returned `null`,
    /// which no game depends on.
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The screen size, as `(width, height)`, the suite says it was made
    /// for, or `None` when it says nothing or something unreadable. See
    /// [`NOKIA_ORIGINAL_SIZE`] for the attributes and their sources.
    pub fn declared_screen(&self) -> Option<(u32, u32)> {
        if let Some(value) = self.property(NOKIA_ORIGINAL_SIZE)
            && let Some((w, h)) = value.split_once(',')
            && let (Some(w), Some(h)) = (screen_side(w), screen_side(h))
        {
            return Some((w, h));
        }
        let w = screen_side(self.property(LGE_WIDTH)?)?;
        let h = screen_side(self.property(LGE_HEIGHT)?)?;
        Some((w, h))
    }
}

/// The attributes [`SuiteInfo::declared_screen`] reads, in the order it
/// tries them. Each holds a width and a height.
///
/// - `Nokia-MIDlet-Original-Display-Size`: "the resolution for which the
///   MIDlet was designed", value `<width,height>` such as `176,208`
///   (Nokia's Java Developer's Library, "JAD and JAR manifest attributes",
///   S60 3rd Edition and later; reproduced at
///   <https://wupp.cc/2011/02/20/nokia-jad-and-jar-manifest-attributes/>).
///   `Nokia-MIDlet-Target-Display-Size` is not read: it names the size the
///   phone scales to, not the size the game was made for.
/// - `LGE-MIDlet-Width` and `LGE-MIDlet-Height`: separate attributes with
///   plain numbers, as LG phones' suites carry them (for example `240` and
///   `400` in the Samsung build of JTube). No LG document was found; the
///   spelling and use come from community posts, such as the Stack Overflow
///   question "how to remove virtual keypad from games apps".
const NOKIA_ORIGINAL_SIZE: &str = "Nokia-MIDlet-Original-Display-Size";
const LGE_WIDTH: &str = "LGE-MIDlet-Width";
const LGE_HEIGHT: &str = "LGE-MIDlet-Height";

/// The largest side a declared size may have. Larger values are junk.
const MAX_DECLARED_SIDE: u32 = 4096;

/// A screen side from a decimal number, or `None` for junk and for sizes
/// that no phone had.
fn screen_side(text: &str) -> Option<u32> {
    let n: u32 = text.trim().parse().ok()?;
    (1..=MAX_DECLARED_SIDE).contains(&n).then_some(n)
}

/// One `MIDlet-<n>` entry of a suite.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MidletInfo {
    pub name: String,
    /// The icon's path inside the JAR.
    pub icon_path: Option<String>,
    /// The fully qualified class, such as `com.example.Game`.
    pub class_name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_ignores_case() {
        let info = SuiteInfo {
            properties: vec![("MIDlet-Name".into(), "Snake".into())],
            ..SuiteInfo::default()
        };
        assert_eq!(info.property("midlet-name"), Some("Snake"));
        assert_eq!(info.property("MIDlet-Vendor"), None);
    }

    fn with(props: &[(&str, &str)]) -> SuiteInfo {
        SuiteInfo {
            properties: props
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            ..SuiteInfo::default()
        }
    }

    #[test]
    fn a_nokia_original_size_is_read() {
        let info = with(&[("Nokia-MIDlet-Original-Display-Size", "176,208")]);
        assert_eq!(info.declared_screen(), Some((176, 208)));
    }

    #[test]
    fn odd_spacing_and_case_are_read() {
        let info = with(&[("nokia-midlet-original-display-size", " 240 , 320 ")]);
        assert_eq!(info.declared_screen(), Some((240, 320)));
    }

    #[test]
    fn lg_width_and_height_are_read() {
        let info = with(&[("LGE-MIDlet-Width", "240"), ("LGE-MIDlet-Height", "400")]);
        assert_eq!(info.declared_screen(), Some((240, 400)));
    }

    #[test]
    fn the_nokia_size_wins_over_the_lg_size() {
        let info = with(&[
            ("LGE-MIDlet-Width", "240"),
            ("LGE-MIDlet-Height", "400"),
            ("Nokia-MIDlet-Original-Display-Size", "360,640"),
        ]);
        assert_eq!(info.declared_screen(), Some((360, 640)));
    }

    #[test]
    fn junk_sizes_are_ignored() {
        for value in [
            "",
            "240",
            "240x320",
            "a,b",
            "0,320",
            "240,-1",
            "240,320,1",
            "99999,99999",
        ] {
            let info = with(&[("Nokia-MIDlet-Original-Display-Size", value)]);
            assert_eq!(info.declared_screen(), None, "{value:?}");
        }
        let half = with(&[("LGE-MIDlet-Width", "240")]);
        assert_eq!(half.declared_screen(), None);
    }

    #[test]
    fn a_junk_nokia_size_falls_back_to_the_lg_size() {
        let info = with(&[
            ("Nokia-MIDlet-Original-Display-Size", "x"),
            ("LGE-MIDlet-Width", "176"),
            ("LGE-MIDlet-Height", "220"),
        ]);
        assert_eq!(info.declared_screen(), Some((176, 220)));
    }

    #[test]
    fn no_attribute_declares_nothing() {
        assert_eq!(SuiteInfo::default().declared_screen(), None);
        assert_eq!(
            with(&[("Nokia-MIDlet-On-Screen-Keypad", "no")]).declared_screen(),
            None
        );
    }
}
