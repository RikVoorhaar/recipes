//! Transactional ingredient mutations for the Worker service.
use crate::service::{internal, now, ApiError, RecipeService};
use recipe_core::normalize;
use serde::Deserialize;
use std::{cell::RefCell, rc::Rc};
use worker::{Error, SqlStorage};

#[derive(Deserialize)]
struct Count {
    count: i64,
}
#[derive(Deserialize)]
struct Name {
    name: String,
}
#[derive(Deserialize)]
struct Id {
    id: String,
}

async fn transaction(
    state: &RecipeService,
    operation: impl FnOnce(&SqlStorage) -> Result<(), ApiError> + 'static,
) -> Result<(), ApiError> {
    let storage = state.state.storage();
    let sql = storage.sql();
    let result = Rc::new(RefCell::new(None));
    let captured = result.clone();
    let transaction = storage
        .transaction(move |_| async move {
            let value = operation(&sql);
            let failed = value.is_err();
            *captured.borrow_mut() = Some(value);
            if failed {
                return Err(Error::RustError("ingredient operation failed".into()));
            }
            Ok(())
        })
        .await;
    let outcome = result.borrow_mut().take();
    match (transaction, outcome) {
        (Ok(()), Some(Ok(()))) => Ok(()),
        (_, Some(Err(error))) => Err(error),
        (Err(error), _) => Err(internal(error)),
        _ => Err(internal("ingredient transaction returned no result")),
    }
}

fn count(
    sql: &SqlStorage,
    query: &str,
    values: Vec<worker::SqlStorageValue>,
) -> Result<i64, ApiError> {
    let rows: Vec<Count> = sql
        .exec(query, values)
        .map_err(internal)?
        .to_array()
        .map_err(internal)?;
    Ok(rows.first().map_or(0, |row| row.count))
}

fn write_history(
    sql: &SqlStorage,
    id: &str,
    action: &str,
    name: &str,
    details: &str,
    author: &str,
) -> Result<(), ApiError> {
    sql.exec("INSERT INTO ingredient_history(ingredient_id,action,name,details,created_at,author_label) VALUES(?,?,?,?,?,?)",vec![id.into(),action.into(),name.into(),details.into(),now().into(),author.into()]).map_err(internal)?;
    Ok(())
}

pub(crate) async fn add_alias(
    state: &RecipeService,
    id: String,
    alias: String,
    author: String,
) -> Result<(), ApiError> {
    let alias = alias.trim().to_owned();
    let normalized = normalize(&alias);
    transaction(state,move|sql|{
        if count(sql,"SELECT count(*) AS count FROM ingredients WHERE id=? AND deleted=0",vec![id.as_str().into()])?==0 {
            return Err(ApiError::new("not_found","Ingredient not found"));
        }
        if count(sql,"SELECT (SELECT count(*) FROM ingredients WHERE normalized_name=?)+(SELECT count(*) FROM ingredient_aliases WHERE normalized_alias=?) AS count",vec![normalized.as_str().into(),normalized.as_str().into()])?>0 {
            return Err(ApiError::new("conflict","alias collides with a canonical name or existing alias"));
        }
        sql.exec("INSERT INTO ingredient_aliases(normalized_alias,alias,ingredient_id) VALUES(?,?,?)",vec![normalized.into(),alias.as_str().into(),id.as_str().into()]).map_err(internal)?;
        write_history(sql,&id,"alias_added",&alias,"{}",&author)
    }).await
}

pub(crate) async fn remove_alias(
    state: &RecipeService,
    id: String,
    alias: String,
    author: String,
) -> Result<(), ApiError> {
    let normalized = normalize(&alias);
    transaction(state, move |sql| {
        let removed = sql
            .exec(
                "DELETE FROM ingredient_aliases WHERE normalized_alias=? AND ingredient_id=?",
                vec![normalized.into(), id.as_str().into()],
            )
            .map_err(internal)?;
        if removed.rows_written() == 0 {
            return Err(ApiError::new("not_found", "Alias not found"));
        }
        write_history(sql, &id, "alias_removed", &alias, "{}", &author)
    })
    .await
}

