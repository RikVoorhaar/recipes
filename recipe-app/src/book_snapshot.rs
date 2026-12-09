//! Read-only, in-memory representation of the current published book.
//!
//! This is deliberately separate from filesystem publication: callers must
//! validate paths and stage writes before using these bytes as an export.
// Diesel's QueryableByName derive expands to `field: field` initializers, which
// Clippy reports against the derive input.
#![allow(clippy::redundant_field_names)]
use crate::{
    database, decode_references, ingredient_names, normalize, storage::ImageStorage,
    RecipeReference,
};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Nullable, Text},
};
use serde::Serialize;
use sqlx::SqlitePool;
use std::{collections::BTreeMap, error::Error, io, sync::Arc};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(QueryableByName)]
struct Recipe {
    #[diesel(sql_type = Text)]
    id: String,
    #[diesel(sql_type = Text)]
    revision_id: String,
    #[diesel(sql_type = BigInt)]
    deleted: i64,
    #[diesel(sql_type = Text)]
    updated_at: String,
    #[diesel(sql_type = Text)]
    added_at: String,
    #[diesel(sql_type = Text)]
    author: String,
    #[diesel(sql_type = Text)]
    title: String,
    #[diesel(sql_type = Text)]
    description: String,
    #[diesel(sql_type = BigInt)]
    servings: i64,
    #[diesel(sql_type = Text)]
    tags: String,
    #[diesel(sql_type = Nullable<Text>)]
    defining_ingredients: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    source_url: Option<String>,
    #[diesel(sql_type = Text)]
    reference_json: String,
    #[diesel(sql_type = Nullable<Text>)]
    notes: Option<String>,
    #[diesel(sql_type = Text)]
    body: String,
    #[diesel(sql_type = Nullable<Text>)]
    image_ref: Option<String>,
}

#[derive(QueryableByName, Serialize)]
struct Ingredient {
    #[diesel(sql_type = Text)]
    id: String,
    #[diesel(sql_type = Text)]
    name: String,
    #[diesel(sql_type = Text)]
    normalized_name: String,
    #[diesel(sql_type = Nullable<Text>)]
    redirect_to: Option<String>,
    #[diesel(sql_type = BigInt)]
    deleted: i64,
}

#[derive(QueryableByName, Serialize)]
struct Alias {
    #[diesel(sql_type = Text)]
    normalized_alias: String,
    #[diesel(sql_type = Text)]
    alias: String,
    #[diesel(sql_type = Text)]
    ingredient_id: String,
}

#[derive(QueryableByName)]
struct ImageReference {
    #[diesel(sql_type = BigInt)]
    #[allow(dead_code)] // Only presence matters; Diesel still needs a typed column.
    value: i64,
}

#[derive(QueryableByName)]
struct Provenance {
    #[diesel(sql_type = BigInt)]
    ordinal: i64,
    #[diesel(sql_type = Text)]
    normalized_wording: String,
    #[diesel(sql_type = Text)]
    ingredient_id: String,
}

#[derive(QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    count: i64,
}

#[derive(Serialize)]
struct Registry {
    ingredients: Vec<Ingredient>,
    aliases: Vec<Alias>,
}

#[derive(Serialize)]
struct Link {
    ordinal: usize,
    wording: String,
    ingredient: String,
}

#[derive(Serialize)]
struct FrontMatter<'a> {
    id: &'a str,
    title: &'a str,
    description: &'a str,
    servings: i64,
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    defining_ingredients: Option<Vec<crate::DefiningIngredient>>,
    source_url: &'a Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    references: Vec<RecipeReference>,
    notes: &'a Option<String>,
    image: Option<String>,
    image_ref: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    added_at: Option<&'a str>,
    updated_at: &'a str,
    author: &'a str,
    ingredient_links: Vec<Link>,
}

/// A deterministic set of relative paths and file bytes, without a manifest.
/// It does not include drafts, tokens, private images, or revision history.
pub struct Snapshot {
    pub files: BTreeMap<String, Vec<u8>>,
    pub recipes: usize,
    pub ingredients: usize,
}

fn invalid(message: &str) -> Box<dyn Error + Send + Sync> {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

fn slug(title: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else {
            dash = true;
        }
    }
    if out.is_empty() {
        out.push_str("recipe");
    }
    out.truncate(out.len().min(80));
    out.trim_end_matches('-').to_owned()
}

