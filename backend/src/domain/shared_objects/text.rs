//! What Halo accepts as a text, an entry id and a due date.

use unicode_segmentation::UnicodeSegmentation;

use super::SharedObjectError;

const TEXT_MAX_CHARACTERS: usize = 200;
const ENTRY_ID_MAX: usize = 16;

/// A title, item or description: not blank, and at most 200 of what a person
/// sees as one character. It is kept as written, surrounding spaces included.
pub fn is_readable_text(text: &str) -> bool {
    // Halo on iOS also counts a zero-width space as blank.
    let blank = text.chars().all(|c| c.is_whitespace() || c == '\u{200b}');
    // A character takes at least one byte, so most texts need no counting.
    let fits = || {
        text.len() <= TEXT_MAX_CHARACTERS || text.graphemes(true).nth(TEXT_MAX_CHARACTERS).is_none()
    };
    !blank && fits()
}

/// The id of an item, expense or settlement: 1 to 16 of `[a-z0-9]`.
pub fn is_entry_id(id: &str) -> bool {
    (1..=ENTRY_ID_MAX).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// `YYYY-MM-DD` with a month up to 12 and a day up to 31. Halo does not check
/// that the day exists, and refusing one here would show another state than it.
pub fn is_due_date(date: &str) -> bool {
    let number = |part: &str, digits: usize| {
        (part.len() == digits && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u16>().ok())
            .flatten()
    };
    let mut parts = date.split('-');
    let (year, month, day, rest) = (parts.next(), parts.next(), parts.next(), parts.next());
    year.is_some_and(|p| number(p, 4).is_some())
        && month.is_some_and(|p| number(p, 2).is_some_and(|m| (1..=12).contains(&m)))
        && day.is_some_and(|p| number(p, 2).is_some_and(|d| (1..=31).contains(&d)))
        && rest.is_none()
}

/// A text to put into a shared object, without the spaces around it. Halo's
/// clients disagree on what is blank, so one of them would drop a text that
/// only has characters nobody sees.
pub(super) fn writable(text: &str) -> Result<String, SharedObjectError> {
    let unseen = |c: char| {
        c.is_whitespace()
            || c.is_control()
            || matches!(
                c,
                '\u{ad}'
                    | '\u{61c}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{fe00}'..='\u{fe0f}'
                    | '\u{feff}'
            )
    };
    let text = text.trim();
    valid_text(text)?;
    if text.chars().all(unseen) {
        return Err(SharedObjectError::Text);
    }
    Ok(text.to_owned())
}

pub(super) fn valid_text(text: &str) -> Result<(), SharedObjectError> {
    is_readable_text(text)
        .then_some(())
        .ok_or(SharedObjectError::Text)
}

pub(super) fn valid_entry_id(id: &str) -> Result<(), SharedObjectError> {
    is_entry_id(id)
        .then_some(())
        .ok_or(SharedObjectError::EntryId)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One character to a person, 25 bytes.
    const FAMILY: &str = "👨‍👩‍👧‍👦";

    #[test]
    fn a_text_is_measured_in_what_a_person_sees() {
        assert!(is_readable_text(&FAMILY.repeat(200)));
        assert!(!is_readable_text(&FAMILY.repeat(201)));
        // A consonant and its vowel sign.
        assert!(is_readable_text(&"कि".repeat(200)));
        assert!(!is_readable_text(&"कि".repeat(201)));
        assert!(is_readable_text(&"a".repeat(200)));
        assert!(!is_readable_text(&"a".repeat(201)));
    }

    #[test]
    fn a_blank_text_cannot_be_read() {
        for blank in ["", " ", "\n\t", "\u{a0}\u{3000}", "\u{200b}", " \u{200b} "] {
            assert!(!is_readable_text(blank), "{blank:?}");
        }
        for text in ["a", " milk ", "\u{200b}a", "买菜"] {
            assert!(is_readable_text(text), "{text:?}");
        }
    }

    #[test]
    fn an_entry_id_is_short_and_lowercase() {
        for id in ["a", "7", "abc234", "0123456789abcdef"] {
            assert!(is_entry_id(id), "{id:?}");
        }
        for id in ["", "Milk", "a-b", "a b", "é", "٣", "0123456789abcdefg"] {
            assert!(!is_entry_id(id), "{id:?}");
        }
    }

    #[test]
    fn a_due_date_has_the_shape_of_one() {
        for date in ["2027-01-01", "2027-12-31", "2027-02-31", "0000-01-01"] {
            assert!(is_due_date(date), "{date:?}");
        }
        for date in [
            "",
            "2027",
            "2027-01",
            "2027-13-01",
            "2027-00-01",
            "2027-01-00",
            "2027-01-32",
            "2027--01-01",
            "+027-01-01",
            "2027-+1-01",
            "2027-1-1",
            "27-01-01",
            "2027-01-01-",
            "2027-01-01T00:00",
            " 2027-01-01",
            "２０２７-01-01",
        ] {
            assert!(!is_due_date(date), "{date:?}");
        }
    }
}
