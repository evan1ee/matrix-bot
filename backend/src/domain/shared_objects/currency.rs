//! How many decimals a ledger's amounts have. The ledger does not say, so the
//! bot must assume what Halo assumes, or not name an amount at all.

use super::balance::is_amount;
use crate::domain::finance::money::{exponent_for, format_amount, parse_amount, MoneyError};

/// Where Apple's formatter, which Halo uses, and [`exponent_for`] disagree.
/// Reading 5000 minor units of one of these could be wrong a hundredfold.
const DISPUTED: [&str; 32] = [
    "ADP", "AFN", "ALL", "BYR", "CLF", "COP", "ESP", "HUF", "IDR", "IQD", "IRR", "ITL", "KPW",
    "LAK", "LBP", "LUF", "MGA", "MGF", "MMK", "MRO", "PKR", "RSD", "SLL", "SOS", "STD", "SYP",
    "TMM", "TRL", "UYW", "YER", "ZMK", "ZWD",
];

/// The symbols people type, and the currencies written with them.
const SYMBOLS: [(char, &[&str]); 6] = [
    ('€', &["EUR"]),
    ('£', &["EGP", "FKP", "GBP", "GIP", "SDG", "SHP", "SSP"]),
    ('¥', &["CNY", "JPY"]),
    ('₹', &["INR"]),
    ('₩', &["KRW"]),
    (
        '$',
        &[
            "ARS", "AUD", "BBD", "BMD", "BND", "BSD", "BZD", "CAD", "CLP", "CUP", "DOP", "FJD",
            "GYD", "HKD", "JMD", "KYD", "LRD", "MXN", "NAD", "NZD", "SBD", "SGD", "SRD", "TTD",
            "TWD", "USD", "UYU", "XCD",
        ],
    ),
];

/// Why a text is no amount for a ledger.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LedgerAmountError {
    #[error(
        "I can't record amounts in {0}, because I can't be sure how many decimals Halo gives it"
    )]
    Unsupported(String),
    #[error("This ledger is in {0}, so write only the number, or the number and {0}")]
    NotThisCurrency(String),
    #[error("Write the decimals after a point, like 20.50, and a comma only between thousands")]
    Comma,
    #[error("{0}")]
    Number(MoneyError),
}

/// Reads `20`, `€20`, `20.50 EUR` or `1,234.50` into minor units of the
/// ledger's `currency`.
///
/// Anything [`parse_amount`] would drop without a word is judged here first: a
/// currency that is not the ledger's, and a comma or a space inside the number,
/// which could make 2,050 of `20,50`.
pub fn parse_ledger_amount(text: &str, currency: &str) -> Result<i64, LedgerAmountError> {
    let decimals =
        decimals(currency).ok_or_else(|| LedgerAmountError::Unsupported(currency.to_owned()))?;
    let in_number = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',' | '-');
    let (Some(start), Some(last)) = (text.find(in_number), text.rfind(in_number)) else {
        return Err(LedgerAmountError::Number(MoneyError::InvalidAmount));
    };
    // Every character of a number takes one byte.
    let (before, number, after) = (&text[..start], &text[start..=last], &text[last + 1..]);
    if ![before, after]
        .iter()
        .all(|part| fits(part.trim(), currency))
    {
        return Err(LedgerAmountError::NotThisCurrency(currency.to_owned()));
    }
    if !number.chars().all(in_number) {
        return Err(LedgerAmountError::Number(MoneyError::InvalidAmount));
    }
    if number.contains(',') && !commas_part_thousands(number, decimals) {
        return Err(LedgerAmountError::Comma);
    }
    let amount = parse_amount(number, decimals).map_err(LedgerAmountError::Number)?;
    is_amount(amount)
        .then_some(amount)
        .ok_or(LedgerAmountError::Number(MoneyError::OutOfRange))
}

/// Whether what stands beside a number is nothing, or names `currency`.
fn fits(beside: &str, currency: &str) -> bool {
    let is_symbol = || {
        SYMBOLS.iter().any(|(symbol, currencies)| {
            beside.strip_prefix(*symbol) == Some("") && currencies.contains(&currency)
        })
    };
    beside.is_empty() || beside.eq_ignore_ascii_case(currency) || is_symbol()
}

/// `1,234` and `1,234,567.89`, but not `20,50`, `0,500` or `1.5,0`. With three
/// decimals `1,234` could be either, so there it is not accepted.
fn commas_part_thousands(number: &str, decimals: u32) -> bool {
    let (whole, has_point) = match number.split_once('.') {
        Some((_, fraction)) if fraction.contains(',') => return false,
        Some((whole, _)) => (whole, true),
        None => (number, false),
    };
    let groups: Vec<&str> = whole.split(',').collect();
    let first_fits = (1..=3).contains(&groups[0].len()) && !groups[0].starts_with('0');
    let ambiguous = decimals == 3 && groups.len() == 2 && !has_point;
    first_fits && groups[1..].iter().all(|group| group.len() == 3) && !ambiguous
}

