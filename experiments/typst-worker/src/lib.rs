use typst::{
    foundations::{Dict, IntoValue},
    layout::PagedDocument,
};
use typst_as_lib::TypstEngine;
use worker::*;

// Deliberately use the production template and font, rather than a toy document.
const TEMPLATE: &str = include_str!("../../../recipe-app/templates/recipe.typ");
const LORA: &[u8] = include_bytes!("../../../recipe-app/assets/Lora.ttf");
const RECIPE: &str = r#"{
  "title": "Tomato and lentil soup",
  "description": "A warming soup with tomatoes and lentils.",
  "servings": 4,
  "has_image": false,
  "ingredients": [
    {"name":"red lentils","quantity":"200 g","steps":[1],"note":"","optional":false},
    {"name":"tomatoes","quantity":"400 g","steps":[1],"note":"","optional":false}
  ],
  "instructions": [
    {"number":1,"title":null,"parts":[
      {"kind":"text","text":"Simmer the "},
      {"kind":"ingredient","text":"red lentils"},
      {"kind":"text","text":" and tomatoes until tender."}
    ]}
  ],
  "notes": ""
}"#;

#[event(fetch)]
async fn fetch(_request: Request, _env: Env, _ctx: Context) -> Result<Response> {
    let engine = TypstEngine::builder()
        .main_file(TEMPLATE)
        .fonts([LORA])
        .build();
    let mut inputs = Dict::new();
    inputs.insert("recipe".into(), RECIPE.into_value());
    inputs.insert("panel".into(), "both".into_value());
    inputs.insert("left-size".into(), 11.0_f64.into_value());
    inputs.insert("right-size".into(), 12.0_f64.into_value());
    inputs.insert("image-height".into(), 60.0_f64.into_value());
    let document: PagedDocument = engine
        .compile_with_input(inputs)
        .output
        .map_err(|error| Error::RustError(error.to_string()))?;
    let pdf = typst_pdf::pdf(&document, &Default::default())
        .map_err(|error| Error::RustError(format!("{error:?}")))?;
    let mut response = Response::from_bytes(pdf)?;
    response
        .headers_mut()
        .set("Content-Type", "application/pdf")?;
    Ok(response)
}
