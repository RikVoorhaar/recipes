//! Automatic detection of cooking times and temperatures in method text.
//!
//! Authors write plain numbers with units (`30 minutes`, `74 °C`); the
//! renderers bold them so cooks can find them quickly. Detection is a plain
//! text scan, so it needs no Cooklang markup.
use crate::InstructionPart;
use regex::{Captures, Regex};
use std::sync::OnceLock;

const NUMBER: &str = r"\d+(?:[.,]\d+)?(?:\s?[½¼¾⅓⅔])?";
const RANGE_SEPARATOR: &str = r"\s?(?:[–—-]|to|or)\s?";

fn pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        let range = format!(r"{NUMBER}(?:{RANGE_SEPARATOR}{NUMBER})?");
        // A temperature needs a degree sign or a scale name, never a bare
        // "C" after a number, which could be anything.
        let temperature = format!(
            r"(?P<temp>{range})\s?(?:°\s?|º\s?|(?:degrees?|deg\.?)\s+)(?P<scale>[CFcf]\b|Celsius|Fahrenheit|celsius|fahrenheit)"
        );
        let qualifier =
            r"(?:at\s+least|at\s+most|about|around|approximately|roughly|up\s+to|another|a\s+further)\s+";
        let unit = r"(?:seconds?|secs?|minutes?|mins?|hours?|hrs?|days?)";
        let time = format!(
            r"(?P<time>(?:{qualifier})?(?:{range}[\s-]?{unit}\b|(?:half\s+)?an\s+hour\b))"
        );
        let overnight = r"(?P<overnight>\bovernight\b)";
        Regex::new(&format!(
            r"(?i)(?:\b(?:{temperature})|\b(?:{time})|{overnight})"
        ))
        .expect("key number pattern is valid")
    })
}

/// Normalizes a detected temperature to `74 °C` with a non-breaking space.
fn temperature(captures: &Captures<'_>) -> String {
    let scale = match captures["scale"].to_ascii_lowercase().as_str() {
        "f" | "fahrenheit" => 'F',
        _ => 'C',
    };
    format!("{}\u{a0}°{scale}", captures["temp"].trim())
}

/// Splits plain text into plain and key-number spans. Temperatures are
/// normalized so the degree sign is always present.
pub(crate) fn split(text: &str) -> Vec<InstructionPart> {
    let mut parts = Vec::new();
    let mut last = 0;
    for captures in pattern().captures_iter(text) {
        let found = captures.get(0).expect("whole match");
        if found.start() > last {
            parts.push(InstructionPart::Text(text[last..found.start()].to_owned()));
        }
        let span = if captures.name("temp").is_some() {
            temperature(&captures)
        } else {
            found.as_str().to_owned()
        };
        parts.push(InstructionPart::Strong(span));
        last = found.end();
    }
    if last < text.len() {
        parts.push(InstructionPart::Text(text[last..].to_owned()));
    }
    parts
}

/// Applies [`split`] to every plain part, leaving other parts untouched.
pub(crate) fn highlight(parts: Vec<InstructionPart>) -> Vec<InstructionPart> {
    parts
        .into_iter()
        .flat_map(|part| match part {
            InstructionPart::Text(text) => split(&text),
            other => vec![other],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strong(text: &str) -> Vec<String> {
        split(text)
            .into_iter()
            .filter_map(|part| match part {
                InstructionPart::Strong(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn detects_times_and_ranges() {
        assert_eq!(strong("Bake 30 minutes."), ["30 minutes"]);
        assert_eq!(strong("Fry for 10–12 minutes."), ["10–12 minutes"]);
        assert_eq!(
            strong("Simmer 3-4 min, then rest 1 hour."),
            ["3-4 min", "1 hour"]
        );
        assert_eq!(strong("Wait 2 to 3 hours."), ["2 to 3 hours"]);
        assert_eq!(strong("Rest 1½ hours."), ["1½ hours"]);
        assert_eq!(strong("Wait half an hour."), ["half an hour"]);
        assert_eq!(strong("Boil for 45 seconds."), ["45 seconds"]);
    }

    #[test]
    fn detects_qualifiers_and_overnight() {
        assert_eq!(
            strong("Cover and refrigerate for at least 30 minutes, or overnight."),
            ["at least 30 minutes", "overnight"]
        );
        assert_eq!(strong("Overnight is best."), ["Overnight"]);
        assert_eq!(strong("Rest up to 2 hours."), ["up to 2 hours"]);
    }

    #[test]
    fn temperatures_always_get_a_degree_sign() {
        let parts = split("Cook to 74°C in the thickest piece.");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1].text(), "74\u{a0}°C");
        assert_eq!(strong("Heat to 180 °C."), ["180\u{a0}°C"]);
        assert_eq!(strong("Heat to 350°F."), ["350\u{a0}°F"]);
        assert_eq!(strong("Oven at 180-200 °C."), ["180-200\u{a0}°C"]);
        assert_eq!(strong("Oven at 180 degrees C."), ["180\u{a0}°C"]);
        assert_eq!(strong("Heat to 74 degrees Celsius."), ["74\u{a0}°C"]);
    }

    #[test]
    fn ignores_other_numbers_and_words() {
        assert!(strong("Add 200 g flour and 2 eggs.").is_empty());
        assert!(strong("Use a 20 cm tin, 3 times.").is_empty());
        assert!(strong("Add 2 C of water.").is_empty());
        assert!(strong("The daylight hours and minutes pass.").is_empty());
    }

    #[test]
    fn keeps_surrounding_text_exactly() {
        let joined: String = split("Bake 20 minutes at 200°C, then rest.")
            .iter()
            .map(InstructionPart::text)
            .collect();
        assert_eq!(joined, "Bake 20 minutes at 200\u{a0}°C, then rest.");
    }
}
