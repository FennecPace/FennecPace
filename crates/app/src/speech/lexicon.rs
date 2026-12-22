//! The built-in voice's pronunciations: cue sentences to phonemes.
//!
//! The voice model was trained on IPA phonemes in the style of eSpeak NG (US English: stress
//! marks before the stressed vowel, `ɹ`, `ɚ`, `ɾ`, `ᵻ`). The voice cues use a small, fixed
//! vocabulary ([`crate::model::voice`]), so the app carries no phonemizer: the words are listed
//! here, transcribed for this app, and numbers are spelled out in words. A sentence with a word
//! that is not listed is an error: the caller lets the old voice say it (see [`super::neural`]).
//! A test keeps the list in step with every sentence the cues can make.

/// The phonemes of `word` (lower case), or `None` for a word not listed.
fn word(word: &str) -> Option<&'static str> {
    Some(match word {
        // The sentences of `model::voice`.
        "at" => "æt",
        "changed" => "tʃˈeɪndʒd",
        "complete" => "kəmplˈiːt",
        "connection" => "kənˈɛkʃən",
        "cool" => "kˈuːl",
        "down" => "dˈaʊn",
        "finish" => "fˈɪnɪʃ",
        "flat" => "flˈæt",
        "hour" => "ˈaʊɚ",
        "hours" => "ˈaʊɚz",
        "incline" => "ɪŋklˈaɪn",
        "kilometre" => "kˈɪləmˌiːɾɚ",
        "kilometres" => "kˈɪləmˌiːɾɚz",
        "lost" => "lˈɔst",
        "metre" => "mˈiːɾɚ",
        "metres" => "mˈiːɾɚz",
        "mile" => "mˈaɪl",
        "miles" => "mˈaɪlz",
        "minus" => "mˈaɪnəs",
        "minute" => "mˈɪnɪt",
        "minutes" => "mˈɪnɪts",
        "next" => "nˈɛkst",
        "of" => "ʌv",
        "on" => "ɔn",
        "pace" => "pˈeɪs",
        "per" => "pɜː",
        "percent" => "pɚsˈɛnt",
        "point" => "pɔɪnt",
        "recover" => "ɹᵻkˈʌvɚ",
        "repeat" => "ɹᵻpˈiːt",
        "second" => "sˈɛkənd",
        "seconds" => "sˈɛkəndz",
        "speed" => "spˈiːd",
        "step" => "stˈɛp",
        "the" => "ðə",
        "treadmill" => "tɹˈɛdmɪl",
        "up" => "ˈʌp",
        "walking" => "wˈɔːkɪŋ",
        "warm" => "wˈɔːɹm",
        "work" => "wˈɜːk",
        "workout" => "wˈɜːkaʊt",
        // Numbers, as [`number`] spells them.
        "zero" => "zˈiəɹoʊ",
        "one" => "wˈʌn",
        "two" => "tˈuː",
        "three" => "θɹˈiː",
        "four" => "fˈɔːɹ",
        "five" => "fˈaɪv",
        "six" => "sˈɪks",
        "seven" => "sˈɛvən",
        "eight" => "ˈeɪt",
        "nine" => "nˈaɪn",
        "ten" => "tˈɛn",
        "eleven" => "ᵻlˈɛvən",
        "twelve" => "twˈɛlv",
        "thirteen" => "θˈɜːtiːn",
        "fourteen" => "fˈɔːɹtiːn",
        "fifteen" => "fˈɪftiːn",
        "sixteen" => "sˈɪkstiːn",
        "seventeen" => "sˈɛvəntˌiːn",
        "eighteen" => "ˈeɪtiːn",
        "nineteen" => "nˈaɪntiːn",
        "twenty" => "twˈɛnti",
        "thirty" => "θˈɜːɾi",
        "forty" => "fˈɔːɹɾi",
        "fifty" => "fˈɪfti",
        "sixty" => "sˈɪksti",
        "seventy" => "sˈɛvənti",
        "eighty" => "ˈeɪɾi",
        "ninety" => "nˈaɪnti",
        "hundred" => "hˈʌndɹɪd",
        "thousand" => "θˈaʊzənd",
        "million" => "mˈɪliən",
        "billion" => "bˈɪliən",
        _ => return None,
    })
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];

const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

/// The largest number spelled out: just below a trillion.
pub const MAX_NUMBER: u64 = 999_999_999_999;

/// Appends the words of `n` (US style, no "and"): 125 is "one hundred twenty five". `false`
/// for a number above [`MAX_NUMBER`].
fn number(n: u64, out: &mut Vec<&'static str>) -> bool {
    const GROUPS: [(u64, &str); 3] = [
        (1_000_000_000, "billion"),
        (1_000_000, "million"),
        (1000, "thousand"),
    ];
    if n > MAX_NUMBER {
        return false;
    }
    if n == 0 {
        out.push(ONES[0]);
        return true;
    }
    let mut rest = n;
    for (size, name) in GROUPS {
        if rest >= size {
            below_thousand(rest / size, out);
            out.push(name);
            rest %= size;
        }
    }
    if rest > 0 {
        below_thousand(rest, out);
    }
    true
}

