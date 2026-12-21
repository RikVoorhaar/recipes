//! Ranked recipe search for the public index.
//!
//! A query is split into words. Every word must match the title, the
//! ingredients, the tags or the method. A word matches a word of the text it
//! starts (a prefix); titles also match inside a word, as before. A query word
//! of five or more characters that matches no recipe that way is treated as a
//! typo: it then matches words within one edit of it. Correctly spelled words
//! therefore stay precise ("ginger" does not find "finger").
//!
//! Results rank by the best field any word matched (title, then ingredients,
//! then tags, then method), then by fewer words that only matched with a
//! typo, then by more matching fields. The index breaks remaining ties with
//! the visitor's chosen sort.

use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

/// Query words shorter than this must match exactly (as a prefix).
const FUZZY_MIN_CHARS: usize = 5;

/// Searchable fields in rank order: a title match ranks first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Field {
    Title,
    Ingredients,
    Tags,
    Body,
}

const FIELDS: [Field; 4] = [Field::Title, Field::Ingredients, Field::Tags, Field::Body];

/// The words of one recipe's searchable text, by field.
#[derive(Default)]
pub(crate) struct SearchDoc {
    title: Vec<String>,
    ingredients: Vec<String>,
    tags: Vec<String>,
    body: Vec<String>,
}

impl SearchDoc {
    pub(crate) fn new<'a>(
        title: &str,
        ingredients: impl IntoIterator<Item = &'a str>,
        tags: impl IntoIterator<Item = &'a str>,
        body: &str,
    ) -> Self {
        fn unique<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
            let mut out: Vec<String> = texts.into_iter().flat_map(words).collect();
            out.sort_unstable();
            out.dedup();
            out
        }
        Self {
            title: words(title),
            ingredients: unique(ingredients),
            tags: unique(tags),
            body: unique([body]),
        }
    }

    fn field(&self, field: Field) -> &[String] {
        match field {
            Field::Title => &self.title,
            Field::Ingredients => &self.ingredients,
            Field::Tags => &self.tags,
            Field::Body => &self.body,
        }
    }
}

/// How well a recipe matched; smaller sorts first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Score {
    /// The best field any query word matched.
    pub(crate) tier: Field,
    /// Query words that matched only with a typo.
    fuzzy_words: usize,
    /// More matching fields rank higher, so this counts the fields that did not match.
    missing_fields: usize,
}

/// Case-folded, accent-free words of `text`.
pub(crate) fn words(text: &str) -> Vec<String> {
    let folded: String = text
        .nfkd()
        .filter(|c| !crate::slug::is_combining_mark(*c))
        .case_fold()
        .collect();
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Strength {
    Exact,
    Fuzzy,
}

fn exact_match(query: &str, field: Field, word: &str) -> bool {
    word.starts_with(query) || (field == Field::Title && word.contains(query))
}

fn word_match(query: &str, fuzzy: bool, field: Field, word: &str) -> Option<Strength> {
    if exact_match(query, field, word) {
        return Some(Strength::Exact);
    }
    let query: Vec<char> = query.chars().collect();
    if !fuzzy || query.len() < FUZZY_MIN_CHARS {
        return None;
    }
    let word: Vec<char> = word.chars().collect();
    // Compare against the word's prefixes one shorter, as long and one longer
    // than the query, so a typo near the end of a prefix still matches.
    (query.len() - 1..=query.len() + 1)
        .filter(|&len| len <= word.len())
        .any(|len| within_one_edit(&query, &word[..len]))
        .then_some(Strength::Fuzzy)
}

/// Whether `a` and `b` differ by at most one insertion, deletion,
/// substitution or swap of adjacent characters.
fn within_one_edit(a: &[char], b: &[char]) -> bool {
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[prefix..], &b[prefix..]);
    match (a.len(), b.len()) {
        (0, n) | (n, 0) => n <= 1,
        (n, m) if n == m => {
            a[1..] == b[1..] || (n >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..])
        }
        (n, m) if n == m + 1 => a[1..] == *b,
        (n, m) if n + 1 == m => *a == b[1..],
        _ => false,
    }
}

/// Scores each of `docs` against the query words: `None` for a recipe that
/// does not match every word.
pub(crate) fn rank(query: &[String], docs: &[SearchDoc]) -> Vec<Option<Score>> {
    let fuzzy: Vec<bool> = query
        .iter()
        .map(|term| {
            !docs.iter().any(|doc| {
                FIELDS.into_iter().any(|field| {
                    doc.field(field)
                        .iter()
                        .any(|word| exact_match(term, field, word))
                })
            })
        })
        .collect();
    docs.iter().map(|doc| score(query, &fuzzy, doc)).collect()
}

