//! Which voice says the voice cues (Settings, "Voice"), and the voices that are downloaded on
//! demand.
//!
//! Pure like the rest of the model. Every voice is one entry of the table in [`voices!`]
//! below ([`VOICES`]): its stored key, its name, its group in the list, its two pinned files
//! and the attribution its licence asks for. A new voice is one more entry there (and its
//! lines in `packaging/voice/NOTICE.txt`); [`VoiceChoice`] and [`VoiceChoice::ALL`] come from
//! the table.
//!
//! The user picks one of [`VoiceChoice::ALL`]; the choice is stored. On Linux and Windows one
//! voice ships with the app ([`VoiceChoice::BUNDLED`]) and is the default; on Android none does
//! (the APK stays small), every voice is downloaded and the default is the system's. The others
//! are downloaded only when the user asks ([`VoiceStore`]), never on their own. "System voice"
//! is the platform's own speech (speech programs on Linux, SAPI on Windows, text to speech on
//! Android).
//!
//! The voice that really speaks ([`speaking`]) is the chosen one when it can (downloaded, or
//! built in, or the system's); otherwise the one that spoke before, as long as it still can;
//! otherwise the built-in voice where there is one; otherwise the system's. The speaker adds
//! its own fallback below that (a voice still loading or failing: the built-in one where there
//! is one, then the system's).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One file to download: its path below the base URL of the downloads
/// (`crate::voices::BASE`), its size and its SHA-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pinned {
    /// The path below the base URL; its last part is the file's name there.
    pub path: &'static str,
    /// The size in bytes.
    pub size: u64,
    /// The SHA-256, lower-case hex.
    pub sha256: &'static str,
}

/// The two files of a downloadable voice: the model and its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Files {
    /// Becomes `voice.onnx`.
    pub model: Pinned,
    /// Becomes `voice.onnx.json`.
    pub config: Pinned,
}

impl Files {
    /// Bytes in all.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.model.size + self.config.size
    }
}

/// Where a voice is listed: the female voices first, then the male ones, then the system's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VoiceGroup {
    /// A female voice.
    Female,
    /// A male voice.
    Male,
    /// The platform's own speech.
    Device,
}

impl VoiceGroup {
    /// The muted word beside the name in the list; empty for the system's voice.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Female => "female",
            Self::Male => "male",
            Self::Device => "",
        }
    }
}

/// One voice of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    /// The voice.
    pub choice: VoiceChoice,
    /// The stored name (kebab-case), also the name of a downloaded voice's folder. Persisted:
    /// never renamed.
    pub key: &'static str,
    /// The name shown in Settings.
    pub label: &'static str,
    /// Where it is listed.
    pub group: VoiceGroup,
    /// Its pinned files; `None` for the system's voice. Kathleen's are the files the desktop
    /// packages ship (`packaging/voice/fetch.sh`); only a platform without a bundled voice
    /// offers her download (see [`VoiceChoice::downloadable`]).
    pub files: Option<Files>,
    /// The attribution line its licence asks for (also in `packaging/voice/NOTICE.txt`);
    /// `None`: none asked for.
    pub attribution: Option<&'static str>,
}

