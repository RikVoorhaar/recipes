use serde::Deserialize;
use sha2::{Digest, Sha256, Sha384};
use worker::*;

// Each request gets an isolated throwaway object. Never deploy this harness.
#[event(fetch)]
async fn fetch(request: Request, env: Env, _: Context) -> Result<Response> {
    let namespace = env.durable_object("BOOK")?;
    namespace
        .unique_id()?
        .get_stub()?
        .fetch_with_request(request)
        .await
}

#[durable_object]
pub struct Book {
    state: State,
}

#[derive(Deserialize)]
struct Count {
    count: i64,
}

#[derive(Deserialize)]
struct ImageCounts {
    candidates: i64,
    private_refs: i64,
}

impl DurableObject for Book {
    fn new(state: State, _: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, request: Request) -> Result<Response> {
        let storage = self.state.storage();
        let sql = storage.sql();
        let path = request.path();
        if path == "/upgrade" || path == "/rollback" || path == "/gap" {
            sql.exec("CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)", None)?;
            let previous = [
                (
                    "bootstrap",
                    include_str!("../../../recipe-app/migrations/0001_bootstrap.sql"),
                ),
                (
                    "recipes",
                    include_str!("../../../recipe-app/migrations/0002_recipes.sql"),
                ),
                (
                    "derived ingredients",
                    include_str!("../../../recipe-app/migrations/0003_derived_ingredients.sql"),
                ),
                (
                    "ingredient resolution provenance",
                    include_str!(
                        "../../../recipe-app/migrations/0004_ingredient_resolution_provenance.sql"
                    ),
                ),
                (
                    "images",
                    include_str!("../../../recipe-app/migrations/0005_images.sql"),
                ),
                (
                    "drafts",
                    include_str!("../../../recipe-app/migrations/0006_drafts.sql"),
                ),
                (
                    "draft cover candidates",
                    include_str!("../../../recipe-app/migrations/0007_draft_cover_candidates.sql"),
                ),
            ];
            for (index, (description, script)) in previous.iter().enumerate() {
                sql.exec(script, None)?;
                sql.exec(
                    "INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(?,?,1,?,0)",
                    vec![(index as i64 + 1).into(), (*description).into(), Sha384::digest(script.as_bytes()).to_vec().into()],
                )?;
            }
            sql.exec("INSERT INTO api_tokens(token_hash,label) VALUES('hash','owner');
                INSERT INTO recipe_drafts(id,owner_token_hash,revision,document,created_at,updated_at)
                  VALUES('draft','hash',1,'{}','2026','2026'),('orphan','lost',1,'{}','2026','2026');
                INSERT INTO draft_cover_candidates(image_ref,draft_id,owner_token_hash,draft_revision,created_at)
                  VALUES('dimg_owner','draft','hash',1,'2026'),('dimg_orphan','orphan','lost',1,'2026');", None)?;
            if path == "/gap" {
                let later = [
                    (
                        8,
                        "token identity",
                        include_str!("../../../recipe-app/migrations/0008_token_identity.sql"),
                    ),
                    (
                        9,
                        "recipe references",
                        include_str!("../../../recipe-app/migrations/0009_recipe_references.sql"),
                    ),
                    (
                        10,
                        "defining ingredients",
                        include_str!(
                            "../../../recipe-app/migrations/0010_defining_ingredients.sql"
                        ),
                    ),
                    (
                        12,
                        "draft cover identity",
                        include_str!(
                            "../../../recipe-app/migrations/0012_draft_cover_identity.sql"
                        ),
                    ),
                ];
                for (version, description, script) in later {
                    sql.exec(script, None)?;
                    sql.exec(
                        "INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(?,?,1,?,0)",
                        vec![version.into(), description.into(), Sha384::digest(script.as_bytes()).to_vec().into()],
                    )?;
                }
            }
        }
        if path == "/rollback" {
            sql.exec("CREATE INDEX api_tokens_id ON api_tokens(label)", None)?;
            if recipe_persistence::durable::migrate(&storage).await.is_ok() {
                return Err(Error::RustError("broken migration was accepted".into()));
            }
            let rows: Vec<Count> = sql
                .exec("SELECT count(*) AS count FROM _sqlx_migrations", None)?
                .to_array()?;
            if rows[0].count != 7 || sql.exec("SELECT id FROM api_tokens", None).is_ok() {
                return Err(Error::RustError(
                    "failed migration did not roll back".into(),
                ));
            }
            let rows: Vec<Count> = sql
                .exec("SELECT count(*) AS count FROM recipe_drafts WHERE id='draft' AND owner_token_hash='hash'", None)?
                .to_array()?;
            if rows[0].count != 1 {
                return Err(Error::RustError("rollback changed the draft".into()));
            }
            return Response::ok("rollback contract passed");
        }
        recipe_persistence::durable::migrate(&storage).await?;
        recipe_persistence::durable::migrate(&storage).await?;
        let rows: Vec<Count> = sql
            .exec("SELECT count(*) AS count FROM _sqlx_migrations", None)?
            .to_array()?;
        if rows[0].count != 12 {
            return Err(Error::RustError("wrong migration count".into()));
        }
        if path == "/upgrade" || path == "/gap" {
            let rows: Vec<Count> = sql.exec("SELECT count(*) AS count FROM recipe_drafts d JOIN api_tokens t ON d.owner_token_id=t.id WHERE d.id='draft' AND t.token_hash='hash' AND d.document='{}'", None)?.to_array()?;
            if rows[0].count != 1 {
                return Err(Error::RustError("draft ownership was not preserved".into()));
            }
            let rows: Vec<Count> = sql.exec("SELECT count(*) AS count FROM recipe_drafts d JOIN api_tokens t ON d.owner_token_id=t.id JOIN draft_cover_candidates c ON c.draft_id=d.id AND c.owner_token_id=t.id WHERE d.id='orphan' AND t.token_hash='lost' AND t.revoked=1 AND c.image_ref='dimg_orphan'", None)?.to_array()?;
            if rows[0].count != 1 {
                return Err(Error::RustError(
                    "orphaned draft or cover was not preserved".into(),
                ));
            }
            let rows: Vec<Count> = sql.exec("SELECT count(*) AS count FROM draft_cover_candidates c JOIN api_tokens t ON c.owner_token_id=t.id WHERE c.image_ref='dimg_owner' AND t.token_hash='hash'", None)?.to_array()?;
            if rows[0].count != 1 {
                return Err(Error::RustError("cover ownership was not preserved".into()));
            }
        }
        if path == "/invalid" {
            sql.exec(
                "UPDATE _sqlx_migrations SET checksum=x'00' WHERE version=1",
                None,
            )?;
            if recipe_persistence::durable::migrate(&storage).await.is_ok() {
                return Err(Error::RustError("invalid checksum was accepted".into()));
            }
        }
        if path == "/auth" {
            let hash = format!("{:x}", Sha256::digest(b"secret"));
            sql.exec("INSERT INTO api_tokens(token_hash,label,id,created_at,revoked) VALUES(?, 'owner', 'token', '2026', 0)", vec![hash.clone().into()])?;
            if recipe_persistence::tokens::authorize(&sql, "wrong", "2026-02")?.is_some() {
                return Err(Error::RustError("accepted wrong secret".into()));
            }
            let caller = recipe_persistence::tokens::authorize(&sql, "secret", "2026-02")?
                .ok_or_else(|| Error::RustError("rejected valid token".into()))?;
            if caller.label != "owner" || !recipe_persistence::tokens::is_active(&sql, &caller)? {
                return Err(Error::RustError("invalid caller identity".into()));
            }
            recipe_persistence::tokens::record_activity(&sql, &caller, "2026-01")?;
            let rows: Vec<Count> = sql.exec("SELECT count(*) AS count FROM api_tokens WHERE id='token' AND last_used_at='2026-02'", None)?.to_array()?;
            if rows[0].count != 1 {
                return Err(Error::RustError(
                    "token activity timestamp regressed".into(),
                ));
            }
            sql.exec(
                "UPDATE api_tokens SET token_hash='rotated' WHERE id='token'",
                None,
            )?;
            recipe_persistence::tokens::record_activity(&sql, &caller, "2026-03")?;
            let rows: Vec<Count> = sql.exec("SELECT count(*) AS count FROM api_tokens WHERE id='token' AND last_used_at='2026-02'", None)?.to_array()?;
            if recipe_persistence::tokens::is_active(&sql, &caller)? || rows[0].count != 1 {
                return Err(Error::RustError(
                    "rotation did not invalidate caller".into(),
                ));
            }
            sql.exec(
                "UPDATE api_tokens SET token_hash=?, revoked=1 WHERE id='token'",
                vec![hash.into()],
            )?;
            if recipe_persistence::tokens::is_active(&sql, &caller)?
                || recipe_persistence::tokens::authorize(&sql, "secret", "2026-03")?.is_some()
            {
                return Err(Error::RustError("accepted revoked token".into()));
            }
        }
        if path == "/drafts" {
            sql.exec("INSERT INTO recipe_drafts(id,owner_token_id,revision,document,created_at,updated_at) VALUES
                ('d1','owner',2,'{\"title\":\"Soup\"}','2026','2026'),
                ('d2','other',1,'{}','2026','2026');
                INSERT INTO draft_cover_candidates(image_ref,draft_id,owner_token_id,created_at) VALUES('dimg_test','d1','owner','2026');
                INSERT INTO private_image_refs(image_ref) VALUES('dimg_test')", None)?;
            let draft = recipe_persistence::drafts::get(&sql, "owner", "d1")?
                .ok_or_else(|| Error::RustError("owner cannot read draft".into()))?;
            if draft.revision != 2
                || draft.document["title"] != "Soup"
                || recipe_persistence::drafts::get(&sql, "other", "d1")?.is_some()
                || recipe_persistence::drafts::list(&sql, "owner")?.len() != 1
                || recipe_persistence::drafts::discard(&sql, "other", "d1", 2)?
                || recipe_persistence::drafts::discard(&sql, "owner", "d1", 1)?
                || !recipe_persistence::drafts::discard(&sql, "owner", "d1", 2)?
                || recipe_persistence::drafts::get(&sql, "owner", "d1")?.is_some()
            {
                return Err(Error::RustError("draft access contract failed".into()));
            }
            let rows: Vec<ImageCounts> = sql.exec("SELECT (SELECT count(*) FROM draft_cover_candidates WHERE image_ref='dimg_test') AS candidates, (SELECT count(*) FROM private_image_refs WHERE image_ref='dimg_test') AS private_refs", None)?.to_array()?;
            if rows[0].candidates != 0 || rows[0].private_refs != 1 {
                return Err(Error::RustError(
                    "discard did not preserve image privacy".into(),
                ));
            }
        }
        if path == "/save" {
            use recipe_core::drafts::DraftWrite;
            use recipe_persistence::drafts::{save, SaveError};
            use serde_json::json;
            sql.exec("INSERT INTO api_tokens(token_hash,label,id,created_at,revoked) VALUES('hash','owner','owner','2026',0),('otherhash','other','other','2026',0)", None)?;
            let request = |value| -> DraftWrite { serde_json::from_value(value).unwrap() };
            let first = save(
                &storage,
                "owner".into(),
                "d1".into(),
                request(json!({"document":{"title":"Soup","body":"@salt"}})),
                "2026-01".into(),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            if first.revision != 1 || first.document["title"] != "Soup" {
                return Err(Error::RustError("draft creation failed".into()));
            }
            let second = save(
                &storage,
                "owner".into(),
                "unused".into(),
                request(json!({"id":"d1","expected_revision":1,"document":{"title":"Stew"}})),
                "2026-02".into(),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            if second.revision != 2
                || second.document["title"] != "Stew"
                || second.document["body"] != "@salt"
            {
                return Err(Error::RustError("draft edit failed".into()));
            }
            let stale = save(
                &storage,
                "owner".into(),
                "unused".into(),
                request(json!({"id":"d1","expected_revision":1,"document":{"title":"lost"}})),
                "2026-03".into(),
            )
            .await;
            let private = save(
                &storage,
                "other".into(),
                "unused".into(),
                request(json!({"id":"d1","document":{}})),
                "2026-03".into(),
            )
            .await;
            if !matches!(stale, Err(SaveError::Conflict(_)))
                || !matches!(private, Err(SaveError::Conflict(_)))
            {
                return Err(Error::RustError("draft conflict was not enforced".into()));
            }
            let saved = recipe_persistence::drafts::get(&sql, "owner", "d1")?.unwrap();
            if saved.revision != 2 || saved.document["title"] != "Stew" {
                return Err(Error::RustError("failed save changed draft".into()));
            }
            let first_write = save(
                &storage,
                "owner".into(),
                "unused".into(),
                request(json!({"id":"d1","expected_revision":2,"document":{"title":"First"}})),
                "2026-03".into(),
            );
            let second_write = save(
                &storage,
                "owner".into(),
                "unused".into(),
                request(json!({"id":"d1","expected_revision":2,"document":{"title":"Second"}})),
                "2026-03".into(),
            );
            let (left, right) = futures_util::join!(first_write, second_write);
            if !matches!(
                (&left, &right),
                (Ok(_), Err(SaveError::Conflict(_))) | (Err(SaveError::Conflict(_)), Ok(_))
            ) {
                return Err(Error::RustError(
                    "concurrent saves did not produce one winner".into(),
                ));
            }
            sql.exec("CREATE TRIGGER fail_after_insert AFTER INSERT ON recipe_drafts WHEN NEW.id='fail' BEGIN SELECT RAISE(FAIL, 'injected failure'); END", None)?;
            let failed = save(
                &storage,
                "owner".into(),
                "fail".into(),
                request(json!({"document":{"title":"not saved"}})),
                "2026-03".into(),
            )
            .await;
            if !matches!(failed, Err(SaveError::Internal(_)))
                || recipe_persistence::drafts::get(&sql, "owner", "fail")?.is_some()
            {
                return Err(Error::RustError("draft failure was not rolled back".into()));
            }
            sql.exec("INSERT INTO recipes(id,current_revision_id) VALUES('rcp_test','rev_test');
                INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,image_ref,reference_json)
                VALUES('rev_test','rcp_test','2026','cook','Original','description',2,'[\"dinner\"]','@salt','img_test','[{\"name\":\"Book\"}]')", None)?;
            let edit = save(
                &storage,
                "owner".into(),
                "d2".into(),
                request(json!({"recipe_id":"rcp_test","document":{"title":"Edited"}})),
                "2026-04".into(),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            if edit.base_recipe_id.as_deref() != Some("rcp_test")
                || edit.base_revision.as_deref() != Some("rev_test")
                || edit.document["title"] != "Edited"
                || edit.document["body"] != "@salt"
                || edit.document["image"]["ref"] != "img_test"
                || edit.document["references"][0]["name"] != "Book"
            {
                return Err(Error::RustError(
                    "edit draft did not preserve base recipe".into(),
                ));
            }
        }
        if path == "/publish" {
            use recipe_core::drafts::DraftWrite;
            use recipe_persistence::{
                drafts::save,
                publication::{publish, PublishError, PublishRequest},
            };
            use serde_json::json;
            sql.exec("INSERT INTO api_tokens(token_hash,label,id,created_at,revoked) VALUES('hash','owner','owner','2026',0);
                INSERT INTO ingredients(id,name,normalized_name) VALUES('ing_salt','salt','salt');
                INSERT INTO ingredient_aliases(normalized_alias,alias,ingredient_id) VALUES('sea salt','sea salt','ing_salt');", None)?;
            let write = |v| -> DraftWrite { serde_json::from_value(v).unwrap() };
            save(&storage,"owner".into(),"d1".into(),write(json!({"document":{"title":"Soup","servings":2,"body":"Add @sea salt{1%g} and @tomato{2}."}})),"2026".into()).await.map_err(|error| Error::RustError(format!("{error:?}")))?;
            sql.exec(
                "INSERT INTO private_image_refs(image_ref) VALUES('dimg_selected'),('dimg_other'),('dimg_foreign');
                INSERT INTO draft_cover_candidates(image_ref,draft_id,owner_token_id,created_at)
                  VALUES('dimg_selected','d1','owner','2026'),('dimg_other','d1','owner','2026'),('dimg_foreign','d1','other','2026')",
                None,
            )?;
            let request =
                |draft: &str, expected, image: Option<&str>, recipe: &str, revision: &str| {
                    PublishRequest {
                        owner: "owner".into(),
                        author: "cook".into(),
                        draft_id: draft.into(),
                        expected_revision: expected,
                        selected_image: image.map(str::to_owned),
                        new_recipe_id: recipe.into(),
                        new_revision_id: revision.into(),
                        timestamp: "2026".into(),
                    }
                };
            let mut other = request("d1", 1, Some("dimg_selected"), "rcp_other", "rev_other");
            other.owner = "other".into();
            if !matches!(
                publish(&storage, other).await,
                Err(PublishError::Conflict { .. })
            ) || !matches!(
                publish(&storage, request("d1", 2, None, "rcp_stale", "rev_stale")).await,
                Err(PublishError::Conflict { .. })
            ) {
                return Err(Error::RustError(
                    "publication did not enforce owner and revision".into(),
                ));
            }
            let wrong = publish(
                &storage,
                request("d1", 1, Some("dimg_unknown"), "rcp_bad", "rev_bad"),
            )
            .await;
            if !matches!(wrong, Err(PublishError::NotFound(_)))
                || !matches!(
                    publish(
                        &storage,
                        request("d1", 1, Some("dimg_foreign"), "rcp_bad", "rev_bad")
                    )
                    .await,
                    Err(PublishError::NotFound(_))
                )
                || recipe_persistence::drafts::get(&sql, "owner", "d1")?.is_none()
            {
                return Err(Error::RustError("invalid candidate changed draft".into()));
            }
            let published = publish(
                &storage,
                request("d1", 1, Some("dimg_selected"), "rcp_new", "rev_new"),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            if published.recipe_id != "rcp_new"
                || published.revision_id != "rev_new"
                || recipe_persistence::drafts::get(&sql, "owner", "d1")?.is_some()
            {
                return Err(Error::RustError("publication did not consume draft".into()));
            }
            if !matches!(
                publish(&storage, request("d1", 1, None, "rcp_repeat", "rev_repeat")).await,
                Err(PublishError::Conflict { .. })
            ) {
                return Err(Error::RustError("draft was published twice".into()));
            }
            let rows: Vec<Count> = sql.exec("SELECT count(*) AS count FROM recipe_revisions WHERE id='rev_new' AND recipe_id='rcp_new' AND image_ref='dimg_selected'",None)?.to_array()?;
            let derived: Vec<Count> = sql.exec("SELECT count(*) AS count FROM ingredient_occurrences o JOIN ingredient_resolution_provenance p ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal AND p.ingredient_id=o.ingredient_id WHERE o.revision_id='rev_new' AND (o.ingredient_id='ing_salt' OR o.wording='tomato')",None)?.to_array()?;
            let privacy: Vec<ImageCounts> = sql.exec("SELECT (SELECT count(*) FROM private_image_refs WHERE image_ref='dimg_selected') AS candidates, (SELECT count(*) FROM private_image_refs WHERE image_ref='dimg_other') AS private_refs",None)?.to_array()?;
            if rows[0].count != 1
                || derived[0].count != 2
                || privacy[0].candidates != 0
                || privacy[0].private_refs != 1
            {
                return Err(Error::RustError(
                    "publication data or image privacy incorrect".into(),
                ));
            }
            save(
                &storage,
                "owner".into(),
                "edit".into(),
                write(json!({"recipe_id":"rcp_new","document":{"title":"Edited"}})),
                "2026".into(),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            sql.exec(
                "UPDATE recipes SET current_revision_id='another' WHERE id='rcp_new'",
                None,
            )?;
            if !matches!(
                publish(&storage, request("edit", 1, None, "unused", "rev_edit")).await,
                Err(PublishError::Conflict { .. })
            ) || recipe_persistence::drafts::get(&sql, "owner", "edit")?.is_none()
            {
                return Err(Error::RustError("stale edit was published".into()));
            }
            sql.exec(
                "UPDATE recipes SET current_revision_id='rev_new' WHERE id='rcp_new'",
                None,
            )?;
            publish(&storage, request("edit", 1, None, "unused", "rev_edit"))
                .await
                .map_err(|error| Error::RustError(format!("{error:?}")))?;
            let rows: Vec<Count> = sql.exec("SELECT count(*) AS count FROM recipe_revisions r JOIN recipes p ON p.current_revision_id=r.id WHERE p.id='rcp_new' AND r.id='rev_edit' AND r.title='Edited' AND r.image_ref='dimg_selected'",None)?.to_array()?;
            if rows[0].count != 1 {
                return Err(Error::RustError(
                    "published edit lost image or identity".into(),
                ));
            }
            let current = recipe_persistence::recipes::get(&sql, "rcp_new")?
                .ok_or_else(|| Error::RustError("current recipe missing".into()))?;
            let history = recipe_persistence::recipes::list_revisions(&sql, "rcp_new")?;
            if current.title != "Edited"
                || current.revision.as_deref() != Some("rev_edit")
                || recipe_persistence::recipes::list(&sql)?.len() != 1
                || history.len() != 2
                || history[0].revision.as_deref() != Some("rev_edit")
                || history[1].revision.as_deref() != Some("rev_new")
                || history[1].title != "Soup"
                || recipe_persistence::recipes::get_revision(&sql, "rcp_new", "rev_new")?.is_none()
                || recipe_persistence::recipes::get_revision(&sql, "other", "rev_new")?.is_some()
            {
                return Err(Error::RustError("recipe read contract failed".into()));
            }
            sql.exec("UPDATE recipes SET deleted=1 WHERE id='rcp_new'", None)?;
            if !recipe_persistence::recipes::list(&sql)?.is_empty()
                || recipe_persistence::recipes::get(&sql, "rcp_new")?.is_none()
            {
                return Err(Error::RustError(
                    "deleted recipe visibility is wrong".into(),
                ));
            }
            sql.exec(
                "UPDATE recipe_revisions SET reference_json='invalid' WHERE id='rev_new'",
                None,
            )?;
            if recipe_persistence::recipes::get_revision(&sql, "rcp_new", "rev_new").is_ok() {
                return Err(Error::RustError(
                    "corrupt references did not fail closed".into(),
                ));
            }
            save(
                &storage,
                "owner".into(),
                "failing".into(),
                write(json!({"document":{"title":"Fail","servings":1,"body":"@carrot{1}."}})),
                "2026".into(),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            sql.exec("INSERT INTO private_image_refs(image_ref) VALUES('dimg_fail'); INSERT INTO draft_cover_candidates(image_ref,draft_id,owner_token_id,created_at) VALUES('dimg_fail','failing','owner','2026');
                CREATE TRIGGER fail_derived AFTER INSERT ON ingredient_occurrences WHEN NEW.revision_id='rev_fail' BEGIN SELECT RAISE(FAIL,'injected failure'); END",None)?;
            if !matches!(
                publish(
                    &storage,
                    request("failing", 1, Some("dimg_fail"), "rcp_fail", "rev_fail")
                )
                .await,
                Err(PublishError::Internal(_))
            ) {
                return Err(Error::RustError(
                    "injected publication failure was accepted".into(),
                ));
            }
            let rolled_back: Vec<Count> = sql.exec("SELECT (SELECT count(*) FROM recipes WHERE id='rcp_fail') + (SELECT count(*) FROM recipe_revisions WHERE id='rev_fail') + (SELECT count(*) FROM ingredients WHERE normalized_name='carrot') AS count",None)?.to_array()?;
            let protected: Vec<Count> = sql.exec("SELECT count(*) AS count FROM recipe_drafts d JOIN draft_cover_candidates c ON c.draft_id=d.id JOIN private_image_refs p ON p.image_ref=c.image_ref WHERE d.id='failing' AND p.image_ref='dimg_fail'",None)?.to_array()?;
            if rolled_back[0].count != 0 || protected[0].count != 1 {
                return Err(Error::RustError(
                    "publication failure was not rolled back".into(),
                ));
            }
            save(&storage,"owner".into(),"invalid".into(),write(json!({"document":{"title":"Bad","servings":1,"body":">> servings: 1\n@rice{100%g}"}})),"2026".into()).await.map_err(|error| Error::RustError(format!("{error:?}")))?;
            if !matches!(
                publish(
                    &storage,
                    request("invalid", 1, None, "rcp_invalid", "rev_invalid")
                )
                .await,
                Err(PublishError::InvalidCooklang(_))
            ) || recipe_persistence::drafts::get(&sql, "owner", "invalid")?.is_none()
            {
                return Err(Error::RustError("invalid Cooklang was published".into()));
            }
        }
        if path == "/history" {
            use recipe_persistence::history::{change, HistoryError, StateChange};
            sql.exec("INSERT INTO recipes(id,current_revision_id) VALUES('rcp_one','rev_one');
                INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,image_ref,reference_json)
                  VALUES('rev_one','rcp_one','2026','cook','Soup','',1,'[]','@salt','img_one','[]');
                INSERT INTO ingredients(id,name,normalized_name) VALUES('ing_one','salt','salt'),('ing_two','other','other');
                INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id) VALUES('rev_one',0,'salt','salt','ing_one');
                INSERT INTO ingredient_resolution_provenance(revision_id,ordinal,normalized_wording,ingredient_id) VALUES('rev_one',0,'salt','ing_two')",None)?;
            let request = |base: &str, source: Option<&str>, revision: &str, deleted| StateChange {
                recipe_id: "rcp_one".into(),
                base_revision: base.into(),
                source_revision: source.map(str::to_owned),
                new_revision: revision.into(),
                deleted,
                author: "owner".into(),
                timestamp: "2026-02".into(),
            };
            let deleted = change(&storage, request("rev_one", None, "rev_deleted", true))
                .await
                .map_err(|error| Error::RustError(format!("{error:?}")))?;
            if !deleted.deleted
                || deleted.image.as_ref().map(|image| image.r#ref.as_str()) != Some("img_one")
                || !recipe_persistence::recipes::list(&sql)?.is_empty()
            {
                return Err(Error::RustError("delete revision incorrect".into()));
            }
            if !matches!(
                change(&storage, request("rev_one", None, "rev_stale", false)).await,
                Err(HistoryError::Conflict { .. })
            ) {
                return Err(Error::RustError("stale state change succeeded".into()));
            }
            let restored = change(
                &storage,
                request("rev_deleted", None, "rev_restored", false),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            if restored.deleted || recipe_persistence::recipes::list(&sql)?.len() != 1 {
                return Err(Error::RustError("restore revision incorrect".into()));
            }
            change(
                &storage,
                request("rev_restored", Some("rev_one"), "rev_history", false),
            )
            .await
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
            let provenance: Vec<Count> = sql.exec("SELECT count(*) AS count FROM ingredient_occurrences o JOIN ingredient_resolution_provenance p ON p.revision_id=o.revision_id AND p.ordinal=o.ordinal WHERE o.revision_id='rev_history' AND o.ingredient_id='ing_two' AND p.ingredient_id='ing_two'",None)?.to_array()?;
            if provenance[0].count != 1 {
                return Err(Error::RustError(
                    "historical ingredient identity changed".into(),
                ));
            }
            sql.exec("CREATE TRIGGER fail_history AFTER INSERT ON ingredient_occurrences WHEN NEW.revision_id='rev_fail' BEGIN SELECT RAISE(FAIL,'injected failure'); END",None)?;
            if !matches!(
                change(&storage, request("rev_history", None, "rev_fail", true)).await,
                Err(HistoryError::Internal(_))
            ) {
                return Err(Error::RustError(
                    "injected history failure was accepted".into(),
                ));
            }
            let intact: Vec<Count> = sql.exec("SELECT count(*) AS count FROM recipes WHERE id='rcp_one' AND current_revision_id='rev_history' AND deleted=0",None)?.to_array()?;
            if intact[0].count != 1
                || recipe_persistence::recipes::get_revision(&sql, "rcp_one", "rev_fail")?.is_some()
            {
                return Err(Error::RustError("history rollback failed".into()));
            }
            if !matches!(
                change(
                    &storage,
                    request("rev_history", Some("missing"), "rev_missing", false)
                )
                .await,
                Err(HistoryError::NotFound)
            ) {
                return Err(Error::RustError(
                    "missing historical revision was accepted".into(),
                ));
            }
            sql.exec("INSERT INTO recipes(id,current_revision_id) VALUES('rcp_zero','rev_zero');
                INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,reference_json)
                VALUES('rev_zero','rcp_zero','2026','cook','Fallback','',1,'[]','@fresh','[]')",None)?;
            let fallback = StateChange {
                recipe_id: "rcp_zero".into(),
                base_revision: "rev_zero".into(),
                source_revision: None,
                new_revision: "rev_fallback".into(),
                deleted: false,
                author: "owner".into(),
                timestamp: "2026".into(),
            };
            change(&storage, fallback)
                .await
                .map_err(|error| Error::RustError(format!("{error:?}")))?;
            let derived: Vec<Count> = sql.exec("SELECT count(*) AS count FROM ingredient_occurrences o JOIN ingredients i ON i.id=o.ingredient_id WHERE o.revision_id='rev_fallback' AND i.normalized_name='fresh'",None)?.to_array()?;
            if derived[0].count != 1 {
                return Err(Error::RustError(
                    "missing occurrence fallback failed".into(),
                ));
            }
        }
        if path == "/search" {
            use recipe_core::search::SearchQuery;
            use recipe_persistence::search::{search, SearchError};
            use serde_json::json;
            sql.exec("INSERT INTO recipes(id,current_revision_id,deleted) VALUES('rcp_a','rev_a',0),('rcp_b','rev_b',0),('rcp_c','rev_c',1);
                INSERT INTO recipe_revisions(id,recipe_id,created_at,author_label,title,description,servings,tags,body,deleted,image_ref,reference_json) VALUES
                ('rev_a','rcp_a','2026-01-01T00:00:00Z','cook','Apple soup','warm',2,'[\"dinner\"]','@apple and @salt',0,'img_a','[]'),
                ('rev_b','rcp_b','2026-02-01T00:00:00Z','cook','Bean stew','warm',4,'[\"dinner\",\"vegan\"]','@bean and @salt',0,NULL,'[]'),
                ('rev_c','rcp_c','2026-03-01T00:00:00Z','cook','Carrot','',1,'[]','@carrot',1,NULL,'[]');
                INSERT INTO ingredients(id,name,normalized_name) VALUES('ing_apple','apple','apple'),('ing_salt','salt','salt'),('ing_bean','bean','bean');
                INSERT INTO ingredients(id,name,normalized_name,redirect_to) VALUES('ing_old','old salt','old salt','ing_salt');
                INSERT INTO ingredient_aliases(normalized_alias,alias,ingredient_id) VALUES('sea salt','sea salt','ing_salt');
                INSERT INTO ingredient_occurrences(revision_id,ordinal,wording,normalized_wording,ingredient_id) VALUES
                ('rev_a',0,'apple','apple','ing_apple'),('rev_a',1,'salt','salt','ing_salt'),
                ('rev_b',0,'bean','bean','ing_bean'),('rev_b',1,'salt','salt','ing_salt')",None)?;
            let query = |value| -> SearchQuery { serde_json::from_value(value).unwrap() };
            let call = |value| {
                search(&sql, query(value)).map_err(|error| Error::RustError(format!("{error:?}")))
            };
            let all = call(json!({}))?;
            if all.len() != 2 || all[0]["id"] != "rcp_a" || all[1]["id"] != "rcp_b" {
                return Err(Error::RustError("default search order incorrect".into()));
            }
            let alias = call(json!({"ingredients":"sea salt,bean","ingredient_mode":"all"}))?;
            if alias.len() != 1
                || alias[0]["id"] != "rcp_b"
                || alias[0]["matched_ingredients"] != json!(["bean", "salt"])
            {
                return Err(Error::RustError("ingredient alias search incorrect".into()));
            }
            if !call(json!({"ingredients":"salt,unknown","ingredient_mode":"all"}))?.is_empty()
                || call(json!({"ingredients":"salt,unknown","ingredient_mode":"any"}))?.len() != 2
                || call(json!({"exclude_ingredients":"bean"}))?.len() != 1
                || call(json!({"tags":"vegan","has_image":false}))?.len() != 1
                || call(json!({"include_deleted":true}))?.len() != 3
                || call(json!({"sort":"updated","limit":1}))?[0]["id"] != "rcp_b"
                || call(json!({"updated_since":"2026-01-15T00:00:00Z"}))?.len() != 1
                || call(json!({"q":"apple"}))?[0]["snippet"] != "@apple and @salt"
                || call(json!({"ingredients":"ing_old"}))?.len() != 2
                || call(json!({"exclude_ingredients":"ing_old"}))?.len() != 0
                || call(json!({"tags":"vegan,missing","tag_mode":"any","min_servings":4}))?[0]["id"]
                    != "rcp_b"
                || call(json!({"sort":"title","offset":1,"limit":1}))?[0]["id"] != "rcp_b"
                || call(json!({"updated_since":"2026-02-01T01:00:00+01:00"}))?.len() != 1
                || !matches!(
                    search(&sql, query(json!({"sort":"wrong"}))),
                    Err(SearchError::InvalidRequest(_))
                )
            {
                return Err(Error::RustError(
                    "structured search filters incorrect".into(),
                ));
            }
        }
        Response::ok(format!(
            "{} contract passed v10",
            path.trim_start_matches('/')
        ))
    }
}
