//! Versioned readable-book tree management.
use crate::book_snapshot::Snapshot;
use crate::{database, ingredient_names, normalize, storage::FileImageStorage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs, io,
    io::Write,
    path::{Component, Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

// Changing this requires updating and separately installing the host helper.
// See docs/release-automation-recovery.md#maintainer-manifest-format-changes.
const CURRENT_FORMAT_VERSION: u32 = 3;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub app_version: String,
    pub exported_at: String,
    pub recipes: usize,
    pub ingredients: usize,
    pub files: BTreeMap<String, String>,
}

fn invalid(message: &str) -> Box<dyn Error + Send + Sync> {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

pub(crate) fn publication_time(value: &str) -> Result<String> {
    if let Some((_, fraction)) = value.split_once('.') {
        if fraction.bytes().take_while(u8::is_ascii_digit).count() > 9 {
            return Err(invalid(
                "recipe publication timestamp exceeds nanosecond precision",
            ));
        }
    }
    let time = chrono::DateTime::parse_from_rfc3339(value)
        .map_err(|_| invalid("invalid recipe publication timestamp"))?;
    let normalized = time
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    if normalized.len() != 30 || !normalized.as_bytes()[..4].iter().all(u8::is_ascii_digit) {
        return Err(invalid(
            "recipe publication timestamp outside supported years",
        ));
    }
    Ok(normalized)
}

// When normalizing the timestamp, require all other YAML values and the body
// to round-trip unchanged; unrelated files must remain byte-identical.
fn same_after_date_normalization(path: &str, original: &[u8], rebuilt: &[u8]) -> bool {
    if original == rebuilt {
        return true;
    }
    if !path.starts_with("recipes/") {
        return false;
    }
    let parse = |bytes: &[u8]| -> Option<(serde_yaml::Value, String)> {
        let text = std::str::from_utf8(bytes).ok()?;
        let (front, body) = text.strip_prefix("---\n")?.split_once("\n---\n")?;
        Some((serde_yaml::from_str(front).ok()?, body.to_owned()))
    };
    let (Some((mut original_front, original_body)), Some((rebuilt_front, rebuilt_body))) =
        (parse(original), parse(rebuilt))
    else {
        return false;
    };
    let Some(added) = rebuilt_front.get("added_at") else {
        return false;
    };
    original_front["added_at"] = added.clone();
    original_front == rebuilt_front && original_body == rebuilt_body
}

fn checksum(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn managed(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    let valid_file = |s: &str, ext: &str| {
        s.ends_with(ext)
            && s.contains("--rcp_")
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    };
    match parts.as_slice() {
        ["ingredients.yaml"] => true,
        ["recipes", file] | ["recipes", "deleted", file] => valid_file(file, ".cook"),
        ["images", file] => valid_file(file, ".jpg"),
        _ => false,
    }
}

/// Refuse symlinks and special files in every existing component. Missing
/// suffixes are permitted; callers must still check expected file types.
pub fn safe_path(path: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => return Err(invalid("parent path components are not allowed")),
            Component::CurDir => continue,
            _ => current.push(component.as_os_str()),
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(invalid("symlink in path")),
            Ok(meta) if !meta.is_dir() && !meta.is_file() => {
                return Err(invalid("special file in path"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Read-only storage adapter which rejects symlinks in referenced objects.
pub struct ExportImages(pub PathBuf);

impl crate::storage::ImageStorage for ExportImages {
    fn get(&self, key: &str) -> io::Result<Vec<u8>> {
        if !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid image key",
            ));
        }
        let path = self.0.join(key);
        safe_path(&path).map_err(io::Error::other)?;
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "image is not a regular file",
            ));
        }
        fs::read(path)
    }
    fn put(&self, _: &str, _: &[u8]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }
    fn exists(&self, _: &str) -> io::Result<bool> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }
    fn delete(&self, _: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }
}

