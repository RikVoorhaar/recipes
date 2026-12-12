pub(crate) struct Migration {
    pub(crate) version: i64,
    pub(crate) description: &'static str,
    pub(crate) sql: &'static str,
}

macro_rules! migration {
    ($version:literal, $description:literal, $file:literal) => {
        Migration {
            version: $version,
            description: $description,
            sql: include_str!(concat!("../../recipe-app/migrations/", $file)),
        }
    };
}

pub(crate) const MIGRATIONS: &[Migration] = &[
    migration!(1, "bootstrap", "0001_bootstrap.sql"),
    migration!(2, "recipes", "0002_recipes.sql"),
    migration!(3, "derived ingredients", "0003_derived_ingredients.sql"),
    migration!(
        4,
        "ingredient resolution provenance",
        "0004_ingredient_resolution_provenance.sql"
    ),
    migration!(5, "images", "0005_images.sql"),
    migration!(6, "drafts", "0006_drafts.sql"),
    migration!(
        7,
        "draft cover candidates",
        "0007_draft_cover_candidates.sql"
    ),
    migration!(8, "token identity", "0008_token_identity.sql"),
    migration!(9, "recipe references", "0009_recipe_references.sql"),
    migration!(10, "defining ingredients", "0010_defining_ingredients.sql"),
    migration!(11, "recipe added at", "0011_recipe_added_at.sql"),
    migration!(12, "draft cover identity", "0012_draft_cover_identity.sql"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_includes_every_sqlx_migration_in_order() {
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../recipe-app/migrations");
        let mut files: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
            .collect();
        files.sort();
        assert_eq!(files.len(), MIGRATIONS.len());
        for (path, migration) in files.iter().zip(MIGRATIONS) {
            let stem = path.file_stem().unwrap().to_str().unwrap();
            let (version, name) = stem.split_once('_').unwrap();
            assert_eq!(version.parse::<i64>().unwrap(), migration.version);
            assert_eq!(name.replace('_', " "), migration.description);
            assert_eq!(std::fs::read_to_string(path).unwrap(), migration.sql);
        }
    }
}