fn score(query: &[String], fuzzy: &[bool], doc: &SearchDoc) -> Option<Score> {
    if query.is_empty() {
        return None;
    }
    let mut tier = Field::Body;
    let mut fuzzy_words = 0;
    let mut matched_fields = [false; FIELDS.len()];
    for (term, &fuzzy) in query.iter().zip(fuzzy) {
        let mut best_field = None;
        let mut exact = false;
        for (index, field) in FIELDS.into_iter().enumerate() {
            let strength = doc
                .field(field)
                .iter()
                .filter_map(|word| word_match(term, fuzzy, field, word))
                .min();
            if let Some(strength) = strength {
                matched_fields[index] = true;
                best_field.get_or_insert(field);
                exact |= strength == Strength::Exact;
            }
        }
        tier = tier.min(best_field?);
        fuzzy_words += usize::from(!exact);
    }
    Some(Score {
        tier,
        fuzzy_words,
        missing_fields: matched_fields.iter().filter(|matched| !**matched).count(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(title: &str, ingredients: &[&str], tags: &[&str], body: &str) -> SearchDoc {
        SearchDoc::new(
            title,
            ingredients.iter().copied(),
            tags.iter().copied(),
            body,
        )
    }

    /// The titles of the matching docs, best first; ties keep their order.
    fn search(query: &str, docs: &[SearchDoc]) -> Vec<String> {
        let mut hits: Vec<_> = rank(&words(query), docs)
            .into_iter()
            .zip(docs)
            .filter_map(|(score, doc)| score.map(|score| (score, doc.title.join(" "))))
            .collect();
        hits.sort_by_key(|(score, _)| *score);
        hits.into_iter().map(|(_, title)| title).collect()
    }

    fn library() -> Vec<SearchDoc> {
        vec![
            doc("Cake", &["flour"], &["dessert"], "Serve with coffee."),
            doc(
                "Tiramisu",
                &["ground coffee", "mascarpone"],
                &["dessert"],
                "Brew the coffee.",
            ),
            doc(
                "AeroPress coffee",
                &["ground coffee", "water"],
                &["drink"],
                "",
            ),
            doc("Bread", &["flour"], &[], "Poke with a finger."),
            doc("Curry", &["ginger", "chicken thigh"], &[], ""),
        ]
    }

    #[test]
    fn words_fold_case_and_accents() {
        assert_eq!(words("Crème Brûlée, 2×"), ["creme", "brulee", "2"]);
    }

    #[test]
    fn edits() {
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        assert!(within_one_edit(&c("chiken"), &c("chicken")));
        assert!(within_one_edit(&c("tomaot"), &c("tomato")));
        assert!(within_one_edit(&c("tomatp"), &c("tomato")));
        assert!(within_one_edit(&c("tomatoo"), &c("tomato")));
        assert!(!within_one_edit(&c("tmaot"), &c("tomato")));
    }

    #[test]
    fn ranks_title_then_ingredients_then_tags_then_method() {
        let docs = library();
        assert_eq!(
            search("coffee", &docs),
            ["aeropress coffee", "tiramisu", "cake"]
        );
        assert_eq!(search("dessert", &docs), ["cake", "tiramisu"]);
        assert_eq!(search("brew", &docs), ["tiramisu"]);
    }

    #[test]
    fn every_word_must_match_as_a_prefix() {
        let docs = library();
        assert_eq!(search("coffee mascarp", &docs), ["tiramisu"]);
        assert!(search("coffee chicken", &docs).is_empty());
        // Only titles match inside a word.
        assert_eq!(search("ffee", &docs), ["aeropress coffee"]);
        assert_eq!(search("amis", &docs), ["tiramisu"]);
    }

    #[test]
    fn typos_only_for_long_words_that_match_nothing_exactly() {
        let docs = library();
        assert_eq!(search("tiramsu", &docs), ["tiramisu"]);
        assert_eq!(search("chiken", &docs), ["curry"]);
        assert!(
            search("cofe", &docs).is_empty(),
            "short words need an exact prefix"
        );
        assert_eq!(
            search("ginger", &docs),
            ["curry"],
            "no typo match on finger"
        );
        // An exact word and a typo in one query.
        assert_eq!(search("ginger chiken", &docs), ["curry"]);
    }

    #[test]
    fn more_matching_fields_rank_higher() {
        let docs = vec![
            doc("Coffee one", &[], &[], ""),
            doc("Coffee two", &["coffee"], &[], "coffee"),
        ];
        assert_eq!(search("coffee", &docs), ["coffee two", "coffee one"]);
    }
}
