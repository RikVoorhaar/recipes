use crate::{
    recipe_web::{GatherIngredient, PrintStep},
    ScaledRecipe,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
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
// Page counts do not detect text extending beyond a column. Measure unbreakable
// runs at the actual panel sizes, including the space occupied by auto columns.
const TEXT_CHECK: &str = r#"
#import sys: inputs
#set text(font: "Lora")
#context {
  let recipe = json.decode(inputs.recipe)
  let size = inputs.font-size * 1pt
  let too-wide = false
  let check(value, width, scale: 1.0, weight: "regular") = {
    value.split(regex("[ \t\r\n]+")).any(word =>
      measure(text(size: size * scale, weight: weight, word)).width > width)
  }
  if inputs.panel == "left" {
    too-wide = too-wide or check(recipe.description, 124.5mm)
    for ingredient in recipe.ingredients {
      let quantity-width = measure(text(size: size, ingredient.quantity)).width
      let badges-width = 0pt
      for number in ingredient.steps {
        badges-width += measure(text(size: size * 0.9, weight: "bold", str(number))).width + 4pt + 0.5mm
      }
      let name-width = 124.5mm - 4mm - quantity-width - badges-width
      too-wide = too-wide or name-width < 0pt
      let name = ingredient.name + if ingredient.optional { "\u{a0}(optional)" } else { "" }
      too-wide = too-wide or check(name, name-width, weight: "semibold")
      too-wide = too-wide or check(ingredient.quantity, 124.5mm - 4mm - badges-width)
      too-wide = too-wide or check(ingredient.note, 124.5mm, scale: 0.85)
    }
  } else {
    too-wide = too-wide or check(recipe.notes, 124.5mm)
    for step in recipe.instructions {
      let width = if step.number == none { 124.5mm } else { 115.5mm }
      if step.title != none { too-wide = too-wide or check(step.title, width, weight: "semibold") }
      // Adjacent fragments can form one unbreakable word.
      too-wide = too-wide or check(step.parts.map(part => part.text).join(), width, weight: "semibold")
    }
  }
  [x]
  if too-wide { pagebreak(); [x] }
}
"#;
const LORA: &[u8] = include_bytes!("../assets/Lora.ttf");
const FIT_SIZES: [u8; 4] = [11, 10, 9, 8];
const METHOD_SIZES: [u8; 5] = [12, 11, 10, 9, 8];
const IMAGE_HEIGHTS: [u8; 6] = [60, 54, 48, 42, 36, 30];

#[derive(Debug)]
pub(super) enum RenderError {
    CollectionTooLarge,
    DoesNotFit { pages: usize, title: Option<String> },
    TitleDoesNotFit { title: Option<String> },
    IngredientWordDoesNotFit { title: Option<String> },
    TextDoesNotFit { title: Option<String> },
    Compile(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CollectionTooLarge => write!(f, "Selected recipe PDFs exceed the export size limit"),
            Self::DoesNotFit { pages, .. } => write!(
                f,
                "Recipe does not fit on one landscape A4 page at the minimum font size of 8 pt ({pages} pages)"
            ),
            Self::Compile(message) => write!(f, "Recipe PDF compilation failed: {message}"),
            Self::TitleDoesNotFit { .. } => write!(f, "Recipe title does not fit on one line at the minimum font size of 9 pt"),
            Self::IngredientWordDoesNotFit { .. } => write!(f, "An ingredient word is too wide to fit in the method panel at 8 pt"),
            Self::TextDoesNotFit { .. } => write!(f, "Recipe text is too wide to fit at 8 pt"),
        }
    }
}

#[derive(Debug)]
pub(super) struct RenderedPdf {
    pub bytes: Vec<u8>,
    pub font_size_pt: u8,
}