fn insert(
    files: &mut BTreeMap<String, Vec<u8>>,
    path: String,
    bytes: Vec<u8>,
    bounded: bool,
) -> Result<()> {
    const MAX_FILES: usize = 9_990;
    const MAX_BYTES: usize = 256 * 1024 * 1024;
    if bounded
        && (files.len() >= MAX_FILES
            || files
                .values()
                .try_fold(bytes.len(), |sum, item| sum.checked_add(item.len()))
                .is_none_or(|sum| sum > MAX_BYTES))
    {
        return Err(invalid("book snapshot exceeds resource limit"));
    }
    if files.insert(path, bytes).is_some() {
        return Err(invalid("export filename collision"));
    }
    Ok(())
}

/// Capture database rows in one SQLite read transaction. Image objects are
/// immutable, so reading referenced objects during that transaction preserves
/// the same published state even while the server accepts writes.
///
/// The join, provenance and image queries stay as raw SQL because they are
/// clearer than the equivalent Diesel DSL; Diesel still maps every result into
/// the named fields above. `diesel_export` holds a reader permit and opens the
/// connection read-only, so exports are bounded like other reads.
pub async fn capture(pool: &SqlitePool, images: Arc<dyn ImageStorage>) -> Result<Snapshot> {
    capture_for_format(pool, images, true).await
}

/// Resource-limited variant used by the network backup endpoint.
pub async fn capture_bounded(pool: &SqlitePool, images: Arc<dyn ImageStorage>) -> Result<Snapshot> {
    database::diesel_export(pool, move |conn| {
        capture_rows(conn, images.as_ref(), true, true)
    })
    .await
}

pub(crate) async fn capture_for_format(
    pool: &SqlitePool,
    images: Arc<dyn ImageStorage>,
    include_added: bool,
) -> Result<Snapshot> {
    database::diesel_export(pool, move |conn| {
        capture_rows(conn, images.as_ref(), include_added, false)
    })
    .await
}

