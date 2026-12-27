//! How many decimals a ledger's amounts have. The ledger does not say, so the
//! bot must assume what Halo assumes, or not name an amount at all.

use crate::domain::finance::money::{exponent_for, format_amount};

/// Where Apple's formatter, which Halo uses, and [`exponent_for`] disagree.
/// Reading 5000 minor units of one of these could be wrong a hundredfold.
const DISPUTED: [&str; 32] = [
    "ADP", "AFN", "ALL", "BYR", "CLF", "COP", "ESP", "HUF", "IDR", "IQD", "IRR", "ITL", "KPW",
    "LAK", "LBP", "LUF", "MGA", "MGF", "MMK", "MRO", "PKR", "RSD", "SLL", "SOS", "STD", "SYP",
    "TMM", "TRL", "UYW", "YER", "ZMK", "ZWD",
];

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
}