/// Load and verify a manifest and every managed file before any caller writes.
pub fn read_tree(root: &Path) -> Result<(Manifest, BTreeMap<String, Vec<u8>>)> {
    safe_path(root)?;
    let manifest_path = root.join("manifest.json");
    safe_path(&manifest_path)?;
    let manifest: Manifest = serde_json::from_slice(&fs::read(manifest_path)?)?;
    if !matches!(manifest.format_version, 1..=3) {
        return Err(invalid("unsupported export format version"));
    }
    let mut files = BTreeMap::new();
    for (path, hash) in &manifest.files {
        if !managed(path) {
            return Err(invalid("unsafe managed path"));
        }
        let full = root.join(path);
        safe_path(&full)?;
        let bytes = fs::read(full)?;
        if checksum(&bytes) != *hash {
            return Err(invalid("export checksum mismatch"));
        }
        files.insert(path.clone(), bytes);
    }
    if !files.contains_key("ingredients.yaml") {
        return Err(invalid("missing ingredients registry"));
    }
    Ok((manifest, files))
}

/// Update only paths named by the previous manifest or the new snapshot.
/// Existing unowned files are never overwritten or removed.
pub fn write_tree(root: &Path, snapshot: Snapshot) -> Result<()> {
    write_tree_with_hook(root, snapshot, || Ok(()))
}

