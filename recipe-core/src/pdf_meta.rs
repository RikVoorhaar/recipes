//! Safe filenames for downloadable recipe PDFs.

/// Build a quoted and RFC 5987 `Content-Disposition` value. User input never
/// enters the header unescaped, and the fallback name is plain ASCII.
pub fn pdf_disposition(title: &str) -> String {
    let mut name = String::new();
    for ch in title.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || matches!(
                ch,
                '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            ) {
            '_'
        } else {
            ch
        };
        if name.len() + ch.len_utf8() > 120 {
            break;
        }
        name.push(ch);
    }
    let name = name.trim().trim_matches('.').trim();
    let name = if name.is_empty() { "recipe" } else { name };
    // Windows treats these device names as reserved even with an extension.
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    let name = if reserved {
        format!("_{name}")
    } else {
        name.to_owned()
    };
    let fallback: String = name
        .chars()
        .map(|ch| if ch.is_ascii() && ch != '%' { ch } else { '_' })
        .collect();
    let filename = format!("{name}.pdf");
    let mut encoded = String::new();
    for byte in filename.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(encoded, "%{byte:02X}").unwrap();
        }
    }
    format!("attachment; filename=\"{fallback}.pdf\"; filename*=UTF-8''{encoded}")
}

/// A collection name derived from its first recipe title and count.
pub fn collection_pdf_disposition(titles: &[&str]) -> String {
    match titles {
        [] => pdf_disposition("recipe"),
        [title] => pdf_disposition(title),
        [first, ..] => {
            let mut title = String::new();
            for ch in first.chars().flat_map(char::to_lowercase) {
                let ch = if ch.is_whitespace() { '-' } else { ch };
                if title.len() + ch.len_utf8() > 80 {
                    break;
                }
                title.push(ch);
            }
            pdf_disposition(&format!(
                "{}-and-{}-more",
                title.trim_matches('-'),
                titles.len() - 1
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_are_safe_and_support_unicode() {
        assert_eq!(
            pdf_disposition("Crème brûlée"),
            "attachment; filename=\"Cr_me br_l_e.pdf\"; filename*=UTF-8''Cr%C3%A8me%20br%C3%BBl%C3%A9e.pdf"
        );
        assert_eq!(
            pdf_disposition("../a\\b\"\r\n%2F"),
            "attachment; filename=\"_a_b____2F.pdf\"; filename*=UTF-8''_a_b___%252F.pdf"
        );
        assert_eq!(
            pdf_disposition("..."),
            "attachment; filename=\"recipe.pdf\"; filename*=UTF-8''recipe.pdf"
        );
        assert!(pdf_disposition("CON").contains("\"_CON.pdf\""));
        assert!(pdf_disposition(&"é".repeat(200)).len() < 600);
        assert_eq!(
            collection_pdf_disposition(&["Soup", "Stew", "Bread"]),
            pdf_disposition("soup-and-2-more")
        );
    }
}