/// The words of `n` in 1..=999.
fn below_thousand(n: u64, out: &mut Vec<&'static str>) {
    let index = |i: u64| usize::try_from(i).unwrap_or(0);
    if n >= 100 {
        out.push(ONES[index(n / 100)]);
        out.push("hundred");
    }
    let rest = n % 100;
    if rest >= 20 {
        out.push(TENS[index(rest / 10)]);
        if !rest.is_multiple_of(10) {
            out.push(ONES[index(rest % 10)]);
        }
    } else if rest > 0 {
        out.push(ONES[index(rest)]);
    }
}

/// One piece of a sentence.
enum Token {
    Word(&'static str),
    /// A clause mark kept for the voice's phrasing: `.` `,` `:` `;` `?` `!`.
    Mark(char),
}

/// `text` as phonemes for the voice: words separated by spaces, clause marks kept after their
/// word ("nˈɛkst: fˈɪnɪʃ.").
///
/// # Errors
///
/// A word that is not listed, a number past [`MAX_NUMBER`], or a character the voice cannot
/// say (anything but ASCII letters, digits, spaces, `-`, `'` and the clause marks).
pub fn phonemes(text: &str) -> Result<String, String> {
    let tokens = tokens(text)?;
    let mut out = String::new();
    let mut space = false;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::Word(phonemes) => {
                if space {
                    out.push(' ');
                }
                out.push_str(phonemes);
                // "per hour": a linking r before a vowel, as the voice learned it.
                if *phonemes == "pɜː"
                    && matches!(tokens.get(i + 1), Some(Token::Word(next)) if starts_with_vowel(next))
                {
                    out.push('ɹ');
                }
                space = true;
            }
            Token::Mark(mark) => {
                out.push(*mark);
                space = true;
            }
        }
    }
    Ok(out)
}

/// Whether `phonemes` begin with a vowel, stress marks aside.
fn starts_with_vowel(phonemes: &str) -> bool {
    phonemes
        .chars()
        .find(|c| !matches!(c, 'ˈ' | 'ˌ'))
        .is_some_and(|c| "aeiouæɐɑɒɔəɚɛɜɪʊʌᵻ".contains(c))
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c.is_ascii_alphabetic() || c == '\'' {
            let start = i;
            while chars
                .get(i)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == '\'')
            {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect::<String>().to_lowercase();
            let phonemes =
                word(&text).ok_or_else(|| format!("the built-in voice has no word \"{text}\""))?;
            tokens.push(Token::Word(phonemes));
        } else if c.is_ascii_digit() {
            let start = i;
            while chars.get(i).is_some_and(char::is_ascii_digit) {
                i += 1;
            }
            let digits: String = chars[start..i].iter().collect();
            let mut words = Vec::new();
            let fits = digits.parse::<u64>().is_ok_and(|n| number(n, &mut words));
            if !fits {
                return Err(format!("the built-in voice cannot say the number {digits}"));
            }
            // "12.5": "twelve point five", each decimal on its own.
            if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(char::is_ascii_digit) {
                words.push("point");
                i += 1;
                while let Some(digit) = chars.get(i).and_then(|c| c.to_digit(10)) {
                    words.push(ONES[usize::try_from(digit).unwrap_or(0)]);
                    i += 1;
                }
            }
            tokens.extend(words.into_iter().filter_map(word).map(Token::Word));
        } else if matches!(c, '.' | ',' | ':' | ';' | '?' | '!') {
            tokens.push(Token::Mark(c));
            i += 1;
        } else if c.is_whitespace() || c == '-' {
            i += 1;
        } else {
            return Err(format!("the built-in voice cannot say \"{c}\""));
        }
    }
    Ok(tokens)
}