// The hook runs after each filesystem mutation, allowing fault injection at
// the exact boundary that needs rollback without exposing a runtime switch.
fn write_tree_with_hook(
    root: &Path,
    snapshot: Snapshot,
    mut after_mutation: impl FnMut() -> io::Result<()>,
) -> Result<()> {
    safe_path(root)?;
    if root.exists() && !root.is_dir() {
        return Err(invalid("export destination is not a directory"));
    }
    let manifest_path = root.join("manifest.json");
    safe_path(&manifest_path)?;
    let old_files = if manifest_path.exists() {
        read_tree(root)?.1
    } else {
        BTreeMap::new()
    };
    let old: BTreeSet<String> = old_files.keys().cloned().collect();
    for path in snapshot.files.keys() {
        if !managed(path) {
            return Err(invalid("unsafe managed path"));
        }
        let full = root.join(path);
        safe_path(&full)?;
        if full.exists() && !old.contains(path) {
            return Err(invalid("export would overwrite an unrelated file"));
        }
    }
    let manifest = Manifest {
        format_version: CURRENT_FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").into(),
        exported_at: chrono::Utc::now().to_rfc3339(),
        recipes: snapshot.recipes,
        ingredients: snapshot.ingredients,
        files: snapshot
            .files
            .iter()
            .map(|(path, bytes)| (path.clone(), checksum(bytes)))
            .collect(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    // Stage all bytes before mutating the destination. The parent must already
    // exist; this keeps failed validation from creating arbitrary directories.
    let parent = root
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    safe_path(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let new = stage.path().join("new");
    let before = stage.path().join("before");
    for (path, bytes) in &snapshot.files {
        let target = new.join(path);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(target, bytes)?;
    }
    fs::write(new.join("manifest.json"), manifest_bytes)?;
    for (path, bytes) in &old_files {
        let target = before.join(path);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(target, bytes)?;
    }
    if manifest_path.exists() {
        fs::create_dir_all(&before)?;
        fs::copy(&manifest_path, before.join("manifest.json"))?;
    }
    // Keep an explicit plan for manual recovery if the filesystem also refuses
    // rollback (for example because permissions changed during publication).
    fs::write(
        stage.path().join("plan.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "old_paths": old,
            "new_paths": snapshot.files.keys().collect::<Vec<_>>(),
        }))?,
    )?;
    fs::create_dir_all(root)?;
    let mut changed = Vec::new();
    let publication = (|| -> Result<()> {
        for path in snapshot.files.keys() {
            let dest = root.join(path);
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::rename(new.join(path), dest)?;
            changed.push(path.clone());
            after_mutation()?;
        }
        for path in &old {
            if !snapshot.files.contains_key(path) {
                fs::remove_file(root.join(path))?;
                changed.push(path.clone());
                after_mutation()?;
            }
        }
        fs::rename(new.join("manifest.json"), manifest_path)?;
        Ok(())
    })();
    if let Err(error) = publication {
        let mut rollback_errors = Vec::new();
        for path in changed.iter().rev() {
            let dest = root.join(path);
            let result = if old.contains(path) {
                fs::rename(before.join(path), dest)
            } else {
                fs::remove_file(dest)
            };
            if let Err(failure) = result {
                rollback_errors.push(format!("{path}: {failure}"));
            }
        }
        if !rollback_errors.is_empty() {
            let saved = stage.keep();
            return Err(io::Error::other(format!(
                "export failed: {error}; rollback incomplete: {}; recovery data retained at {}",
                rollback_errors.join(", "),
                saved.display()
            ))
            .into());
        }
        return Err(error);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    ingredients: Vec<Ingredient>,
    aliases: Vec<Alias>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ingredient {
    id: String,
    name: String,
    normalized_name: String,
    redirect_to: Option<String>,
    deleted: i64,
    // Backups written before the flag existed omit it.
    #[serde(default)]
    countable: i64,
    // Backups written before categories existed omit them.
    #[serde(default)]
    categories: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Alias {
    normalized_alias: String,
    alias: String,
    ingredient_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    ordinal: usize,
    wording: String,
    ingredient: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipe {
    id: String,
    title: String,
    description: String,
    servings: i64,
    tags: Vec<String>,
    #[serde(default)]
    defining_ingredients: Option<Vec<crate::DefiningIngredient>>,
    #[serde(default)]
    cuisine: Option<crate::cuisine::Cuisine>,
    source_url: Option<String>,
    #[serde(default)]
    references: Vec<crate::RecipeReference>,
    notes: Option<String>,
    image: Option<String>,
    image_ref: Option<String>,
    #[serde(default)]
    added_at: Option<String>,
    updated_at: String,
    author: String,
    ingredient_links: Vec<Link>,
}

fn target_parent(path: &Path) -> Result<&Path> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    safe_path(path)?;
    if !parent.is_dir() || path.file_name().is_none() {
        return Err(invalid("target parent must exist"));
    }
    Ok(parent)
}

/// Restore into offline, fresh targets. All source validation and rebuilding is
/// completed in temporary directories before creating either target.
pub async fn import_tree(src: &Path, db: &Path, content: &Path) -> Result<()> {
    let (manifest, files) = read_tree(src)?;
    let db_parent = target_parent(db)?;
    let content_parent = target_parent(content)?;
    if db.exists() {
        return Err(invalid("import requires an absent database target"));
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = db.as_os_str().to_os_string();
        name.push(suffix);
        let sidecar = PathBuf::from(name);
        safe_path(&sidecar)?;
        if sidecar.exists() {
            return Err(invalid("import target has an existing SQLite sidecar"));
        }
    }
    let content_existed = content.exists();
    if content_existed && (!content.is_dir() || fs::read_dir(content)?.next().is_some()) {
        return Err(invalid("import requires an empty content directory"));
    }
    let db_abs = db_parent.canonicalize()?.join(db.file_name().unwrap());
    let content_abs = content_parent
        .canonicalize()?
        .join(content.file_name().unwrap());
    let source_abs = src.canonicalize()?;
    if db_abs == content_abs
        || db_abs.starts_with(&content_abs)
        || content_abs.starts_with(&db_abs)
        || source_abs.starts_with(&content_abs)
        || content_abs.starts_with(&source_abs)
        || db_abs.starts_with(&source_abs)
    {
        return Err(invalid("import targets overlap each other or the export"));
    }
    let registry: Registry = serde_yaml::from_slice(&files["ingredients.yaml"])?;
    if registry.ingredients.len() != manifest.ingredients {
        return Err(invalid("ingredient count mismatch"));
    }
    if registry.ingredients.iter().any(|ingredient| {
        ingredient
            .categories
            .iter()
            .any(|key| crate::ingredient_categories::find(key).is_none())
    }) {
        return Err(invalid("unknown ingredient category"));
    }
    let db_stage = tempfile::tempdir_in(db_parent)?;
    let content_stage = tempfile::tempdir_in(content_parent)?;
    let staged_db = db_stage.path().join("book.sqlite");
    let pool = database::connect(&staged_db).await?;
    database::migrate(&pool).await?;
    let mut image_refs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut entries = Vec::new();
    let mut count = 0;
    for (path, bytes) in &files {
        if !path.starts_with("recipes/") {
            continue;
        }
        count += 1;
        let text = std::str::from_utf8(bytes)?;
        let (front, body) = text
            .strip_prefix("---\n")
            .ok_or_else(|| invalid("missing recipe front matter"))?
            .split_once("\n---\n")
            .ok_or_else(|| invalid("invalid recipe front matter"))?;
        let mut recipe: Recipe = serde_yaml::from_str(front)?;
        let added = if manifest.format_version >= 3 {
            recipe
                .added_at
                .as_deref()
                .ok_or_else(|| invalid("missing recipe added_at"))?
        } else {
            &recipe.updated_at
        };
        recipe.added_at = Some(publication_time(added)?);
        let deleted = path.starts_with("recipes/deleted/");
        match (&recipe.image, &recipe.image_ref) {
            (None, None) => {}
            (Some(image), Some(reference)) => {
                if !(reference.starts_with("img_") || reference.starts_with("dimg_"))
                    || !reference
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    return Err(invalid("invalid image ref"));
                }
                let prefix = if deleted { "../../" } else { "../" };
                let image_path = image
                    .strip_prefix(prefix)
                    .ok_or_else(|| invalid("invalid image path"))?;
                if !managed(image_path) || !image_path.starts_with("images/") {
                    return Err(invalid("invalid image path"));
                }
                let image_bytes = files
                    .get(image_path)
                    .ok_or_else(|| invalid("missing image"))?;
                if let Some(previous) = image_refs.insert(reference.clone(), image_bytes.clone()) {
                    if previous != *image_bytes {
                        return Err(invalid("image ref has conflicting bytes"));
                    }
                }
            }
            _ => return Err(invalid("image and image_ref must occur together")),
        }
        let revision = format!("rev_{}", uuid::Uuid::new_v4().simple());
        crate::validate_defining_ingredients(recipe.defining_ingredients.as_deref(), body)
            .map_err(|_| invalid("invalid defining ingredients"))?;
        let words = ingredient_names(body);
        for link in &recipe.ingredient_links {
            if words.get(link.ordinal) != Some(&link.wording) {
                return Err(invalid("ingredient link does not match body"));
            }
        }
        entries.push((recipe, revision, deleted, body.to_owned()));
    }
    if count != manifest.recipes {
        return Err(invalid("recipe count mismatch"));
    }
    database::diesel_call(&pool, move |conn| {
        use crate::schema::{
            ingredient_aliases, ingredient_categories, ingredient_resolution_provenance,
            ingredients, recipe_revisions, recipes,
        };
        use diesel::prelude::*;
        conn.immediate_transaction(|conn| {
            for ingredient in &registry.ingredients {
                let deleted = i32::try_from(ingredient.deleted).map_err(crate::internal_error)?;
                let countable = i32::from(ingredient.countable != 0);
                diesel::insert_into(ingredients::table)
                    .values((
                        ingredients::id.eq(&ingredient.id),
                        ingredients::name.eq(&ingredient.name),
                        ingredients::normalized_name.eq(&ingredient.normalized_name),
                        ingredients::deleted.eq(deleted),
                        ingredients::countable.eq(countable),
                    ))
                    .execute(conn)?;
            }
            for ingredient in &registry.ingredients {
                if let Some(redirect) = &ingredient.redirect_to {
                    diesel::update(ingredients::table.filter(ingredients::id.eq(&ingredient.id)))
                        .set(ingredients::redirect_to.eq(redirect))
                        .execute(conn)?;
                }
            }
            for ingredient in &registry.ingredients {
                for category in &ingredient.categories {
                    diesel::insert_into(ingredient_categories::table)
                        .values((
                            ingredient_categories::ingredient_id.eq(&ingredient.id),
                            ingredient_categories::category.eq(category),
                        ))
                        .execute(conn)?;
                }
            }
            for alias in &registry.aliases {
                diesel::insert_into(ingredient_aliases::table)
                    .values((
                        ingredient_aliases::normalized_alias.eq(&alias.normalized_alias),
                        ingredient_aliases::alias.eq(&alias.alias),
                        ingredient_aliases::ingredient_id.eq(&alias.ingredient_id),
                    ))
                    .execute(conn)?;
            }
            for (recipe, revision, deleted, body) in &entries {
                let deleted = i32::from(*deleted);
                diesel::insert_into(recipes::table)
                    .values((
                        recipes::id.eq(&recipe.id),
                        recipes::current_revision_id.eq(revision),
                        recipes::deleted.eq(deleted),
                        recipes::added_at.eq(&recipe.added_at),
                    ))
                    .execute(conn)?;
                let tags = serde_json::to_string(&recipe.tags).map_err(crate::internal_error)?;
                let defining = recipe
                    .defining_ingredients
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(crate::internal_error)?;
                let cuisine = crate::cuisine::encode(recipe.cuisine.as_ref())?;
                let references =
                    serde_json::to_string(&recipe.references).map_err(crate::internal_error)?;
                diesel::insert_into(recipe_revisions::table)
                    .values((
                        recipe_revisions::id.eq(revision),
                        recipe_revisions::recipe_id.eq(&recipe.id),
                        recipe_revisions::created_at.eq(&recipe.updated_at),
                        recipe_revisions::author_label.eq(&recipe.author),
                        recipe_revisions::title.eq(&recipe.title),
                        recipe_revisions::description.eq(&recipe.description),
                        recipe_revisions::servings.eq(recipe.servings),
                        recipe_revisions::tags.eq(tags),
                        recipe_revisions::defining_ingredients.eq(defining),
                        recipe_revisions::cuisine.eq(cuisine),
                        recipe_revisions::source_url.eq(&recipe.source_url),
                        recipe_revisions::reference_json.eq(references),
                        recipe_revisions::notes.eq(&recipe.notes),
                        recipe_revisions::body.eq(body),
                        recipe_revisions::deleted.eq(deleted),
                        recipe_revisions::image_ref.eq(&recipe.image_ref),
                    ))
                    .execute(conn)?;
                for link in &recipe.ingredient_links {
                    diesel::insert_into(ingredient_resolution_provenance::table)
                        .values((
                            ingredient_resolution_provenance::revision_id.eq(revision),
                            ingredient_resolution_provenance::ordinal.eq(link.ordinal as i64),
                            ingredient_resolution_provenance::normalized_wording
                                .eq(normalize(&link.wording)),
                            ingredient_resolution_provenance::ingredient_id.eq(&link.ingredient),
                        ))
                        .execute(conn)?;
                }
            }
            Ok(())
        })
    })
    .await
    .map_err(|error| invalid(&error.message))?;
    for (reference, bytes) in &image_refs {
        fs::write(content_stage.path().join(reference), bytes)?;
    }
    crate::rebuild_derived(&pool).await?;
    // The readable book does not carry slugs; derive them from the titles.
    database::backfill_slugs(&pool).await?;
    // SQLite maintenance pragmas have no Diesel equivalent; keep them on the
    // pool that owns the import transaction and connection.
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&pool)
        .await?;
    if integrity != "ok" {
        return Err(invalid("SQLite integrity check failed"));
    }
    let rebuilt = crate::book_snapshot::capture_for_format(
        &pool,
        std::sync::Arc::new(FileImageStorage::new(content_stage.path())),
        manifest.format_version >= 3,
    )
    .await?;
    if rebuilt.files.len() != files.len()
        || files.iter().any(|(path, original)| {
            rebuilt.files.get(path).is_none_or(|actual| {
                if manifest.format_version >= 3 {
                    !same_after_date_normalization(path, original, actual)
                } else {
                    original != actual
                }
            })
        })
    {
        return Err(invalid("export does not round-trip faithfully"));
    }
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&pool)
        .await?;
    pool.close().await;
    // Two paths cannot be published atomically. Publish the content directory
    // first and the database last; callers must keep the app stopped.
    if !content_existed {
        fs::create_dir(content)?;
    } else if fs::read_dir(content)?.next().is_some() {
        return Err(invalid("content directory is no longer empty"));
    }
    let mut installed = Vec::new();
    let result = (|| -> Result<()> {
        for (reference, bytes) in &image_refs {
            let path = content.join(reference);
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            installed.push(path);
            file.write_all(bytes)?;
        }
        fs::hard_link(&staged_db, db)?;
        Ok(())
    })();
    if result.is_err() {
        for path in installed {
            let _ = fs::remove_file(path);
        }
        if !content_existed {
            let _ = fs::remove_dir(content);
        }
    }
    result
}

#[cfg(test)]
mod publication_tests {
    use super::*;

    fn snapshot(name: &str, ingredient: &[u8]) -> Snapshot {
        Snapshot {
            files: BTreeMap::from([
                ("ingredients.yaml".into(), ingredient.to_vec()),
                (
                    format!("recipes/{name}--rcp_12345678.cook"),
                    b"body".to_vec(),
                ),
            ]),
            recipes: 1,
            ingredients: 0,
        }
    }

    #[test]
    fn mid_publication_errors_restore_previous_tree_and_allow_retry() {
        for fail_after in 1..=3 {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("book");
            write_tree(&root, snapshot("old", b"old")).unwrap();
            fs::create_dir(root.join(".git")).unwrap();
            fs::write(root.join(".git/config"), b"git").unwrap();
            fs::write(root.join("unrelated"), b"keep").unwrap();
            let original_manifest = fs::read(root.join("manifest.json")).unwrap();
            let original = read_tree(&root).unwrap().1;
            let mut mutations = 0;
            let result = write_tree_with_hook(&root, snapshot("new", b"new"), || {
                mutations += 1;
                if mutations == fail_after {
                    Err(io::Error::other("injected publication failure"))
                } else {
                    Ok(())
                }
            });
            assert!(result.is_err());
            assert_eq!(
                fs::read(root.join("manifest.json")).unwrap(),
                original_manifest
            );
            assert_eq!(read_tree(&root).unwrap().1, original);
            assert!(!root.join("recipes/new--rcp_12345678.cook").exists());
            assert_eq!(fs::read(root.join(".git/config")).unwrap(), b"git");
            assert_eq!(fs::read(root.join("unrelated")).unwrap(), b"keep");
            write_tree(&root, snapshot("new", b"new")).unwrap();
            assert!(read_tree(&root).is_ok());
        }
    }

    #[test]
    fn failed_first_export_leaves_no_unowned_partial_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("book");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("unrelated"), b"keep").unwrap();
        let result = write_tree_with_hook(&root, snapshot("new", b"new"), || {
            Err(io::Error::other("injected publication failure"))
        });
        assert!(result.is_err());
        assert!(!root.join("manifest.json").exists());
        assert!(!root.join("ingredients.yaml").exists());
        assert_eq!(fs::read(root.join("unrelated")).unwrap(), b"keep");
        write_tree(&root, snapshot("new", b"new")).unwrap();
        assert!(read_tree(&root).is_ok());
    }

    #[test]
    fn failed_rollback_retains_old_bytes_and_recovery_plan() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("book");
        write_tree(&root, snapshot("old", b"old")).unwrap();
        let result = write_tree_with_hook(&root, snapshot("new", b"new"), || {
            let path = root.join("ingredients.yaml");
            fs::remove_file(&path)?;
            fs::create_dir(&path)?;
            fs::write(path.join("block"), b"block")?;
            Err(io::Error::other("injected failure"))
        });
        let error = result.unwrap_err().to_string();
        assert!(error.contains("rollback incomplete"), "{error}");
        let retained = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path != &root)
            .unwrap();
        assert_eq!(
            fs::read(retained.join("before/ingredients.yaml")).unwrap(),
            b"old"
        );
        assert!(retained.join("before/manifest.json").is_file());
        assert!(retained.join("plan.json").is_file());
        assert!(error.contains(retained.to_str().unwrap()));
    }
}