// Disposable, versioned cache. Cache keys are hashes, never untrusted path parts.
pub(super) struct PdfCache {
    memory: Mutex<MemoryCache>,
    directory: Option<PathBuf>,
    storage_unavailable: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
struct MemoryCache {
    entries: HashMap<String, CachedPdf>,
    bytes: usize,
}

const MAX_MEMORY_CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_MEMORY_CACHE_ENTRIES: usize = 256;

struct CachedPdf {
    bytes: Arc<Vec<u8>>,
    persisted: bool,
}

const CACHE_CHECKSUM_MARKER: &[u8] = b"\n% recipe-pdf-sha256:";

impl PdfCache {
    pub fn new(root: Option<PathBuf>, version: &str) -> Self {
        let version_key = format!("{:x}", Sha256::digest(version.as_bytes()));
        Self {
            memory: Mutex::new(MemoryCache::default()),
            directory: root.map(|root| root.join("recipe-pdf").join(version_key)),
            storage_unavailable: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn path(&self, revision: &str) -> Option<PathBuf> {
        let key = format!("{:x}", Sha256::digest(revision.as_bytes()));
        self.directory
            .as_ref()
            .map(|directory| directory.join(format!("{key}.pdf")))
    }

    pub fn get(&self, revision: &str) -> Option<Arc<Vec<u8>>> {
        if let Some(entry) = self.memory.lock().unwrap().entries.get(revision) {
            return Some(entry.bytes.clone());
        }
        let cached = std::fs::read(self.path(revision)?).ok()?;
        let suffix_len = CACHE_CHECKSUM_MARKER.len() + 64 + 1;
        let split = cached.len().checked_sub(suffix_len)?;
        let (bytes, suffix) = cached.split_at(split);
        if !suffix.starts_with(CACHE_CHECKSUM_MARKER)
            || suffix.last() != Some(&b'\n')
            || suffix[CACHE_CHECKSUM_MARKER.len()..suffix.len() - 1]
                != format!("{:x}", Sha256::digest(bytes)).as_bytes()[..]
        {
            return None;
        }
        // A partial or damaged cache file is a miss, never a broken download.
        let document = lopdf::Document::load_mem(bytes).ok()?;
        if document.get_pages().len() != 1 {
            return None;
        }
        Some(self.remember(revision, Arc::new(bytes.to_vec()), true))
    }

    fn remember(&self, revision: &str, bytes: Arc<Vec<u8>>, persisted: bool) -> Arc<Vec<u8>> {
        let mut cache = self.memory.lock().unwrap();
        if let Some(entry) = cache.entries.get_mut(revision) {
            entry.persisted |= persisted;
            return entry.bytes.clone();
        }
        if bytes.len() > MAX_MEMORY_CACHE_BYTES {
            return bytes;
        }
        if cache.entries.len() >= MAX_MEMORY_CACHE_ENTRIES
            || cache.bytes > MAX_MEMORY_CACHE_BYTES - bytes.len()
        {
            cache.entries.clear();
            cache.bytes = 0;
        }
        cache.bytes += bytes.len();
        cache.entries.insert(
            revision.to_owned(),
            CachedPdf {
                bytes: bytes.clone(),
                persisted,
            },
        );
        bytes
    }

    // A memory hit can still require a retry of a failed disk write.
    pub fn warm_cached(&self, revision: &str) -> Option<bool> {
        let bytes = self.get(revision)?;
        if self
            .memory
            .lock()
            .unwrap()
            .entries
            .get(revision)
            .is_some_and(|entry| entry.persisted)
        {
            return Some(true);
        }
        match self.store(revision, &bytes) {
            Ok(()) => {
                self.remember(revision, bytes, true);
                Some(true)
            }
            Err(error) => {
                tracing::warn!(%error, "could not persist recipe PDF cache");
                Some(false)
            }
        }
    }

    fn store(&self, revision: &str, bytes: &[u8]) -> std::io::Result<()> {
        let result = self.store_inner(revision, bytes);
        self.storage_unavailable
            .store(result.is_err(), std::sync::atomic::Ordering::Relaxed);
        result
    }

    fn store_inner(&self, revision: &str, bytes: &[u8]) -> std::io::Result<()> {
        let Some(path) = self.path(revision) else {
            return Ok(());
        };
        let directory = path.parent().expect("cache path has a parent");
        std::fs::create_dir_all(directory)?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        temporary.write_all(bytes)?;
        temporary.write_all(CACHE_CHECKSUM_MARKER)?;
        writeln!(temporary, "{:x}", Sha256::digest(bytes))?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    // Probe only after a failed write; avoid re-rendering a whole library on
    // every retry while the derived-cache filesystem remains unavailable.
    pub fn storage_ready(&self) -> bool {
        use std::sync::atomic::Ordering;
        if !self.storage_unavailable.load(Ordering::Relaxed) {
            return true;
        }
        let Some(directory) = &self.directory else {
            return true;
        };
        let result = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(directory)?;
            let mut probe = tempfile::NamedTempFile::new_in(directory)?;
            probe.write_all(b"probe")?;
            let target = tempfile::NamedTempFile::new_in(directory)?;
            probe.persist(target.path()).map_err(|error| error.error)?;
            Ok(())
        })();
        if result.is_ok() {
            self.storage_unavailable.store(false, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub fn clear_memory(&self) {
        *self.memory.lock().unwrap() = MemoryCache::default();
    }

    pub fn render(
        &self,
        revision: &str,
        recipe: &ScaledRecipe,
        image: Option<&[u8]>,
    ) -> Result<Arc<Vec<u8>>, RenderError> {
        self.render_inner(revision, recipe, image)
            .map(|(bytes, _)| bytes)
    }

    pub fn warm(
        &self,
        revision: &str,
        recipe: &ScaledRecipe,
        image: Option<&[u8]>,
    ) -> Result<bool, RenderError> {
        self.render_inner(revision, recipe, image)
            .map(|(_, stored)| stored)
    }

    fn render_inner(
        &self,
        revision: &str,
        recipe: &ScaledRecipe,
        image: Option<&[u8]>,
    ) -> Result<(Arc<Vec<u8>>, bool), RenderError> {
        if let Some(pdf) = self.get(revision) {
            let stored = self.warm_cached(revision).unwrap_or(false);
            return Ok((pdf, stored));
        }
        let bytes = Arc::new(render(recipe, image)?.bytes);
        if let Err(error) = self.store(revision, &bytes) {
            tracing::warn!(%error, "could not persist recipe PDF cache");
            return Ok((self.remember(revision, bytes, false), false));
        }
        Ok((self.remember(revision, bytes, true), true))
    }
}

#[cfg(test)]
mod cache_tests {
    use super::{PdfCache, RenderError};
    use lopdf::{dictionary, Document, Object};

    fn sample_pdf() -> Vec<u8> {
        let mut document = Document::with_version("1.7");
        let pages = document.new_object_id();
        let page = document.add_object(dictionary! { "Type" => "Page", "Parent" => pages });
        document.objects.insert(
            pages,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
            }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn memory_cache_enforces_byte_and_entry_limits() {
        use super::{MAX_MEMORY_CACHE_BYTES, MAX_MEMORY_CACHE_ENTRIES};
        let cache = PdfCache::new(None, "test");
        let large = std::sync::Arc::new(vec![0; MAX_MEMORY_CACHE_BYTES / 2 + 1]);
        cache.remember("one", large.clone(), true);
        cache.remember("two", large, true);
        let memory = cache.memory.lock().unwrap();
        assert!(memory.bytes <= MAX_MEMORY_CACHE_BYTES);
        assert!(!memory.entries.contains_key("one"));
        assert!(memory.entries.contains_key("two"));
        drop(memory);
        let oversized = std::sync::Arc::new(vec![0; MAX_MEMORY_CACHE_BYTES + 1]);
        cache.remember("oversized", oversized, true);
        assert!(!cache
            .memory
            .lock()
            .unwrap()
            .entries
            .contains_key("oversized"));
        for i in 0..=MAX_MEMORY_CACHE_ENTRIES {
            cache.remember(&format!("small-{i}"), std::sync::Arc::new(vec![0]), true);
        }
        let memory = cache.memory.lock().unwrap();
        assert!(memory.entries.len() <= MAX_MEMORY_CACHE_ENTRIES);
        assert!(memory.bytes <= MAX_MEMORY_CACHE_BYTES);
    }

    #[test]
    fn cache_survives_restart_and_is_scoped_to_version_and_revision() {
        let root = tempfile::tempdir().unwrap();
        let bytes = sample_pdf();
        let first = PdfCache::new(Some(root.path().to_path_buf()), "v1.2.3");
        first.store("revision-1", &bytes).unwrap();
        let restarted = PdfCache::new(Some(root.path().to_path_buf()), "v1.2.3");
        assert_eq!(restarted.get("revision-1").unwrap().as_slice(), bytes);
        assert!(restarted.get("revision-2").is_none());
        let upgraded = PdfCache::new(Some(root.path().to_path_buf()), "v1.2.4");
        assert!(upgraded.get("revision-1").is_none());
        assert!(first.path("../untrusted").unwrap().starts_with(root.path()));
    }

    #[test]
    fn corrupt_cache_file_is_a_miss() {
        let root = tempfile::tempdir().unwrap();
        let cache = PdfCache::new(Some(root.path().to_path_buf()), "v1.2.3");
        cache.store("revision-1", b"broken").unwrap();
        assert!(cache.get("revision-1").is_none());
        cache.store("revision-1", &sample_pdf()).unwrap();
        assert!(cache.get("revision-1").is_some());
    }

    #[test]
    fn parseable_but_modified_pdf_is_a_cache_miss() {
        let root = tempfile::tempdir().unwrap();
        let cache = PdfCache::new(Some(root.path().to_path_buf()), "v1.2.3");
        cache.store("revision-1", &sample_pdf()).unwrap();
        let path = cache.path("revision-1").unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // The PDF header remains parseable, but its stored checksum no longer matches.
        bytes[7] = b'6';
        std::fs::write(path, bytes).unwrap();
        assert!(cache.get("revision-1").is_none());
    }

    #[test]
    fn stitched_pdf_enforces_aggregate_input_and_output_limits() {
        assert!(super::add_stitch_input_size(super::MAX_STITCH_INPUT_BYTES, 1).is_err());
        assert!(super::add_stitch_input_size(usize::MAX, 1).is_err());
        let large_page = std::sync::Arc::new(vec![0; 1024 * 1024]);
        assert!(matches!(
            super::stitch(&vec![large_page; 65]),
            Err(RenderError::CollectionTooLarge)
        ));
        let pdf = std::sync::Arc::new(sample_pdf());
        assert!(matches!(
            super::stitch_with_limit(std::slice::from_ref(&pdf), 10),
            Err(RenderError::CollectionTooLarge)
        ));
        assert!(super::stitch_with_limit(&[pdf], 4096).is_ok());
    }
}

pub(super) const MAX_STITCH_INPUT_BYTES: usize = 64 * 1024 * 1024;
const MAX_STITCH_OUTPUT_BYTES: usize = 128 * 1024 * 1024;

pub(super) fn add_stitch_input_size(total: usize, next: usize) -> Result<usize, RenderError> {
    total
        .checked_add(next)
        .filter(|size| *size <= MAX_STITCH_INPUT_BYTES)
        .ok_or(RenderError::CollectionTooLarge)
}

struct LimitedPdfOutput {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl std::io::Write for LimitedPdfOutput {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() > self.limit.saturating_sub(self.bytes.len()) {
            self.exceeded = true;
            return Err(std::io::Error::other("PDF output size limit exceeded"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn stitch(pdfs: &[Arc<Vec<u8>>]) -> Result<Vec<u8>, RenderError> {
    stitch_with_limit(pdfs, MAX_STITCH_OUTPUT_BYTES)
}

fn stitch_with_limit(pdfs: &[Arc<Vec<u8>>], output_limit: usize) -> Result<Vec<u8>, RenderError> {
    use lopdf::{dictionary, Document, Object};
    pdfs.iter()
        .try_fold(0, |total, bytes| add_stitch_input_size(total, bytes.len()))?;
    let fail = |error: lopdf::Error| RenderError::Compile(error.to_string());
    let mut output = Document::with_version("1.7");
    let root_pages = output.new_object_id();
    let mut kids = Vec::new();
    let mut count = 0usize;
    for bytes in pdfs {
        let mut source = Document::load_mem(bytes).map_err(fail)?;
        source.renumber_objects_with(output.max_id + 1);
        output.max_id = source.max_id;
        count += source.get_pages().len();
        let catalog = source
            .trailer
            .get(b"Root")
            .map_err(fail)?
            .as_reference()
            .map_err(fail)?;
        let pages = source
            .get_dictionary(catalog)
            .map_err(fail)?
            .get(b"Pages")
            .map_err(fail)?
            .as_reference()
            .map_err(fail)?;
        source
            .get_object_mut(pages)
            .map_err(fail)?
            .as_dict_mut()
            .map_err(fail)?
            .set("Parent", Object::Reference(root_pages));
        kids.push(Object::Reference(pages));
        output.objects.extend(source.objects);
    }
    output.objects.insert(
        root_pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => count as i64,
        }),
    );
    let catalog = output.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_pages });
    output.trailer.set("Root", catalog);
    let mut output_bytes = LimitedPdfOutput {
        bytes: Vec::new(),
        limit: output_limit,
        exceeded: false,
    };
    if let Err(error) = output.save_to(&mut output_bytes) {
        return Err(if output_bytes.exceeded {
            RenderError::CollectionTooLarge
        } else {
            RenderError::Compile(error.to_string())
        });
    }
    Ok(output_bytes.bytes)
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
                RenderError::TextDoesNotFit { .. } => RenderError::TextDoesNotFit {
                    title: Some(recipe.title.clone()),
                },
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
    let text_engine = TypstEngine::builder()
        .main_file(TEXT_CHECK)
        .fonts([LORA])
        .build();
    let text_fits = |panel: &str, size: u8| -> Result<bool, RenderError> {
        let mut inputs = Dict::new();
        inputs.insert("recipe".into(), recipe_json.clone().into_value());
        inputs.insert("font-size".into(), f64::from(size).into_value());
        inputs.insert("panel".into(), panel.to_owned().into_value());
        let document: PagedDocument = text_engine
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
        if !text_fits("left", size)? {
            if size == 8 {
                return Err(RenderError::TextDoesNotFit { title: None });
            }
            continue;
        }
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
        if !text_fits("right", size)? {
            if size == 8 {
                return Err(RenderError::TextDoesNotFit { title: None });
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

    #[test]
    fn unbreakable_text_in_each_panel_fails_instead_of_overflowing() {
        for field in 0..7 {
            let mut recipe = fixture();
            recipe.gather_ingredients.truncate(1);
            let word = "W".repeat(300);
            match field {
                0 => recipe.description = word,
                1 => recipe.notes = Some(word),
                2 => recipe.print_method[0].parts = vec![InstructionPart::Text(word)],
                3 => recipe.gather_ingredients[0].name = word,
                4 => recipe.gather_ingredients[0].quantity = word,
                5 => recipe.gather_ingredients[0].note = word,
                _ => recipe.print_method[0].title = Some(word),
            }
            let result = render(&recipe, None);
            assert!(
                matches!(result, Err(RenderError::TextDoesNotFit { .. })),
                "field {field}: {result:?}"
            );
        }
    }
}