/// Writes the words of `n` into `out`, separated by spaces: for tests and samples.
#[cfg(test)]
fn number_words(n: u64) -> String {
    use std::fmt::Write as _;
    let mut words = Vec::new();
    let mut out = String::new();
    if number(n, &mut words) {
        for (i, w) in words.iter().enumerate() {
            let _ = write!(out, "{}{w}", if i > 0 { " " } else { "" });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use fennecpace_core::units::{Distance, Incline, Pace, Speed};

    use super::*;
    use crate::model::Units;
    use crate::model::voice::{
        WORKOUT_COMPLETE, Warning, distance_words, duration_words, incline_words, pace_words,
        speed_words, warning_sentence,
    };

    #[test]
    fn a_cue_sentence_becomes_the_voices_phonemes() {
        assert_eq!(
            phonemes("Treadmill connection lost.").as_deref(),
            Ok("tɹˈɛdmɪl kənˈɛkʃən lˈɔst.")
        );
        assert_eq!(phonemes("Next: finish.").as_deref(), Ok("nˈɛkst: fˈɪnɪʃ."));
        assert_eq!(
            phonemes("Work, 12.5 kilometres per hour.").as_deref(),
            Ok("wˈɜːk, twˈɛlv pɔɪnt fˈaɪv kˈɪləmˌiːɾɚz pɜːɹ ˈaʊɚ.")
        );
    }

    #[test]
    fn per_links_only_before_a_vowel() {
        assert_eq!(
            phonemes("30 per kilometre").as_deref(),
            Ok("θˈɜːɾi pɜː kˈɪləmˌiːɾɚ")
        );
        assert_eq!(phonemes("per").as_deref(), Ok("pɜː"));
        assert_eq!(phonemes("per.").as_deref(), Ok("pɜː."));
    }

    #[test]
    fn numbers_are_spelled_out() {
        assert_eq!(number_words(0), "zero");
        assert_eq!(number_words(7), "seven");
        assert_eq!(number_words(19), "nineteen");
        assert_eq!(number_words(20), "twenty");
        assert_eq!(number_words(45), "forty five");
        assert_eq!(number_words(100), "one hundred");
        assert_eq!(number_words(400), "four hundred");
        assert_eq!(number_words(999), "nine hundred ninety nine");
        assert_eq!(number_words(1000), "one thousand");
        assert_eq!(number_words(1001), "one thousand one");
        assert_eq!(number_words(21_500), "twenty one thousand five hundred");
        assert_eq!(number_words(1_000_000), "one million");
        assert_eq!(
            number_words(MAX_NUMBER),
            "nine hundred ninety nine billion nine hundred ninety nine million nine hundred \
             ninety nine thousand nine hundred ninety nine"
        );
    }

    #[test]
    fn a_number_past_the_limit_is_an_error() {
        assert_eq!(number_words(MAX_NUMBER + 1), "");
        assert!(phonemes("1000000000000 metres").is_err());
        assert!(phonemes("99999999999999999999999 metres").is_err());
        assert!(phonemes("999999999999 metres").is_ok());
    }

    #[test]
    fn decimals_are_said_digit_by_digit() {
        assert_eq!(phonemes("1.25").as_deref(), Ok("wˈʌn pɔɪnt tˈuː fˈaɪv"));
        assert_eq!(phonemes("6.0").as_deref(), Ok("sˈɪks pɔɪnt zˈiəɹoʊ"));
        // A full stop after a number ends the sentence.
        assert_eq!(phonemes("of 10.").as_deref(), Ok("ʌv tˈɛn."));
    }

    #[test]
    fn unknown_words_and_signs_are_errors() {
        assert!(phonemes("Hello.").is_err());
        assert!(phonemes("5 %").is_err());
        assert!(phonemes("Schrittlänge").is_err());
        assert!(phonemes("4:30").is_ok(), "a colon is a clause mark");
    }

    #[test]
    fn case_spaces_and_hyphens_do_not_matter() {
        assert_eq!(
            phonemes("  WORKOUT   complete "),
            phonemes("Workout complete")
        );
        assert_eq!(phonemes("cool-down"), phonemes("cool down"));
        assert_eq!(phonemes("").as_deref(), Ok(""));
    }

    /// Every sentence the cues can make is in the list: the fixed ones, every kind of step, and
    /// the numbers and units over their ranges.
    #[test]
    fn every_cue_sentence_can_be_said() {
        let mut sentences: Vec<String> = [
            WORKOUT_COMPLETE,
            warning_sentence(Warning::LinkLost),
            warning_sentence(Warning::Console(crate::model::toasts::Axis::Speed)),
            warning_sentence(Warning::Console(crate::model::toasts::Axis::Incline)),
            "Next: finish.",
            "Next step.",
            "Recover, 3 minutes at walking pace.",
            "Warm up, Work, Recover, Cool down, warm up, recover, cool down.",
            "Repeat 3 of 10. Next: repeat 99 of 100, flat.",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        for secs in (0..7200).step_by(7).chain([86_399, 359_999]) {
            sentences.push(duration_words(Duration::from_secs(secs)));
        }
        for m in (0..100_000).step_by(37).chain([1, 1000, 1500, 42_195]) {
            sentences.push(distance_words(Distance::from_metres(m)));
        }
        for units in [Units::Metric, Units::Imperial] {
            for secs in (60..1200).step_by(5) {
                sentences.push(pace_words(Pace::from_secs_per_km(secs), units));
            }
            for centi in (0..2500).step_by(5) {
                sentences.push(speed_words(Speed::from_centi_kmh(centi), units));
            }
        }
        for deci in -100..=400 {
            sentences.push(incline_words(Incline::from_deci_percent(deci)));
        }
        for sentence in sentences {
            assert!(
                phonemes(&sentence).is_ok(),
                "{sentence}: {:?}",
                phonemes(&sentence)
            );
        }
    }
}
