use recipe_storage::{r2::R2ImageStorage, ImageStorage};
use worker::*;

// Local test harness only. Never point this Worker at a bucket containing data.
#[event(fetch)]
async fn fetch(_request: Request, env: Env, _ctx: Context) -> Result<Response> {
    let store = R2ImageStorage::new(env.bucket("IMAGES")?);
    let key = format!(
        "contract_{}_{}",
        js_sys::Date::now() as u64,
        (js_sys::Math::random() * (1_u64 << 53) as f64) as u64
    );
    let result = async {
        assert!(!store.exists(&key).await?);
        assert_eq!(
            store.get(&key).await.unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(
            store.get("../bad").await.unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        store.put(&key, b"image bytes").await?;
        assert!(store.exists(&key).await?);
        assert_eq!(store.get(&key).await?, b"image bytes");
        store.delete(&key).await?;
        assert!(!store.exists(&key).await?);
        store.delete(&key).await?;
        Ok::<(), std::io::Error>(())
    }
    .await;
    result.map_err(|error| Error::RustError(error.to_string()))?;
    Response::ok("storage contract passed")
}