/// The table of voices: builds [`VoiceChoice`], [`VoiceChoice::ALL`] (in table order: the
/// order of the list) and [`VOICES`] from one entry per voice.
macro_rules! voices {
    ($($(#[$doc:meta])* $variant:ident {
        key: $key:literal,
        label: $label:literal,
        group: $group:ident,
        files: $files:expr,
        attribution: $attribution:expr $(,)?
    })*) => {
        /// A voice of the voice cues, stored in the settings file (`"voice"`) by its key.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum VoiceChoice {
            $($(#[$doc])* $variant,)*
        }

        impl VoiceChoice {
            /// How many voices there are.
            pub const COUNT: usize = [$($key),*].len();

            /// Every voice, in the order of the choice in Settings.
            pub const ALL: [Self; Self::COUNT] = [$(Self::$variant),*];
        }

        /// Every voice, in the order of [`VoiceChoice::ALL`].
        pub const VOICES: [Voice; VoiceChoice::COUNT] = [$(Voice {
            choice: VoiceChoice::$variant,
            key: $key,
            label: $label,
            group: VoiceGroup::$group,
            files: $files,
            attribution: $attribution,
        }),*];
    };
}

/// A pinned file below the base URL.
const fn pin(path: &'static str, size: u64, sha256: &'static str) -> Pinned {
    Pinned { path, size, sha256 }
}

/// The two files of a voice.
const fn files(model: Pinned, config: Pinned) -> Option<Files> {
    Some(Files { model, config })
}

voices! {
    /// The built-in voice of the desktop packages; downloaded on Android.
    Kathleen {
        key: "kathleen",
        label: "Kathleen",
        group: Female,
        files: files(
            pin(
                "en/en_US/kathleen/medium/en_US-kathleen-medium.onnx",
                63_221_984,
                "173115e17ff8efb7aa895a4957fb0bccf7c6d9048d82f8c5821902a68f959cc3",
            ),
            pin(
                "en/en_US/kathleen/medium/en_US-kathleen-medium.onnx.json",
                6_285,
                "9cb87b28715abfe6d73a70df52283fe29849950ecce74d2c36556db91d93c124",
            ),
        ),
        attribution: Some(
            "Kathleen: fine-tuned from a model trained on the Hi-Fi Multi-Speaker English TTS \
             Dataset (Bakhturina et al., NVIDIA, 2021), CC BY 4.0, https://www.openslr.org/109/",
        ),
    }
    /// A downloaded voice.
    Linda {
        key: "linda",
        label: "Linda",
        group: Female,
        files: files(
            pin(
                "en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx",
                63_531_379,
                "6f52a751e2349abe7a76735eb09dc1875298c77ea2342ffd2fef79ff81b87f22",
            ),
            pin(
                "en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx.json",
                4_972,
                "141d612cc0a95ed7efc1ca936b845c2364967f2e9217c5dbfcf69fc4d6c65860",
            ),
        ),
        attribution: None,
    }
    /// A downloaded voice.
    Kristin {
        key: "kristin",
        label: "Kristin",
        group: Female,
        files: files(
            pin(
                "en/en_US/kristin/medium/en_US-kristin-medium.onnx",
                63_531_379,
                "5849957f929cbf720c258f8458692d6103fff2f0e3d3b19c8259474bb06a18d4",
            ),
            pin(
                "en/en_US/kristin/medium/en_US-kristin-medium.onnx.json",
                4_968,
                "5681426d4aead22195de70531eeeeddb46493cfaffc5764b2ea3db73428b651c",
            ),
        ),
        attribution: None,
    }
    /// A downloaded voice.
    Cori {
        key: "cori",
        label: "Cori",
        group: Female,
        files: files(
            pin(
                "en/en_US/hifi_tts_92/medium/en_US-hifi_tts_92-medium.onnx",
                63_221_984,
                "14d19c09e5b08c9416ef856fd669118f91813b0772714e3d989adbd70f05ff91",
            ),
            pin(
                "en/en_US/hifi_tts_92/medium/en_US-hifi_tts_92-medium.onnx.json",
                6_409,
                "e593b75cb2795f02e3094831754746d1a9a5abfeb1f05f948c8d1753874e288b",
            ),
        ),
        attribution: Some(
            "Cori: trained on the Hi-Fi Multi-Speaker English TTS Dataset (Bakhturina et al., \
             NVIDIA, 2021), reader Cori Samuel (LibriVox), CC BY 4.0, https://www.openslr.org/109/",
        ),
    }
    /// A downloaded voice.
    Joe {
        key: "joe",
        label: "Joe",
        group: Male,
        files: files(
            pin(
                "en/en_US/joe/medium/en_US-joe-medium.onnx",
                63_221_984,
                "abf4b998e34045cbd00eaf050de2de620f81ded6eb8b85a24b022a1c2b3f08d2",
            ),
            pin(
                "en/en_US/joe/medium/en_US-joe-medium.onnx.json",
                6_284,
                "9b91a652090ffa8a49e36569afa9acc8ead2b3a22a950e8e6ca11914f3e85d56",
            ),
        ),
        attribution: None,
    }
    /// A downloaded voice.
    Mike {
        key: "mike",
        label: "Mike",
        group: Male,
        files: files(
            pin(
                "en/en_US/mike/medium/en_US-mike-medium.onnx",
                63_221_984,
                "6876866e3dfadc7f044bc5e4fbac16c47b5a1e79eaec04e3bb0c2c6e9da8a857",
            ),
            pin(
                "en/en_US/mike/medium/en_US-mike-medium.onnx.json",
                6_282,
                "8c6e040667a91624501e4b30c460ef389ad3c995164788c89dd9522151ecbc4c",
            ),
        ),
        attribution: None,
    }
    /// A downloaded voice.
    John {
        key: "john",
        label: "John",
        group: Male,
        files: files(
            pin(
                "en/en_US/john/medium/en_US-john-medium.onnx",
                63_531_379,
                "789c6c875726e627ddee93d51d8727859abe9c091c3d141591f4b83c2072e988",
            ),
            pin(
                "en/en_US/john/medium/en_US-john-medium.onnx.json",
                4_965,
                "af60f177b6b550f3d7a302720c0fb89e7f94a82b5dca464775ef63b1c69ba09a",
            ),
        ),
        attribution: None,
    }
    /// A downloaded voice.
    Norman {
        key: "norman",
        label: "Norman",
        group: Male,
        files: files(
            pin(
                "en/en_US/norman/medium/en_US-norman-medium.onnx",
                63_531_379,
                "b9739443232a80a59c7d18810dd856899bf16a7964725f5ab81ea49b1351cb71",
            ),
            pin(
                "en/en_US/norman/medium/en_US-norman-medium.onnx.json",
                4_968,
                "6c2db7f558a4a8deb9fe822583c1c5105f6c4e834dd0f9de8ad17a888ee9fe1d",
            ),
        ),
        attribution: None,
    }
    /// A downloaded voice.
    Bryce {
        key: "bryce",
        label: "Bryce",
        group: Male,
        files: files(
            pin(
                "en/en_US/bryce/medium/en_US-bryce-medium.onnx",
                63_531_379,
                "dc9caa6c313199ffb5ac698b6e542fa6cba388aeaf2731e25262e33b9810aef1",
            ),
            pin(
                "en/en_US/bryce/medium/en_US-bryce-medium.onnx.json",
                4_966,
                "7ceb1bc4af6d4e41b6d1edbb86c67e91e01eaa71f66db4cd0ae92ac704d415be",
            ),
        ),
        attribution: None,
    }
    /// The platform's own speech.
    System {
        key: "system",
        label: "System voice",
        group: Device,
        files: None,
        attribution: None,
    }
}

impl VoiceChoice {
    /// The voice that ships with the app on this platform: Kathleen in the desktop packages,
    /// none on Android, where every voice is downloaded.
    pub const BUNDLED: Option<Self> = if cfg!(target_os = "android") {
        None
    } else {
        Some(Self::Kathleen)
    };

    /// The voice picked until the user picks one, where `bundled` ships with the app: that
    /// voice, or the system's where none ships.
    #[must_use]
    pub const fn default_for(bundled: Option<Self>) -> Self {
        match bundled {
            Some(voice) => voice,
            None => Self::System,
        }
    }

    /// Its entry in the table.
    #[must_use]
    pub const fn entry(self) -> &'static Voice {
        &VOICES[self as usize]
    }

    /// The name shown in Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        self.entry().label
    }

    /// The stored name, also the name of a downloaded voice's folder.
    #[must_use]
    pub const fn key(self) -> &'static str {
        self.entry().key
    }

    /// Where it is listed.
    #[must_use]
    pub const fn group(self) -> VoiceGroup {
        self.entry().group
    }

    /// The voice stored under `key`; `None` for an unknown one.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == key)
    }

    /// Whether the voice is downloaded on demand where `bundled` ships with the app: every
    /// voice but that one and the system's.
    #[must_use]
    pub fn downloadable(self, bundled: Option<Self>) -> bool {
        self != Self::System && Some(self) != bundled
    }

    /// The place in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The voice at this place in [`Self::ALL`]; `None` outside.
    #[must_use]
    pub fn from_index(index: i32) -> Option<Self> {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }

    /// Reads a stored voice leniently: an unknown or broken value is the default, never an
    /// error of the whole settings file.
    ///
    /// # Errors
    ///
    /// Only what the deserializer itself fails with.
    pub fn lenient<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Known(VoiceChoice),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Raw::deserialize(deserializer)? {
            Raw::Known(voice) => voice,
            Raw::Other(_) => Self::default(),
        })
    }
}

