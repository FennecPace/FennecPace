//! What the password of an account needs: it is the lock of all the account's data.
//!
//! The server decides; the app says the same before it asks. The server's web page has a copy
//! of these rules (`crates/server/web/page.js`, `NEEDS`): change both.

use serde::{Deserialize, Serialize};

/// The most characters.
pub const LONGEST: usize = 200;

/// What a server asks of new passwords; an administrator can change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "one switch for each rule")]
pub struct Rules {
    /// The fewest characters.
    pub length: u8,
    /// Upper- and lower-case letters.
    pub cases: bool,
    /// A digit.
    pub digit: bool,
    /// A symbol.
    pub symbol: bool,
    /// Nothing that is easy to guess.
    pub hard_to_guess: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            length: 12,
            cases: true,
            digit: true,
            symbol: true,
            hard_to_guess: true,
        }
    }
}

impl Rules {
    /// The least and the most that can be asked for as the length.
    pub const LENGTHS: (u8, u8) = (8, 64);

    /// Whether a server takes them.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.length >= Self::LENGTHS.0 && self.length <= Self::LENGTHS.1
    }

    /// The first thing `password` of the account `name` lacks; `None`: it is good.
    #[must_use]
    pub fn lacks(&self, password: &str, name: &str) -> Option<Need> {
        let long = (usize::from(self.length)..=LONGEST).contains(&password.chars().count());
        let has = |is: fn(char) -> bool| password.chars().any(is);
        [
            (Need::Length(self.length), long),
            (
                Need::Cases,
                !self.cases || has(char::is_uppercase) && has(char::is_lowercase),
            ),
            (Need::Digit, !self.digit || has(|c| c.is_ascii_digit())),
            (Need::Symbol, !self.symbol || has(|c| !c.is_alphanumeric())),
            (
                Need::HardToGuess,
                !self.hard_to_guess || !easy(password, name),
            ),
        ]
        .into_iter()
        .find_map(|(need, met)| (!met).then_some(need))
    }
}

/// Neighbours on a keyboard, in the alphabet and in counting.
const ROWS: [&str; 8] = [
    "abcdefghijklmnopqrstuvwxyz",
    "01234567890",
    "qwertyuiop",
    "qwertzuiop",
    "asdfghjkl",
    "zxcvbnm",
    "yxcvbnm",
    "1qay2wsx3edc",
];
/// So many of a row in a row are too many.
const IN_A_ROW: usize = 4;

/// Words that are tried first, also when written like `P@ssw0rd`.
const WORDS: [&str; 12] = [
    "password",
    "passwort",
    "kennwort",
    "letmein",
    "welcome",
    "willkommen",
    "iloveyou",
    "changeme",
    "geheim",
    "admin",
    "fennecpace",
    "treadmill",
];

/// One thing a password needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// So many characters or more, and not more than [`LONGEST`].
    Length(u8),
    /// An upper-case and a lower-case letter.
    Cases,
    /// A digit.
    Digit,
    /// Something that is no letter and no digit; a space counts.
    Symbol,
    /// No repeated piece, no row of keys, no common word and not the account's name.
    HardToGuess,
}

fn easy(password: &str, name: &str) -> bool {
    // Longer ones are refused for their length: no work for them.
    let low: Vec<char> = password.to_lowercase().chars().take(LONGEST + 1).collect();
    let plain: String = low
        .iter()
        .map(|c| match c {
            '@' => 'a',
            '$' => 's',
            '0' => 'o',
            '3' => 'e',
            other => *other,
        })
        .filter(|c| c.is_alphanumeric())
        .collect();
    let text: String = low.iter().collect();
    let name = name.to_lowercase();
    repeats(&low)
        || in_a_row(&low)
        || WORDS.iter().any(|word| plain.contains(word))
        || (name.chars().count() >= 3 && text.contains(&name))
}

/// `aaaa`, `asdasdasd`, or the same thing twice and nothing else.
fn repeats(text: &[char]) -> bool {
    let twice = text.len() >= 2
        && text.len().is_multiple_of(2)
        && text.split_at(text.len() / 2).0 == text.split_at(text.len() / 2).1;
    twice
        || (1..=text.len() / 3).any(|size| {
            let times = if size == 1 { 4 } else { 3 };
            // So many in a row equal the character `size` before them.
            let mut same = 0;
            text.iter().zip(text.iter().skip(size)).any(|(a, b)| {
                same = if a == b { same + 1 } else { 0 };
                same >= size * (times - 1)
            })
        })
}

/// `1234`, `qwer`, `dcba`.
fn in_a_row(text: &[char]) -> bool {
    text.windows(IN_A_ROW).any(|part| {
        let there: String = part.iter().collect();
        let back: String = part.iter().rev().collect();
        ROWS.iter()
            .any(|row| row.contains(&there) || row.contains(&back))
    })
}

#[cfg(test)]
mod tests {
    use super::{LONGEST, Need, Rules};

    fn lacks(password: &str, name: &str) -> Option<Need> {
        Rules::default().lacks(password, name)
    }

    #[test]
    fn each_need_is_told_by_itself() {
        for (password, need) in [
            ("", Need::Length(12)),
            ("kX9#mPq2vL!", Need::Length(12)),
            ("kx9#mpq2vl!t", Need::Cases),
            ("KX9#MPQ2VL!T", Need::Cases),
            ("kXr#mPqwvL!t", Need::Digit),
            ("kX9fmPq2vLst", Need::Symbol),
        ] {
            assert_eq!(lacks(password, "ada"), Some(need), "{password}");
        }
        assert_eq!(lacks("kX9#mPq2vL!t", "ada"), None, "12 are enough");
    }

    #[test]
    fn only_what_the_server_asks_for_is_needed() {
        let rules = Rules {
            length: 8,
            cases: false,
            digit: false,
            symbol: false,
            hard_to_guess: false,
        };
        assert_eq!(rules.lacks("aaaaaaa", "ada"), Some(Need::Length(8)));
        assert_eq!(rules.lacks("aaaaaaaa", "ada"), None);
        assert_eq!(rules.lacks(&"a".repeat(LONGEST), "ada"), None);
        assert_eq!(
            rules.lacks(&"a".repeat(LONGEST + 1), "ada"),
            Some(Need::Length(8))
        );
        for (length, valid) in [(7, false), (8, true), (64, true), (65, false)] {
            assert_eq!(Rules { length, ..rules }.is_valid(), valid, "{length}");
        }
    }

    #[test]
    fn what_is_easy_to_guess_is_not_taken() {
        for password in [
            "asdasdasd1",
            "Asdasdasd1!xy",
            "Summer7!Summer7!",
            "kX9#aaaamPq2",
            "kX9#mPq-1234",
            "kX9#mPq-9876",
            "Qwertz!kX9#m",
            "P@ssw0rd!2026",
            "Fennec-Pace.27",
            "Ada.Lovelace!1",
        ] {
            assert!(super::easy(password, "ada"), "{password}");
        }
        for password in [
            "Correct horse battery 7",
            "kX9#aaamPq2v",
            "kX9#mPq-123v",
            "Two bananas & 1 kiwi",
        ] {
            assert_eq!(lacks(password, "ada"), None, "{password}");
        }
        // A name of two letters is in too many words.
        assert_eq!(lacks("Two bananas & 1 kiwi", "an"), None);
    }
}
