use recipe_app::storage::ImageStorage;

/// Apply the shared behavioral contract to any storage backend.
pub async fn assert_image_storage_contract(storage: &dyn ImageStorage) {
    let prefix = format!("contract-{}", uuid::Uuid::new_v4().simple());
    let key = format!("{prefix}-present");
    let missing = format!("{prefix}-missing");
    assert!(!storage.exists(&missing).await.unwrap());
    assert!(storage.get(&missing).await.is_err());

    storage.put(&key, b"opaque image bytes").await.unwrap();
    assert!(storage.exists(&key).await.unwrap());
    assert_eq!(storage.get(&key).await.unwrap(), b"opaque image bytes");

    storage.delete(&key).await.unwrap();
    assert!(!storage.exists(&key).await.unwrap());
    assert!(storage.get(&key).await.is_err());
    storage.delete(&key).await.unwrap();
}
