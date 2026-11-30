use crate::{
    recipe_web::{GatherIngredient, PrintStep},
    ScaledRecipe,
};
use serde::Serialize;
use std::fmt;
use typst::{
    foundations::{Dict, IntoValue},
    layout::PagedDocument,
};
use typst_as_lib::TypstEngine;

const TEMPLATE: &str = include_str!("../templates/recipe.typ");
// The probe uses the same font, minimum size, and panel width as the layout.
// A second page is a machine-readable signal, not an exported PDF page.
const TITLE_CHECK: &str = r#"
#import sys: inputs
#set text(font: "Lora")
#context {
  let title = json.decode(inputs.recipe).title
  [x]
  if measure(text(size: 9pt, weight: "bold", title)).width > 124mm {
    pagebreak()
    [x]
  }
}
"#;
const WORD_CHECK: &str = r#"
#import sys: inputs
#set text(font: "Lora")
#context {
  let recipe = json.decode(inputs.recipe)
  let too-wide = false
  for step in recipe.instructions {
    for part in step.parts {
      if part.kind == "ingredient" or part.kind == "optional_ingredient" {
        for word in part.text.split(" ") {
          if measure(text(size: inputs.font-size * 1pt, weight: "semibold", word)).width > 112mm {
            too-wide = true
          }
        }
      }
    }
  }
  [x]
  if too-wide {
    pagebreak()
    [x]
  }
}
"#;
const LORA: &[u8] = include_bytes!("../assets/Lora.ttf");
const FIT_SIZES: [u8; 4] = [11, 10, 9, 8];
const METHOD_SIZES: [u8; 5] = [12, 11, 10, 9, 8];
const IMAGE_HEIGHTS: [u8; 6] = [60, 54, 48, 42, 36, 30];

#[derive(Debug)]
pub(super) enum RenderError {
    DoesNotFit { pages: usize, title: Option<String> },
    TitleDoesNotFit { title: Option<String> },
    IngredientWordDoesNotFit { title: Option<String> },
    Compile(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DoesNotFit { pages, .. } => write!(
                f,
                "Recipe does not fit on one landscape A4 page at the minimum font size of 8 pt ({pages} pages)"
            ),
            Self::Compile(message) => write!(f, "Recipe PDF compilation failed: {message}"),
            Self::TitleDoesNotFit { .. } => write!(f, "Recipe title does not fit on one line at the minimum font size of 9 pt"),
            Self::IngredientWordDoesNotFit { .. } => write!(f, "An ingredient word is too wide to fit in the method panel at 8 pt"),
        }
    }
}

#[derive(Debug)]
pub(super) struct RenderedPdf {
    pub bytes: Vec<u8>,
    pub font_size_pt: u8,
}

#[derive(Serialize)]
struct PdfRecipe<'a> {
    title: &'a str,
    description: &'a str,
    servings: u32,
    has_image: bool,
    ingredients: &'a [GatherIngredient],
    instructions: &'a [PrintStep],
    notes: &'a str,
}

fn data(recipe: &ScaledRecipe) -> Result<String, RenderError> {
    let data = PdfRecipe {
        title: &recipe.title,
        description: &recipe.description,
        servings: recipe.servings,
        has_image: recipe.image.is_some(),
        ingredients: &recipe.gather_ingredients,
        instructions: &recipe.print_method,
        notes: recipe.notes.as_deref().unwrap_or(""),
    };
    serde_json::to_string(&data).map_err(|error| RenderError::Compile(error.to_string()))
}

/// Compile and render the exact scaled view used by the API and HTML. An
/// omitted image resolver is intentional: image-free recipes do not depend on
/// any external files or system fonts.
pub(super) fn render(
    recipe: &ScaledRecipe,
    image: Option<&[u8]>,
) -> Result<RenderedPdf, RenderError> {
    let (document, (left_size, right_size, _)) = render_document(recipe, image)?;
    let bytes = typst_pdf::pdf(&document, &Default::default())
        .map_err(|error| RenderError::Compile(format!("{error:?}")))?;
    Ok(RenderedPdf {
        bytes,
        font_size_pt: left_size.min(right_size),
    })
}

