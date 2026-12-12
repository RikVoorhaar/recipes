//! Portable bearer-token matching, independent of the persistence backend.
//!
//! Callers must supply only currently active tokens and recheck authorization
//! before subsequent operations where revocation can race with a request.
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub fn token_hash(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

/// Scan all active hashes, without stopping when a match is found.
pub fn matching_token<T>(
    candidate_hash: &str,
    rows: impl IntoIterator<Item = T>,
    hash: impl Fn(&T) -> &str,
) -> Option<T> {
    let mut matched = None;
    for row in rows {
        if bool::from(hash(&row).as_bytes().ct_eq(candidate_hash.as_bytes())) {
            matched = Some(row);
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_matches_active_tokens() {
        assert_eq!(
            token_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let rows = [("one", token_hash("first")), ("two", token_hash("second"))];
        assert_eq!(
            matching_token(&token_hash("second"), rows.clone(), |row| &row.1)
                .unwrap()
                .0,
            "two"
        );
        assert!(matching_token(&token_hash("missing"), rows, |row| &row.1).is_none());
    }
}