impl Serialize for VoiceChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

impl<'de> Deserialize<'de> for VoiceChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = std::borrow::Cow::<'de, str>::deserialize(deserializer)?;
        Self::from_key(&key)
            .ok_or_else(|| serde::de::Error::unknown_variant(&key, &["a voice key of the table"]))
    }
}

impl Default for VoiceChoice {
    /// The voice of this platform until the user picks one ([`Self::default_for`]).
    fn default() -> Self {
        Self::default_for(Self::BUNDLED)
    }
}

/// Why a download did not end with a usable voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceFailure {
    /// The user cancelled it.
    Cancelled,
    /// The network or the disk failed.
    Failed,
    /// What came was not the pinned file (size or checksum): nothing was kept.
    Damaged,
}

/// Where a downloadable voice stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiceStore {
    /// Not on this computer.
    #[default]
    Missing,
    /// Being downloaded: bytes so far, of all.
    Downloading {
        /// Bytes so far.
        done: u64,
        /// Bytes in all.
        total: u64,
    },
    /// Downloaded and checked: usable offline.
    Ready,
    /// The last download failed; nothing was kept.
    Failed(VoiceFailure),
}

/// What the voice downloads report back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceReport {
    /// Bytes downloaded so far, of all.
    Progress(VoiceChoice, u64, u64),
    /// The download ended: checked and in place, or why not.
    Downloaded(VoiceChoice, Result<(), VoiceFailure>),
    /// The voice was removed (`true`), or its files could not all be removed (`false`: it
    /// counts as still there).
    Removed(VoiceChoice, bool),
}

