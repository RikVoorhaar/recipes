//! OpenRouter cover generation for the Worker.
use base64::{engine::general_purpose::STANDARD, Engine};
pub(crate) use recipe_core::cover_prompt::MAX_DISH_DESCRIPTION_CHARS;
use recipe_core::cover_prompt::{DEFAULT_MODEL, DEFAULT_PROMPT, MAX_IMAGE_BYTES};
use serde::Deserialize;
use worker::Env;

#[derive(Clone)]
pub(crate) struct Generator {
    client: reqwest::Client,
    key: String,
    model: String,
    house_prompt: String,
    endpoint: url::Url,
}

#[derive(Deserialize)]
struct ImagesResponse {
    data: Vec<ImageData>,
}
#[derive(Deserialize)]
struct ImageData {
    b64_json: String,
}

#[derive(Debug)]
pub(crate) enum CoverError {
    NotConfigured,
    Provider(&'static str),
}

impl Generator {
    pub(crate) fn from_env(env: &Env) -> Result<Option<Self>, CoverError> {
        let Ok(key) = env.var("OPENROUTER_API_KEY") else {
            return Ok(None);
        };
        let key = key.to_string();
        if key.trim().is_empty() {
            return Ok(None);
        }
        let house_prompt = env
            .var("COVER_PROMPT")
            .ok()
            .map(|value| value.to_string())
            .unwrap_or_else(|| DEFAULT_PROMPT.to_owned());
        if house_prompt.trim().is_empty() || house_prompt.len() > 32_000 {
            return Err(CoverError::NotConfigured);
        }
        let endpoint = env
            .var("COVER_ENDPOINT")
            .ok()
            .map(|value| value.to_string())
            .unwrap_or_else(|| "https://openrouter.ai/api/v1/images".to_owned());
        let endpoint = url::Url::parse(&endpoint).map_err(|_| CoverError::NotConfigured)?;
        // A test endpoint may only use loopback HTTP so credentials cannot be
        // routed to an arbitrary host.
        if endpoint.scheme() != "https" {
            let loopback = endpoint.host_str().is_some_and(|host| {
                host == "localhost"
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|address| address.is_loopback())
            });
            if endpoint.scheme() != "http" || !loopback {
                return Err(CoverError::NotConfigured);
            }
        }
        let model = env
            .var("COVER_MODEL")
            .ok()
            .map(|value| value.to_string())
            .filter(|model| !model.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_MODEL.to_owned());
        Ok(Some(Self {
            client: reqwest::Client::builder()
                .build()
                .map_err(|_| CoverError::NotConfigured)?,
            key,
            model,
            house_prompt,
            endpoint,
        }))
    }

    /// Exactly one request; provider bodies never surface, and redirects away
    /// from the configured endpoint are rejected.
    pub(crate) async fn generate(&self, dish_description: &str) -> Result<Vec<u8>, CoverError> {
        let dish = dish_description.trim();
        if dish.is_empty() || dish.chars().count() > MAX_DISH_DESCRIPTION_CHARS {
            return Err(CoverError::Provider(
                "dish description must contain 1–500 characters",
            ));
        }
        let prompt = format!("{}\n\nDish: {}", self.house_prompt, dish);
        let response = self
            .client
            .post(self.endpoint.clone())
            .bearer_auth(&self.key)
            .json(&serde_json::json!({"model":self.model,"prompt":prompt}))
            .timeout(std::time::Duration::from_secs(90))
            .send()
            .await
            .map_err(|_| CoverError::Provider("cover provider request failed"))?;
        if response.url().origin() != self.endpoint.origin() {
            return Err(CoverError::Provider("cover provider request failed"));
        }
        if !response.status().is_success() {
            return Err(CoverError::Provider("cover provider request failed"));
        }
        if response
            .content_length()
            .is_some_and(|length| length > (MAX_IMAGE_BYTES * 2) as u64)
        {
            return Err(CoverError::Provider(
                "cover provider output exceeds size limit",
            ));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| CoverError::Provider("cover provider returned invalid output"))?;
        if bytes.len() > MAX_IMAGE_BYTES * 2 {
            return Err(CoverError::Provider(
                "cover provider output exceeds size limit",
            ));
        }
        let parsed: ImagesResponse = serde_json::from_slice(&bytes)
            .map_err(|_| CoverError::Provider("cover provider returned invalid output"))?;
        let encoded = parsed
            .data
            .first()
            .ok_or(CoverError::Provider("cover provider returned no image"))?
            .b64_json
            .as_str();
        if encoded.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return Err(CoverError::Provider(
                "cover provider output exceeds size limit",
            ));
        }
        let image = STANDARD
            .decode(encoded)
            .map_err(|_| CoverError::Provider("cover provider returned invalid image data"))?;
        if image.is_empty() || image.len() > MAX_IMAGE_BYTES {
            return Err(CoverError::Provider(
                "cover provider output exceeds size limit",
            ));
        }
        Ok(image)
    }
}
