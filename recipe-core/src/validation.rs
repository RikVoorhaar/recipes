use cooklang::CooklangParser;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

#[derive(Debug)]
pub enum ValidationError {
    MetadataForbidden,
    Invalid(Vec<Diagnostic>),
}

pub fn validate_body(parser: &CooklangParser, body: &str) -> Result<Vec<String>, ValidationError> {
    match parser.parse(body).into_result() {
        Ok((recipe, warnings)) => {
            if !recipe.metadata.map.is_empty() {
                return Err(ValidationError::MetadataForbidden);
            }
            Ok(warnings.warnings().map(ToString::to_string).collect())
        }
        Err(report) => {
            let diagnostics = report
                .into_vec()
                .into_iter()
                .map(|diagnostic| {
                    let offset = diagnostic
                        .labels
                        .first()
                        .map(|label| label.0.start())
                        .unwrap_or(0);
                    let prefix = body.chars().take(offset).collect::<String>();
                    Diagnostic {
                        line: prefix.matches('\n').count() + 1,
                        column: prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
                        message: diagnostic.to_string(),
                    }
                })
                .collect();
            Err(ValidationError::Invalid(diagnostics))
        }
    }
}