pub(crate) async fn rename(
    state: &RecipeService,
    id: String,
    name: String,
    author: String,
) -> Result<(), ApiError> {
    let name = name.trim().to_owned();
    let normalized = normalize(&name);
    if normalized.is_empty() {
        return Err(ApiError::new("invalid_request", "name must not be empty"));
    }
    transaction(state,move|sql|{
        if count(sql,"SELECT (SELECT count(*) FROM ingredients WHERE normalized_name=? AND id<>?)+(SELECT count(*) FROM ingredient_aliases WHERE normalized_alias=?) AS count",vec![normalized.as_str().into(),id.as_str().into(),normalized.as_str().into()])?>0 {
            return Err(ApiError::new("conflict","ingredient name is already in use"));
        }
        let old:Vec<Name>=sql.exec("SELECT name FROM ingredients WHERE id=? AND deleted=0",vec![id.as_str().into()]).map_err(internal)?.to_array().map_err(internal)?;
        let old=old.into_iter().next().ok_or_else(||ApiError::new("not_found","Ingredient not found"))?.name;
        sql.exec("UPDATE ingredients SET name=?,normalized_name=? WHERE id=?",vec![name.as_str().into(),normalized.into(),id.as_str().into()]).map_err(internal)?;
        sql.exec("INSERT INTO ingredient_aliases(normalized_alias,alias,ingredient_id) VALUES(?,?,?) ON CONFLICT(normalized_alias) DO UPDATE SET alias=excluded.alias,ingredient_id=excluded.ingredient_id",vec![normalize(&old).into(),old.into(),id.as_str().into()]).map_err(internal)?;
        write_history(sql,&id,"rename",&name,"{}",&author)
    }).await
}

pub(crate) async fn merge(
    state: &RecipeService,
    id: String,
    survivor: String,
    author: String,
) -> Result<(), ApiError> {
    let normalized = normalize(&survivor);
    transaction(state,move|sql|{
        let source:Vec<Name>=sql.exec("SELECT name FROM ingredients WHERE id=? AND deleted=0",vec![id.as_str().into()]).map_err(internal)?.to_array().map_err(internal)?;
        let source=source.into_iter().next().ok_or_else(||ApiError::new("not_found","Source ingredient not found"))?.name;
        let target:Vec<Id>=sql.exec("SELECT id FROM ingredients WHERE deleted=0 AND (id=? OR normalized_name=?) UNION SELECT ingredient_id AS id FROM ingredient_aliases WHERE normalized_alias=? LIMIT 1",vec![survivor.into(),normalized.as_str().into(),normalized.into()]).map_err(internal)?.to_array().map_err(internal)?;
        let target=target.into_iter().next().ok_or_else(||ApiError::new("not_found","Survivor ingredient not found"))?.id;
        if target==id{return Err(ApiError::new("invalid_request","source and survivor resolve to the same ingredient"));}
        for (query,first,second) in [
            ("UPDATE ingredients SET redirect_to=? WHERE redirect_to=?",target.as_str(),id.as_str()),
            ("UPDATE ingredient_occurrences SET ingredient_id=? WHERE ingredient_id=?",target.as_str(),id.as_str()),
            ("UPDATE ingredient_aliases SET ingredient_id=? WHERE ingredient_id=?",target.as_str(),id.as_str()),
            ("UPDATE ingredient_resolution_provenance SET ingredient_id=? WHERE ingredient_id=?",target.as_str(),id.as_str()),
            ("UPDATE ingredients SET deleted=1,redirect_to=? WHERE id=?",target.as_str(),id.as_str()),
        ] { sql.exec(query,vec![first.into(),second.into()]).map_err(internal)?; }
        write_history(sql,&id,"merged",&source,&serde_json::json!({"survivor":target}).to_string(),&author)?;
        write_history(sql,&target,"merge_received",&source,&serde_json::json!({"source":id}).to_string(),&author)
    }).await
}