/// The voice that speaks when `chosen` is picked, `before` spoke until now, `bundled` ships
/// with the app and `usable` tells which voices can speak right now.
#[must_use]
pub fn speaking(
    chosen: VoiceChoice,
    before: VoiceChoice,
    bundled: Option<VoiceChoice>,
    usable: impl Fn(VoiceChoice) -> bool,
) -> VoiceChoice {
    [chosen, before]
        .into_iter()
        .chain(bundled)
        .find(|v| usable(*v))
        .unwrap_or(VoiceChoice::System)
}

/// The size of a download, shown under the voice choice: "63 MB" (decimal megabytes, rounded).
#[must_use]
pub fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.saturating_add(500_000) / 1_000_000)
}

/// The line under the voice choice: where the `chosen` voice stands (`store`, for a
/// downloadable one; `bundled` ships with the app), and which voice speaks meanwhile when it
/// is not the chosen one.
#[must_use]
pub fn status(
    chosen: VoiceChoice,
    store: VoiceStore,
    speaking: VoiceChoice,
    bundled: Option<VoiceChoice>,
) -> String {
    let own = match (chosen, store) {
        (VoiceChoice::System, _) => "The device's own speech".to_owned(),
        _ if Some(chosen) == bundled => "Built in".to_owned(),
        (_, VoiceStore::Missing) => format!(
            "Not downloaded yet ({})",
            megabytes(crate::voices::download_bytes(chosen))
        ),
        (_, VoiceStore::Downloading { done, total }) => {
            format!("Downloading… {}%", done.saturating_mul(100) / total.max(1))
        }
        (_, VoiceStore::Ready) => "Downloaded".to_owned(),
        (_, VoiceStore::Failed(VoiceFailure::Damaged)) => {
            "The download was damaged; nothing was kept".to_owned()
        }
        (_, VoiceStore::Failed(_)) => "The download failed; check the connection".to_owned(),
    };
    if speaking == chosen {
        own
    } else {
        format!("{own}. Until then: {}", speaking.label())
    }
}

/// The button beside the voice choice for the `chosen` voice (`bundled` ships with the app);
/// empty: no button.
#[must_use]
pub fn action(chosen: VoiceChoice, store: VoiceStore, bundled: Option<VoiceChoice>) -> String {
    if !chosen.downloadable(bundled) {
        return String::new();
    }
    match store {
        VoiceStore::Missing | VoiceStore::Failed(_) => "Download".to_owned(),
        VoiceStore::Downloading { .. } => "Cancel".to_owned(),
        VoiceStore::Ready => "Remove".to_owned(),
    }
}

