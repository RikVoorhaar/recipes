//! Server-side OpenRouter image generation. The HTTP client is injected so callers
//! and tests can keep provider traffic behind a local fake.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::time::{Duration, Instant};

use crate::logs::{error_chain, short};

/// Chosen with [`DEFAULT_MODEL_QUALITY`] in blind comparisons of this prompt: preferred over
/// cheaper models, and over higher quality at 3.6 times the price.
pub const DEFAULT_MODEL: &str = "openai/gpt-image-2.5-flare";
pub const DEFAULT_MODEL_QUALITY: &str = "medium";
/// The shape of the photo on recipe cards.
pub const ASPECT_RATIO: &str = "3:2";
pub const DEFAULT_PROMPT: &str = "A natural, unretouched photograph of a home-cooked dish, as it might appear in a good home-cooking magazine. Soft daylight from a window on the left, overcast and diffuse, with gentle shadows. True-to-life colours, slightly muted, with no colour grading. Realistic textures: some uneven browning, a few crumbs or drips, sauce that isn't perfectly placed. Food that looks cooked by a skilled home cook, not styled for an advert.\n\nSetting: the dish sits on a red-and-white gingham tablecloth with washed-out, slightly faded cotton and soft creases, on a rustic wooden table. Plain off-white or cream ceramic plate or bowl, simple cutlery. Little else in frame: at most one small, relevant ingredient or a linen napkin, slightly out of focus.\n\nCamera: 45-degree angle, 50mm lens, shallow depth of field, focus on the front of the dish. The whole dish sits within the centre of the frame, with space around it for cropping. No text, labels or watermarks.";
pub const MAX_DISH_DESCRIPTION_CHARS: usize = 500;
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

#[derive(Clone)]
pub struct Generator {
    client: reqwest::Client,
    key: String,
    model: String,
    house_prompt: String,
    endpoint: String,
    timeout: Duration,
}

#[derive(Deserialize)]
struct ImagesResponse {
    data: Vec<ImageData>,
}
#[derive(Deserialize)]
struct ImageData {
    b64_json: String,
}

