// @generated automatically by Diesel CLI.

diesel::table! {
    api_tokens (token_hash) {
        token_hash -> Text,
        label -> Text,
        id -> Nullable<Text>,
        created_at -> Nullable<Text>,
        last_used_at -> Nullable<Text>,
        revoked -> Integer,
    }
}

diesel::table! {
    app_metadata (key) {
        key -> Text,
        value -> Text,
    }
}

diesel::table! {
    draft_cover_candidates (image_ref) {
        image_ref -> Text,
        draft_id -> Text,
        owner_token_id -> Text,
        created_at -> Text,
    }
}

diesel::table! {
    ingredient_aliases (normalized_alias) {
        normalized_alias -> Text,
        alias -> Text,
        ingredient_id -> Text,
    }
}

diesel::table! {
    ingredient_categories (ingredient_id, category) {
        ingredient_id -> Text,
        category -> Text,
    }
}

diesel::table! {
    ingredient_history (id) {
        id -> Integer,
        ingredient_id -> Text,
        action -> Text,
        name -> Text,
        details -> Text,
        created_at -> Text,
        author_label -> Text,
    }
}

diesel::table! {
    ingredient_occurrences (revision_id, ordinal) {
        revision_id -> Text,
        ordinal -> BigInt,
        wording -> Text,
        normalized_wording -> Text,
        ingredient_id -> Text,
    }
}

diesel::table! {
    ingredient_resolution_provenance (revision_id, ordinal) {
        revision_id -> Text,
        ordinal -> BigInt,
        normalized_wording -> Text,
        ingredient_id -> Text,
    }
}

diesel::table! {
    ingredients (id) {
        id -> Text,
        name -> Text,
        normalized_name -> Text,
        redirect_to -> Nullable<Text>,
        deleted -> Integer,
        countable -> Integer,
    }
}

diesel::table! {
    private_image_refs (image_ref) {
        image_ref -> Text,
    }
}

diesel::table! {
    recipe_drafts (id) {
        id -> Text,
        owner_token_id -> Text,
        revision -> BigInt,
        base_recipe_id -> Nullable<Text>,
        base_revision_id -> Nullable<Text>,
        document -> Text,
        created_at -> Text,
        updated_at -> Text,
    }
}

diesel::table! {
    recipe_revisions (id) {
        id -> Text,
        recipe_id -> Text,
        created_at -> Text,
        author_label -> Text,
        title -> Text,
        description -> Text,
        servings -> BigInt,
        tags -> Text,
        source_url -> Nullable<Text>,
        notes -> Nullable<Text>,
        body -> Text,
        deleted -> Integer,
        image_ref -> Nullable<Text>,
        reference_json -> Text,
        defining_ingredients -> Nullable<Text>,
        cuisine -> Nullable<Text>,
    }
}

diesel::table! {
    recipes (id) {
        id -> Text,
        current_revision_id -> Text,
        deleted -> Integer,
        added_at -> Nullable<Text>,
        slug -> Nullable<Text>,
    }
}

diesel::joinable!(draft_cover_candidates -> recipe_drafts (draft_id));
diesel::joinable!(ingredient_aliases -> ingredients (ingredient_id));
diesel::joinable!(ingredient_categories -> ingredients (ingredient_id));
diesel::joinable!(ingredient_occurrences -> ingredients (ingredient_id));
diesel::joinable!(ingredient_occurrences -> recipe_revisions (revision_id));
diesel::joinable!(ingredient_resolution_provenance -> ingredients (ingredient_id));
diesel::joinable!(ingredient_resolution_provenance -> recipe_revisions (revision_id));
diesel::joinable!(recipe_revisions -> recipes (recipe_id));

diesel::allow_tables_to_appear_in_same_query!(
    api_tokens,
    app_metadata,
    draft_cover_candidates,
    ingredient_aliases,
    ingredient_categories,
    ingredient_history,
    ingredient_occurrences,
    ingredient_resolution_provenance,
    ingredients,
    private_image_refs,
    recipe_drafts,
    recipe_revisions,
    recipes,
);