pub(super) fn render_collection(
    recipes: &[(ScaledRecipe, Option<Vec<u8>>)],
) -> Result<Vec<u8>, RenderError> {
    let mut combined = PagedDocument::default();
    for (recipe, image) in recipes {
        let (document, _) =
            render_document(recipe, image.as_deref()).map_err(|error| match error {
                RenderError::DoesNotFit { pages, .. } => RenderError::DoesNotFit {
                    pages,
                    title: Some(recipe.title.clone()),
                },
                RenderError::TitleDoesNotFit { .. } => RenderError::TitleDoesNotFit {
                    title: Some(recipe.title.clone()),
                },
                RenderError::IngredientWordDoesNotFit { .. } => {
                    RenderError::IngredientWordDoesNotFit {
                        title: Some(recipe.title.clone()),
                    }
                }
                other => other,
            })?;
        combined.pages.extend(document.pages);
    }
    typst_pdf::pdf(&combined, &Default::default())
        .map_err(|error| RenderError::Compile(format!("{error:?}")))
}

fn render_document(
    recipe: &ScaledRecipe,
    image: Option<&[u8]>,
) -> Result<(PagedDocument, (u8, u8, u8)), RenderError> {
    let recipe_json = data(recipe)?;
    if recipe.title.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return Err(RenderError::TitleDoesNotFit { title: None });
    }
    let title_engine = TypstEngine::builder()
        .main_file(TITLE_CHECK)
        .fonts([LORA])
        .build();
    let mut title_inputs = Dict::new();
    title_inputs.insert("recipe".into(), recipe_json.clone().into_value());
    let title_check: PagedDocument = title_engine
        .compile_with_input(title_inputs)
        .output
        .map_err(|error| RenderError::Compile(error.to_string()))?;
    if title_check.pages.len() > 1 {
        return Err(RenderError::TitleDoesNotFit { title: None });
    }
    let mut builder = TypstEngine::builder().main_file(TEMPLATE).fonts([LORA]);
    if let Some(bytes) = image {
        builder = builder.with_static_file_resolver([("recipe-image.jpg", bytes)]);
    }
    let engine = builder.build();

    let word_engine = TypstEngine::builder()
        .main_file(WORD_CHECK)
        .fonts([LORA])
        .build();
    let words_fit = |size: u8| -> Result<bool, RenderError> {
        let mut inputs = Dict::new();
        inputs.insert("recipe".into(), recipe_json.clone().into_value());
        inputs.insert("font-size".into(), f64::from(size).into_value());
        let document: PagedDocument = word_engine
            .compile_with_input(inputs)
            .output
            .map_err(|error| RenderError::Compile(error.to_string()))?;
        Ok(document.pages.len() == 1)
    };
    let compile = |panel: &str,
                   left: u8,
                   right: u8,
                   image_height: u8|
     -> Result<PagedDocument, RenderError> {
        let mut inputs = Dict::new();
        inputs.insert("recipe".into(), recipe_json.clone().into_value());
        inputs.insert("panel".into(), panel.to_owned().into_value());
        inputs.insert("left-size".into(), f64::from(left).into_value());
        inputs.insert("right-size".into(), f64::from(right).into_value());
        inputs.insert("image-height".into(), f64::from(image_height).into_value());
        engine
            .compile_with_input(inputs)
            .output
            .map_err(|error| RenderError::Compile(error.to_string()))
    };
    let mut left_fit = None;
    let mut left_pages = 0;
    for size in FIT_SIZES {
        for height in if image.is_some() {
            &IMAGE_HEIGHTS[..]
        } else {
            &IMAGE_HEIGHTS[..1]
        } {
            let page_count = compile("left", size, size, *height)?.pages.len();
            left_pages = page_count;
            if page_count == 1 {
                left_fit = Some((size, *height));
                break;
            }
            if size == 8 && *height == *IMAGE_HEIGHTS.last().unwrap() {
                return Err(RenderError::DoesNotFit {
                    pages: page_count,
                    title: None,
                });
            }
        }
        if left_fit.is_some() {
            break;
        }
    }
    let (left, image_height) = left_fit.ok_or(RenderError::DoesNotFit {
        pages: left_pages,
        title: None,
    })?;
    let mut right_fit = None;
    for size in METHOD_SIZES {
        if !words_fit(size)? {
            if size == 8 {
                return Err(RenderError::IngredientWordDoesNotFit { title: None });
            }
            continue;
        }
        let pages = compile("right", left, size, image_height)?.pages.len();
        if pages == 1 {
            right_fit = Some(size);
            break;
        }
        if size == 8 {
            return Err(RenderError::DoesNotFit { pages, title: None });
        }
    }
    let right = right_fit.expect("method size candidates include 8 pt");
    let document = compile("both", left, right, image_height)?;
    if document.pages.len() != 1 {
        return Err(RenderError::DoesNotFit {
            pages: document.pages.len(),
            title: None,
        });
    }
    Ok((document, (left, right, image_height)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InstructionPart;

    fn fixture() -> ScaledRecipe {
        ScaledRecipe {
            id: "test".into(),
            title: "Many ingredients".into(),
            description: String::new(),
            base_servings: 2,
            servings: 2,
            tags: vec![],
            image: None,
            ingredients: vec![],
            gather_ingredients: (0..32)
                .map(|index| GatherIngredient {
                    name: format!("Ingredient {index}"),
                    quantity: "10 g".into(),
                    amount_html: String::new(),
                    note: String::new(),
                    optional: false,
                    steps: vec![1],
                })
                .collect(),
            print_method: vec![PrintStep {
                number: Some(1),
                title: None,
                parts: vec![InstructionPart::Text("Mix everything.".into())],
            }],
            instructions: vec![],
            notes: None,
            source_url: None,
            references: vec![],
        }
    }

    #[test]
    fn dense_ingredients_do_not_shrink_a_short_method() {
        let recipe = fixture();
        let (document, (left, right, _)) = render_document(&recipe, None).unwrap();
        assert_eq!(document.pages.len(), 1);
        assert!(left < 11, "ingredient panel should need a smaller size");
        assert_eq!(right, 12, "short method should retain the larger size");
    }

    #[test]
    fn image_height_is_reduced_before_ingredient_type_size() {
        let mut recipe = fixture();
        recipe.gather_ingredients.truncate(20);
        recipe.image = Some(crate::ImageReference {
            r#ref: "img_test".into(),
            url: "/images/img_test".into(),
        });
        let mut image = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(32, 24, image::Rgb([120, 80, 40]))
            .write_to(&mut image, image::ImageFormat::Jpeg)
            .unwrap();
        let (_, (left, _, height)) = render_document(&recipe, Some(image.get_ref())).unwrap();
        assert_eq!(left, 11);
        assert!(height < 60, "the image should shrink before text: {height}");
    }

    #[test]
    fn long_highlights_wrap_and_unbreakable_words_fail_cleanly() {
        let mut recipe = fixture();
        recipe.gather_ingredients.truncate(1);
        let phrase = "extra long carefully prepared fresh golden toasted aromatic seasoning blend with crushed herbs and spices";
        recipe.print_method[0].parts = vec![
            InstructionPart::Text("Add ".into()),
            InstructionPart::Ingredient(phrase.into()),
            InstructionPart::Text(" and serve.".into()),
        ];
        let pdf = render(&recipe, None).unwrap();
        let text = pdf_extract::extract_text_from_mem(&pdf.bytes).unwrap();
        assert!(text.contains("aromatic"), "{text}");
        assert!(text.contains("spices"), "{text}");
        assert!(text.contains("and serve."), "{text}");
        recipe.print_method[0].parts = vec![InstructionPart::Ingredient("W".repeat(300))];
        assert!(matches!(
            render(&recipe, None),
            Err(RenderError::IngredientWordDoesNotFit { .. })
        ));
    }
}