impl Generator {
    pub fn new(
        key: String,
        model: Option<String>,
        prompt: Option<String>,
    ) -> Result<Self, &'static str> {
        if key.trim().is_empty() {
            return Err("cover generation is not configured");
        }
        let house_prompt = prompt.unwrap_or_else(|| DEFAULT_PROMPT.to_owned());
        if house_prompt.trim().is_empty() || house_prompt.len() > 32_000 {
            return Err("cover prompt configuration is invalid");
        }
        Self::build(
            key,
            model,
            house_prompt,
            "https://openrouter.ai/api/v1/images".to_owned(),
        )
    }

    /// Test-only endpoint override. Only loopback HTTP URLs are accepted so this
    /// cannot be used to route production credentials to an arbitrary host.
    pub fn with_test_endpoint(
        key: String,
        model: Option<String>,
        prompt: Option<String>,
        endpoint: &str,
    ) -> Result<Self, &'static str> {
        let parsed = reqwest::Url::parse(endpoint).map_err(|_| "invalid test endpoint")?;
        let loopback = parsed.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
        if parsed.scheme() != "http" || !loopback {
            return Err("test endpoint must use loopback HTTP");
        }
        let house_prompt = prompt.unwrap_or_else(|| DEFAULT_PROMPT.to_owned());
        Self::build(key, model, house_prompt, endpoint.to_owned())
    }

    /// Replaces the limit of 90 seconds for the whole request.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn build(
        key: String,
        model: Option<String>,
        house_prompt: String,
        endpoint: String,
    ) -> Result<Self, &'static str> {
        if key.trim().is_empty() {
            return Err("cover generation is not configured");
        }
        if house_prompt.trim().is_empty() || house_prompt.len() > 32_000 {
            return Err("cover prompt configuration is invalid");
        }
        Ok(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()
                .map_err(|_| "cover generation is not configured")?,
            key,
            model: model
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
            house_prompt,
            endpoint,
            timeout: Duration::from_secs(90),
        })
    }

    /// Performs exactly one request. The caller gets a generic message; the log
    /// has the cause. `target` is the recipe or draft ID, for the log only.
    pub async fn generate(
        &self,
        target: &str,
        dish_description: &str,
    ) -> Result<Vec<u8>, &'static str> {
        let dish = dish_description.trim();
        if dish.is_empty() || dish.chars().count() > MAX_DISH_DESCRIPTION_CHARS {
            return Err("dish description must contain 1–500 characters");
        }
        let model = self.model.as_str();
        tracing::info!(target_id = target, model, "cover generation started");
        let started = Instant::now();
        let result = self.request(dish).await;
        let duration_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(image) => {
                tracing::info!(
                    target_id = target,
                    model,
                    duration_ms,
                    bytes = image.len(),
                    "cover generation finished"
                );
                Ok(image)
            }
            Err(failure) => {
                let safe = |text: String| short(&text.replace(&self.key, "[redacted]")).to_owned();
                tracing::error!(
                    target_id = target,
                    model,
                    duration_ms,
                    kind = failure.kind,
                    status = failure.status,
                    error = failure.error.map(safe),
                    provider_message = failure.provider_message.map(safe),
                    "cover generation failed: {}",
                    failure.message
                );
                Err(failure.message)
            }
        }
    }

    async fn request(&self, dish: &str) -> Result<Vec<u8>, Failure> {
        let prompt = format!("{}\n\nDish: {}", self.house_prompt, dish);
        let mut body = serde_json::json!({
            "model": self.model,
            "aspect_ratio": ASPECT_RATIO,
            "prompt": prompt,
        });
        // Models without a quality setting reject requests that have one.
        if self.model == DEFAULT_MODEL {
            body["quality"] = DEFAULT_MODEL_QUALITY.into();
        }
        let mut response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.key)
            .timeout(self.timeout)
            .json(&body)
            .send()
            .await
            .map_err(|error| Failure::transport("cover provider request failed", &error))?;
        let status = response.status();
        if !status.is_success() {
            let mut failure = Failure::new("cover provider request failed", "http_status");
            failure.status = Some(status.as_u16());
            failure.provider_message = provider_message(&mut response).await;
            return Err(failure);
        }
        let oversized = || {
            Failure::new(
                "cover provider output exceeds size limit",
                "oversized_output",
            )
        };
        if response
            .content_length()
            .is_some_and(|length| length > (MAX_IMAGE_BYTES * 2) as u64)
        {
            return Err(oversized());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| Failure::transport("cover provider returned invalid output", &error))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES * 2 {
                return Err(oversized());
            }
            bytes.extend_from_slice(&chunk);
        }
        let parsed: ImagesResponse = serde_json::from_slice(&bytes).map_err(|error| {
            let mut failure = Failure::invalid("cover provider returned invalid output", &error);
            // A success status can still carry an error message.
            failure.provider_message = error_text(&bytes);
            failure
        })?;
        let encoded = parsed
            .data
            .first()
            .ok_or_else(|| Failure::new("cover provider returned no image", "invalid_output"))?
            .b64_json
            .as_str();
        if encoded.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return Err(oversized());
        }
        let image = STANDARD.decode(encoded).map_err(|error| {
            Failure::invalid("cover provider returned invalid image data", &error)
        })?;
        if image.is_empty() {
            return Err(Failure::new(
                "cover provider returned no image",
                "invalid_output",
            ));
        }
        if image.len() > MAX_IMAGE_BYTES {
            return Err(oversized());
        }
        Ok(image)
    }
}

/// Why a cover could not be generated. Only `message` leaves the server.
struct Failure {
    message: &'static str,
    kind: &'static str,
    error: Option<String>,
    status: Option<u16>,
    provider_message: Option<String>,
}

impl Failure {
    fn new(message: &'static str, kind: &'static str) -> Self {
        Self {
            message,
            kind,
            error: None,
            status: None,
            provider_message: None,
        }
    }

    fn invalid(message: &'static str, error: &dyn std::error::Error) -> Self {
        Self {
            error: Some(error_chain(error)),
            ..Self::new(message, "invalid_output")
        }
    }

    fn transport(message: &'static str, error: &reqwest::Error) -> Self {
        let kind = if error.is_timeout() {
            "timeout"
        } else {
            "connection"
        };
        Self {
            error: Some(error_chain(error)),
            ..Self::new(message, kind)
        }
    }
}

/// The start of an error response, which is normally short.
async fn provider_message(response: &mut reqwest::Response) -> Option<String> {
    const MAX_ERROR_BYTES: usize = 64 * 1024;
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        body.extend_from_slice(&chunk);
        if body.len() >= MAX_ERROR_BYTES {
            break;
        }
    }
    error_text(&body).or_else(|| {
        let text = String::from_utf8_lossy(&body).trim().to_owned();
        (!text.is_empty()).then_some(text)
    })
}

/// The `error` field of a JSON response. OpenRouter puts the upstream
/// provider's own message in its metadata, so keep the whole field.
fn error_text(body: &[u8]) -> Option<String> {
    let body: serde_json::Value = serde_json::from_slice(body).ok()?;
    body.get("error").map(ToString::to_string)
}