/// The decimals of `currency`, or `None` when nobody can be sure.
pub fn decimals(currency: &str) -> Option<u32> {
    (!DISPUTED.contains(&currency)).then(|| exponent_for(currency))
}

/// `1234` of `EUR` as `12.34 EUR`, or `None` where [`decimals`] is unsure.
pub fn amount_text(amount_minor: i64, currency: &str) -> Option<String> {
    let amount = format_amount(amount_minor, decimals(currency)?);
    Some(format!("{amount} {currency}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const APPLE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../contracts/halo/currency_decimals.json"
    ));

    #[test]
    fn every_currency_agrees_with_halo_or_is_refused() {
        let apple: BTreeMap<String, u32> = serde_json::from_str(APPLE).unwrap();
        assert!(apple.len() > 300);
        for (currency, expected) in &apple {
            let ours = decimals(currency);
            assert!(ours.is_none_or(|n| n == *expected), "{currency}: {ours:?}");
        }
        for currency in DISPUTED {
            let needed = exponent_for(currency) != apple[currency];
            assert!(needed, "{currency} is refused for no reason");
        }
    }

    #[test]
    fn an_amount_is_written_with_its_currency() {
        assert_eq!(amount_text(1234, "EUR").as_deref(), Some("12.34 EUR"));
        assert_eq!(amount_text(-5, "EUR").as_deref(), Some("-0.05 EUR"));
        assert_eq!(amount_text(5000, "JPY").as_deref(), Some("5000 JPY"));
        assert_eq!(amount_text(1234, "KWD").as_deref(), Some("1.234 KWD"));
        assert_eq!(amount_text(5000, "HUF"), None);
    }

    #[test]
    fn an_amount_may_name_the_ledgers_own_currency() {
        for (text, currency, minor) in [
            ("20", "EUR", 2000),
            ("20 EUR", "EUR", 2000),
            ("eur 20", "EUR", 2000),
            ("€20", "EUR", 2000),
            (" 20.5€ ", "EUR", 2050),
            ("€ 20 EUR", "EUR", 2000),
            ("$20", "AUD", 2000),
            ("¥1500", "JPY", 1500),
            (".50", "EUR", 50),
            ("1,234.50", "EUR", 123_450),
            ("1,234,567", "JPY", 1_234_567),
            ("1.234", "KWD", 1234),
            ("1,234.5", "KWD", 1_234_500),
        ] {
            assert_eq!(parse_ledger_amount(text, currency), Ok(minor), "{text}");
        }
    }

    #[test]
    fn another_currency_is_refused_and_not_dropped() {
        for (text, currency) in [
            ("$20", "EUR"),
            ("20 USD", "EUR"),
            ("€20", "USD"),
            ("€20 USD", "EUR"),
            ("$$20", "USD"),
            ("20 coffees", "EUR"),
            ("£20", "JPY"),
        ] {
            let expected = LedgerAmountError::NotThisCurrency(currency.into());
            assert_eq!(parse_ledger_amount(text, currency), Err(expected), "{text}");
        }
        let expected = LedgerAmountError::Unsupported("HUF".into());
        assert_eq!(parse_ledger_amount("5000", "HUF"), Err(expected));
    }

    #[test]
    fn a_comma_is_only_read_between_thousands() {
        for (text, currency) in [
            ("20,50", "EUR"),
            ("1,2345", "EUR"),
            ("0,500", "EUR"),
            (",500", "EUR"),
            ("1234,567", "EUR"),
            ("1.234,50", "EUR"),
            ("1,234", "KWD"),
        ] {
            let amount = parse_ledger_amount(text, currency);
            assert_eq!(amount, Err(LedgerAmountError::Comma), "{text}");
        }
    }

    #[test]
    fn what_is_no_amount_is_refused() {
        for (text, currency, why) in [
            ("1.234", "JPY", MoneyError::TooPrecise { max_decimals: 0 }),
            ("1.234", "EUR", MoneyError::TooPrecise { max_decimals: 2 }),
            ("-20", "EUR", MoneyError::NotPositive),
            ("0", "EUR", MoneyError::NotPositive),
            ("20 30", "EUR", MoneyError::InvalidAmount),
            ("20-30", "EUR", MoneyError::InvalidAmount),
            ("", "EUR", MoneyError::InvalidAmount),
            ("twenty", "EUR", MoneyError::InvalidAmount),
            ("10000000000.01", "EUR", MoneyError::OutOfRange),
        ] {
            let amount = parse_ledger_amount(text, currency);
            assert_eq!(amount, Err(LedgerAmountError::Number(why)), "{text}");
        }
    }
}