fn capture_rows(
    conn: &mut diesel::SqliteConnection,
    images: &dyn ImageStorage,
    include_added: bool,
    bounded: bool,
) -> Result<Snapshot> {
    conn.transaction(|conn| {
        if bounded {
            for query in [
                "SELECT COUNT(*) AS count FROM recipes",
                "SELECT COUNT(*) AS count FROM ingredients",
                "SELECT COUNT(*) AS count FROM ingredient_aliases",
                "SELECT COUNT(*) AS count FROM ingredient_resolution_provenance",
            ] {
                let count: Count = diesel::sql_query(query).get_result(conn)?;
                if count.count > 100_000 {
                    return Err(invalid("book row count exceeds resource limit"));
                }
            }
            for (table, columns) in [
                ("recipes r JOIN recipe_revisions v ON v.id=r.current_revision_id AND v.recipe_id=r.id",
                 "r.id r.current_revision_id r.added_at v.created_at v.author_label v.title v.description v.tags v.defining_ingredients v.source_url v.reference_json v.notes v.body v.image_ref"),
                ("ingredients", "id name normalized_name redirect_to"),
                ("ingredient_aliases", "normalized_alias alias ingredient_id"),
                ("ingredient_resolution_provenance", "normalized_wording ingredient_id"),
            ] {
                let lengths = columns.split_whitespace()
                    .map(|column| format!("coalesce(length(CAST({column} AS BLOB)),0)"))
                    .collect::<Vec<_>>().join("+");
                let query = format!("SELECT COALESCE(SUM({lengths}),0) AS count FROM {table}");
                let bytes: Count = diesel::sql_query(query).get_result(conn)?;
                if bytes.count > 64 * 1024 * 1024 {
                    return Err(invalid("book row bytes exceed resource limit"));
                }
            }
            let fallback_bytes: Count = diesel::sql_query(
                "SELECT COALESCE(SUM(COALESCE(length(CAST((\
                 SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id=r.id\
                 ) AS BLOB)),0)),0) AS count FROM recipes r WHERE r.added_at IS NULL",
            )
            .get_result(conn)?;
            if fallback_bytes.count > 64 * 1024 * 1024 {
                return Err(invalid("book row bytes exceed resource limit"));
            }
        }
        let recipes: Vec<Recipe> = diesel::sql_query(
            "SELECT r.id, r.current_revision_id AS revision_id, r.deleted, \
             v.created_at AS updated_at, COALESCE(r.added_at, (SELECT MIN(created_at) FROM recipe_revisions WHERE recipe_id=r.id)) AS added_at, v.author_label AS author, v.title, v.description, \
             v.servings, v.tags, v.defining_ingredients, v.source_url, v.reference_json, v.notes, v.body, v.image_ref \
             FROM recipes r JOIN recipe_revisions v ON v.id=r.current_revision_id \
             AND v.recipe_id=r.id ORDER BY r.id",
        )
        .load(conn)?;
        let recipe_count: Count = diesel::sql_query("SELECT COUNT(*) AS count FROM recipes")
            .get_result(conn)?;
        if recipe_count.count != recipes.len() as i64 {
            return Err(invalid("recipe has no current revision"));
        }
        let ingredients: Vec<Ingredient> = diesel::sql_query(
            "SELECT id,name,normalized_name,redirect_to,deleted FROM ingredients ORDER BY id",
        )
        .load(conn)?;
        let aliases: Vec<Alias> = diesel::sql_query(
            "SELECT normalized_alias,alias,ingredient_id FROM ingredient_aliases ORDER BY normalized_alias",
        )
        .load(conn)?;
        let mut current = BTreeMap::new();
        for ingredient in &ingredients {
            current.insert(
                ingredient.normalized_name.clone(),
                ingredient
                    .redirect_to
                    .as_ref()
                    .unwrap_or(&ingredient.id)
                    .clone(),
            );
        }
        for alias in &aliases {
            current
                .entry(alias.normalized_alias.clone())
                .or_insert_with(|| alias.ingredient_id.clone());
        }
        let mut files = BTreeMap::new();
        let ingredient_count = ingredients.len();
        insert(
            &mut files,
            "ingredients.yaml".into(),
            serde_yaml::to_string(&Registry {
                ingredients,
                aliases,
            })?
            .into_bytes(),
            bounded,
        )?;
        for recipe in &recipes {
            if !recipe.id.starts_with("rcp_")
                || !recipe
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || recipe.id.len() < 12
            {
                return Err(invalid("invalid recipe id"));
            }
            let stem = format!("{}--{}", slug(&recipe.title), &recipe.id[..12]);
            let image = if let Some(reference) = &recipe.image_ref {
                // Published draft covers retain their dimg_ key. The private
                // guard below, not the prefix alone, determines visibility.
                if !(reference.starts_with("img_") || reference.starts_with("dimg_"))
                    || !reference
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                {
                    return Err(invalid("invalid public image ref"));
                }
                let private = diesel::sql_query(
                    "SELECT 1 AS value FROM private_image_refs WHERE image_ref=?",
                )
                .bind::<Text, _>(reference)
                .get_result::<ImageReference>(conn)
                .optional()?;
                if private.is_some() {
                    return Err(invalid("current recipe references a private image"));
                }
                let path = format!("images/{stem}.jpg");
                insert(&mut files, path.clone(), images.get(reference)?, bounded)?;
                Some(if recipe.deleted == 0 {
                    format!("../{path}")
                } else {
                    format!("../../{path}")
                })
            } else {
                None
            };
            let provenance: Vec<Provenance> = diesel::sql_query(
                "SELECT ordinal,normalized_wording,ingredient_id FROM ingredient_resolution_provenance \
                 WHERE revision_id=? ORDER BY ordinal",
            )
            .bind::<Text, _>(&recipe.revision_id)
            .load(conn)?;
            let words = ingredient_names(&recipe.body);
            if provenance.len() != words.len() {
                return Err(invalid("missing ingredient resolution provenance"));
            }
            let mut links = Vec::new();
            for (ordinal, (word, saved)) in words.into_iter().zip(provenance).enumerate() {
                let normalized = normalize(&word);
                if saved.ordinal != ordinal as i64 || normalized != saved.normalized_wording {
                    return Err(invalid("invalid ingredient resolution provenance"));
                }
                if current.get(&normalized) != Some(&saved.ingredient_id) {
                    links.push(Link {
                        ordinal,
                        wording: word,
                        ingredient: saved.ingredient_id,
                    });
                }
            }
            let added_at = if include_added {
                Some(crate::book_archive::publication_time(&recipe.added_at)?)
            } else {
                None
            };
            let front = FrontMatter {
                id: &recipe.id,
                title: &recipe.title,
                description: &recipe.description,
                servings: recipe.servings,
                tags: serde_json::from_str(&recipe.tags)?,
                defining_ingredients: recipe.defining_ingredients.as_deref().map(serde_json::from_str).transpose()?,
                source_url: &recipe.source_url,
                references: decode_references(&recipe.reference_json)?,
                notes: &recipe.notes,
                image,
                image_ref: &recipe.image_ref,
                added_at: added_at.as_deref(),
                updated_at: &recipe.updated_at,
                author: &recipe.author,
                ingredient_links: links,
            };
            let yaml = serde_yaml::to_string(&front)?;
            let contents = format!("---\n{}---\n{}", yaml, recipe.body);
            let directory = if recipe.deleted == 0 {
                "recipes"
            } else {
                "recipes/deleted"
            };
            insert(
                &mut files,
                format!("{directory}/{stem}.cook"),
                contents.into_bytes(),
                bounded,
            )?;
        }
        Ok(Snapshot {
            files,
            recipes: recipes.len(),
            ingredients: ingredient_count,
        })
    })
}