/// Whether the Test button may play: only when the `chosen` voice itself would speak. A voice
/// that is not downloaded yet would be tested with another voice's sound, which reads as
/// "the choice did nothing".
#[must_use]
pub fn can_test(chosen: VoiceChoice, store: VoiceStore, bundled: Option<VoiceChoice>) -> bool {
    !chosen.downloadable(bundled) || matches!(store, VoiceStore::Ready)
}

/// The sentence of the voice's Test button.
pub const TEST_SENTENCE: &str = "Next: 1 minute at 12.5 kilometres per hour, incline 2 percent.";

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    #[derive(Deserialize)]
    struct Stored {
        #[serde(default, deserialize_with = "VoiceChoice::lenient")]
        voice: VoiceChoice,
    }

    fn read(json: &str) -> VoiceChoice {
        serde_json::from_str::<Stored>(json).expect("read").voice
    }

    #[test]
    fn a_stored_voice_is_read_back_and_an_unknown_one_is_the_default() {
        for voice in VoiceChoice::ALL {
            let json = format!(
                "{{\"voice\":{}}}",
                serde_json::to_string(&voice).expect("w")
            );
            assert_eq!(read(&json), voice);
        }
        assert_eq!(read(r#"{"voice":"joe"}"#), VoiceChoice::Joe);
        assert_eq!(read(r#"{"voice":"cori"}"#), VoiceChoice::Cori);
        assert_eq!(read(r#"{"voice":"bryce"}"#), VoiceChoice::Bryce);
        assert_eq!(
            serde_json::to_string(&VoiceChoice::Norman).expect("w"),
            r#""norman""#
        );
        assert_eq!(read(r#"{"voice":"Norman"}"#), VoiceChoice::Kathleen);
        assert_eq!(read(r#"{"voice":"system"}"#), VoiceChoice::System);
        assert_eq!(read(r#"{"voice":"robot"}"#), VoiceChoice::Kathleen);
        assert_eq!(read(r#"{"voice":7}"#), VoiceChoice::Kathleen);
        assert_eq!(read(r#"{"voice":null}"#), VoiceChoice::Kathleen);
        assert_eq!(read("{}"), VoiceChoice::Kathleen);
    }

    #[test]
    fn indexes_match_the_list_and_outside_is_none() {
        for (i, voice) in VoiceChoice::ALL.iter().enumerate() {
            assert_eq!(voice.index(), i);
            assert_eq!(
                VoiceChoice::from_index(i32::try_from(i).expect("small")),
                Some(*voice)
            );
        }
        assert_eq!(VoiceChoice::from_index(-1), None);
        let past = i32::try_from(VoiceChoice::COUNT).expect("small");
        assert_eq!(VoiceChoice::from_index(past), None);
        assert_eq!(VoiceChoice::from_index(past - 1), Some(VoiceChoice::System));
    }

    #[test]
    fn the_list_is_female_then_male_then_the_system_voice() {
        let labels: Vec<&str> = VoiceChoice::ALL.iter().map(|v| v.label()).collect();
        assert_eq!(
            labels,
            [
                "Kathleen",
                "Linda",
                "Kristin",
                "Cori",
                "Joe",
                "Mike",
                "John",
                "Norman",
                "Bryce",
                "System voice"
            ]
        );
        let groups: Vec<VoiceGroup> = VoiceChoice::ALL.iter().map(|v| v.group()).collect();
        assert!(groups.is_sorted(), "{groups:?}");
        assert_eq!(VoiceChoice::ALL.last(), Some(&VoiceChoice::System));
        assert_eq!(VoiceChoice::System.group(), VoiceGroup::Device);
        assert_eq!(VoiceGroup::Female.label(), "female");
        assert_eq!(VoiceGroup::Male.label(), "male");
        assert_eq!(VoiceGroup::Device.label(), "");
    }

    #[test]
    fn the_table_is_consistent() {
        let mut keys = std::collections::HashSet::new();
        let mut labels = std::collections::HashSet::new();
        for (i, entry) in VOICES.iter().enumerate() {
            assert_eq!(entry.choice.index(), i);
            assert_eq!(entry.choice.entry(), entry);
            assert!(keys.insert(entry.key), "key {} twice", entry.key);
            assert!(labels.insert(entry.label), "name {} twice", entry.label);
            // Kebab-case: lower-case letters and digits, single hyphens inside.
            assert!(!entry.key.is_empty());
            assert!(
                entry
                    .key
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    && !entry.key.starts_with('-')
                    && !entry.key.ends_with('-')
                    && !entry.key.contains("--"),
                "{}",
                entry.key
            );
            assert_eq!(VoiceChoice::from_key(entry.key), Some(entry.choice));
            // Only the system's voice has no files, and it is the only one without a group.
            assert_eq!(
                entry.files.is_none(),
                entry.choice == VoiceChoice::System,
                "{}",
                entry.key
            );
            assert_eq!(
                entry.group == VoiceGroup::Device,
                entry.choice == VoiceChoice::System
            );
            if let Some(line) = entry.attribution {
                assert!(line.starts_with(&format!("{}: ", entry.label)), "{line}");
            }
        }
        // The stored keys of the first voices never change.
        assert_eq!(VoiceChoice::Kathleen.key(), "kathleen");
        assert_eq!(VoiceChoice::Joe.key(), "joe");
        assert_eq!(VoiceChoice::Linda.key(), "linda");
        assert_eq!(VoiceChoice::System.key(), "system");
        assert_eq!(VoiceChoice::from_key("robot"), None);
        assert_eq!(VoiceChoice::from_key(""), None);
        assert_eq!(VoiceChoice::from_key("Joe"), None);
    }

    #[test]
    fn the_voices_whose_licence_asks_for_it_carry_an_attribution() {
        let with: Vec<VoiceChoice> = VOICES
            .iter()
            .filter(|e| e.attribution.is_some())
            .map(|e| e.choice)
            .collect();
        assert_eq!(with, [VoiceChoice::Kathleen, VoiceChoice::Cori]);
    }

    #[test]
    fn the_chosen_voice_speaks_when_it_can_else_the_one_before_else_built_in_else_system() {
        use VoiceChoice::{Joe, Kathleen, Linda, System};
        let all = |_| true;
        let bundled = Some(Kathleen);
        assert_eq!(speaking(Joe, Kathleen, bundled, all), Joe);
        // Joe not downloaded: the voice before goes on.
        let no_joe = |v| v != Joe;
        assert_eq!(speaking(Joe, System, bundled, no_joe), System);
        assert_eq!(speaking(Joe, Linda, bundled, no_joe), Linda);
        // Neither: the built-in voice.
        let only_bundled = |v| v == Kathleen || v == System;
        assert_eq!(speaking(Joe, Linda, bundled, only_bundled), Kathleen);
        // No built-in voice either: the system's.
        assert_eq!(speaking(Joe, Linda, bundled, |v| v == System), System);
        assert_eq!(speaking(Kathleen, Kathleen, bundled, |_| false), System);
    }

    #[test]
    fn without_a_bundled_voice_a_missing_one_hands_over_to_the_system_not_to_kathleen() {
        use VoiceChoice::{Joe, Kathleen, Linda, System};
        // Android: Kathleen downloaded, Joe picked but not: the one before (System) goes on,
        // Kathleen is not tried as a built-in voice.
        let kathleen_and_system = |v| v == Kathleen || v == System;
        assert_eq!(speaking(Joe, System, None, kathleen_and_system), System);
        assert_eq!(speaking(Joe, Linda, None, |v| v == System), System);
        assert_eq!(
            speaking(Kathleen, System, None, kathleen_and_system),
            Kathleen
        );
        assert_eq!(speaking(Kathleen, Kathleen, None, |_| false), System);
    }

    #[test]
    fn the_default_is_the_bundled_voice_else_the_system_voice() {
        use VoiceChoice::{Kathleen, System};
        assert_eq!(VoiceChoice::default_for(Some(Kathleen)), Kathleen);
        assert_eq!(VoiceChoice::default_for(None), System);
        // This build: Kathleen on Linux and Windows, the system's voice on Android.
        let expected = if cfg!(target_os = "android") {
            System
        } else {
            Kathleen
        };
        assert_eq!(VoiceChoice::default(), expected);
        assert_eq!(
            VoiceChoice::BUNDLED,
            (!cfg!(target_os = "android")).then_some(Kathleen)
        );
    }

    #[test]
    fn without_a_bundled_voice_kathleen_is_downloaded_like_the_others() {
        use VoiceChoice::{Joe, Kathleen, Linda, System};
        for voice in [Kathleen, Joe, Linda] {
            assert!(voice.downloadable(None), "{voice:?}");
        }
        assert!(!System.downloadable(None));
        assert!(!Kathleen.downloadable(Some(Kathleen)));
        assert!(Joe.downloadable(Some(Kathleen)));
        assert_eq!(action(Kathleen, VoiceStore::Missing, None), "Download");
        assert_eq!(
            status(Kathleen, VoiceStore::Missing, System, None),
            "Not downloaded yet (63 MB). Until then: System voice"
        );
        assert_eq!(
            status(Kathleen, VoiceStore::Ready, Kathleen, None),
            "Downloaded"
        );
        assert_eq!(action(Kathleen, VoiceStore::Ready, None), "Remove");
        assert_eq!(
            status(System, VoiceStore::Missing, System, None),
            "The device's own speech"
        );
        assert_eq!(action(System, VoiceStore::Missing, None), "");
    }

    #[test]
    fn the_row_says_where_the_chosen_voice_stands() {
        use VoiceChoice::{Joe, Kathleen, Linda, System};
        let b = Some(Kathleen);
        assert_eq!(
            status(Kathleen, VoiceStore::Missing, Kathleen, b),
            "Built in"
        );
        assert_eq!(action(Kathleen, VoiceStore::Missing, b), "");
        assert_eq!(action(System, VoiceStore::Missing, b), "");
        assert_eq!(action(Joe, VoiceStore::Missing, b), "Download");
        assert_eq!(
            status(Joe, VoiceStore::Missing, Joe, b),
            "Not downloaded yet (63 MB)"
        );
        assert_eq!(
            status(Linda, VoiceStore::Missing, Linda, b),
            "Not downloaded yet (64 MB)"
        );
        assert_eq!(
            action(Linda, VoiceStore::Failed(VoiceFailure::Failed), b),
            "Download"
        );
        let half = VoiceStore::Downloading {
            done: 50,
            total: 200,
        };
        assert_eq!(
            status(Joe, half, Kathleen, b),
            "Downloading… 25%. Until then: Kathleen"
        );
        assert_eq!(action(Joe, half, b), "Cancel");
        assert_eq!(status(Joe, VoiceStore::Ready, Joe, b), "Downloaded");
        assert_eq!(action(Joe, VoiceStore::Ready, b), "Remove");
        assert_eq!(
            status(Linda, VoiceStore::Failed(VoiceFailure::Damaged), System, b),
            "The download was damaged; nothing was kept. Until then: System voice"
        );
    }

    #[test]
    fn test_plays_only_a_voice_that_would_itself_speak() {
        use VoiceChoice::{Joe, Kathleen};
        let b = Some(Kathleen);
        // Ships with the app, or is the system's: always there.
        assert!(can_test(Kathleen, VoiceStore::Missing, b));
        assert!(can_test(VoiceChoice::System, VoiceStore::Missing, b));
        // A download: only once it is complete.
        assert!(!can_test(Joe, VoiceStore::Missing, b));
        assert!(!can_test(
            Joe,
            VoiceStore::Downloading { done: 1, total: 2 },
            b
        ));
        assert!(!can_test(Joe, VoiceStore::Failed(VoiceFailure::Damaged), b));
        assert!(can_test(Joe, VoiceStore::Ready, b));
        // Where nothing ships (a phone), the first voice is a download too.
        assert!(!can_test(Kathleen, VoiceStore::Missing, None));
        assert!(can_test(Kathleen, VoiceStore::Ready, None));
    }

    #[test]
    fn sizes_are_shown_in_whole_megabytes() {
        assert_eq!(megabytes(63_221_984), "63 MB");
        assert_eq!(megabytes(63_531_379), "64 MB");
        assert_eq!(megabytes(0), "0 MB");
        assert_eq!(megabytes(u64::MAX), format!("{} MB", u64::MAX / 1_000_000));
    }
}
