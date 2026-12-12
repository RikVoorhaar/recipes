use cooklang::CooklangParser;
use worker::*;

// Compile the actual production renderer, including every fit check and retry.
// The app still depends on native SQLite and networking.
#[path = "../../../recipe-app/src/image_normalize.rs"]
mod image_normalize;
#[allow(dead_code)]
#[path = "../../../recipe-app/src/pdf.rs"]
mod pdf;
#[cfg(test)]
use recipe_core::InstructionPart;
use recipe_core::{ImageReference, RecipeDocument, ScaledRecipe};

use recipe_core::recipe_web;

const RECIPE: &str = r#"{
  "title": "Tomato and lentil soup",
  "description": "A warming soup with tomatoes and lentils.",
  "servings": 4,
  "body": "Simmer @red lentils{200%g} and @tomatoes{400%g} until tender."
}"#;

// This checked-in sample and cover are non-private test data.
const SAMPLES: &str = include_str!("../../../recipe-app/assets/stage4/manifest.json");
const CHICKEN_IMAGE: &[u8] =
    include_bytes!("../../../recipe-app/assets/stage4/covers/01-chicken-soup.jpg");

#[event(fetch)]
async fn fetch(request: Request, _env: Env, _ctx: Context) -> Result<Response> {
    if request.path() == "/normalize-image" {
        let jpeg = image_normalize::normalize_generated_image(CHICKEN_IMAGE.to_vec())
            .map_err(|error| Error::RustError(error.to_owned()))?;
        let mut response = Response::from_bytes(jpeg)?;
        response.headers_mut().set("Content-Type", "image/jpeg")?;
        return Ok(response);
    }
    let with_image = request.path() == "/chicken-soup";
    let fixture: RecipeDocument = if with_image {
        let samples: Vec<RecipeDocument> =
            serde_json::from_str(SAMPLES).map_err(|error| Error::RustError(error.to_string()))?;
        samples
            .into_iter()
            .next()
            .ok_or_else(|| Error::RustError("No sample recipe".into()))?
    } else {
        serde_json::from_str(RECIPE).map_err(|error| Error::RustError(error.to_string()))?
    };
    let image_ref = if with_image {
        Some(ImageReference {
            r#ref: "fixture".into(),
            url: "/images/fixture".into(),
        })
    } else {
        None
    };
    let tags = serde_json::to_string(&fixture.tags)
        .map_err(|error| Error::RustError(error.to_string()))?;
    let references = serde_json::to_string(&fixture.references)
        .map_err(|error| Error::RustError(error.to_string()))?;
    let input = recipe_core::scaling::ScaleInput {
        id: "fixture",
        title: &fixture.title,
        description: &fixture.description,
        base_servings: fixture.servings,
        tags_json: &tags,
        image: image_ref,
        body: &fixture.body,
        notes: fixture.notes.clone(),
        source_url: fixture.source_url.clone(),
        references_json: &references,
    };
    let parser = CooklangParser::extended();
    recipe_core::validation::validate_body(&parser, &fixture.body)
        .map_err(|error| Error::RustError(format!("{error:?}")))?;
    let (recipe, ()) =
        recipe_core::scaling::scaled_view_with(&parser, input, fixture.servings, |_, _, _| ())
            .map_err(|error| Error::RustError(format!("{error:?}")))?;
    let image = with_image.then_some(CHICKEN_IMAGE);
    let pdf = pdf::render(&recipe, image).map_err(|error| Error::RustError(error.to_string()))?;
    let mut response = Response::from_bytes(pdf.bytes)?;
    response
        .headers_mut()
        .set("Content-Type", "application/pdf")?;
    Ok(response)
}
