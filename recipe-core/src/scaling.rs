use crate::{
    format_quantity, leading_declaration_block, method_content, normalize, recipe_web,
    ImageReference, InstructionPart, ScaledIngredient, ScaledRecipe,
};
use cooklang::CooklangParser;
use std::collections::{HashMap, HashSet};

pub struct ScaleInput<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub base_servings: u32,
    pub tags_json: &'a str,
    pub image: Option<ImageReference>,
    pub body: &'a str,
    pub notes: Option<String>,
    pub source_url: Option<String>,
    pub references_json: &'a str,
}

#[derive(Debug)]
pub enum ScaleError {
    InvalidServings,
    InvalidCooklang,
    InvalidReferences(serde_json::Error),
}

pub fn scaled_view_with<T>(
    parser: &CooklangParser,
    input: ScaleInput<'_>,
    target: u32,
    render: impl FnOnce(&cooklang::Recipe, &HashMap<usize, String>, &ScaledRecipe) -> T,
) -> Result<(ScaledRecipe, T), ScaleError> {
    if target == 0 || target > 1000 {
        return Err(ScaleError::InvalidServings);
    }
    let mut recipe = parser
        .parse(input.body)
        .into_output()
        .ok_or(ScaleError::InvalidCooklang)?;
    if target != input.base_servings {
        recipe.scale(
            target as f64 / input.base_servings as f64,
            parser.converter(),
        );
    }
    let declaration_notes =
        leading_declaration_block(parser, input.body, &recipe).unwrap_or_default();
    let declared_names = declaration_notes
        .keys()
        .filter_map(|index| recipe.ingredients.get(*index))
        .map(|ingredient| {
            (
                normalize(&ingredient.display_name()),
                ingredient.modifiers().is_optional(),
            )
        })
        .collect::<HashSet<_>>();
    let ingredients = recipe
        .ingredients
        .iter()
        .enumerate()
        .filter_map(|(index, ingredient)| {
            if ingredient.quantity.is_none()
                && ingredient.note.as_deref().is_none_or(str::is_empty)
                && !declaration_notes.contains_key(&index)
                && declared_names.contains(&(
                    normalize(&ingredient.display_name()),
                    ingredient.modifiers().is_optional(),
                ))
            {
                return None;
            }
            let name = ingredient.display_name().into_owned();
            let note = match (
                ingredient.note.as_deref(),
                declaration_notes
                    .get(&index)
                    .filter(|note| !note.is_empty())
                    .map(String::as_str),
            ) {
                (Some(existing), Some(declaration)) if !existing.is_empty() => {
                    Some(format!("{existing}; {declaration}"))
                }
                (Some(existing), _) if !existing.is_empty() => Some(existing.to_owned()),
                (_, Some(declaration)) => Some(declaration.to_owned()),
                _ => None,
            };
            Some(ScaledIngredient {
                name,
                quantity: ingredient.quantity.as_ref().map(format_quantity),
                note,
                optional: ingredient.modifiers().is_optional(),
            })
        })
        .collect();
    let instructions: Vec<Vec<InstructionPart>> =
        method_content(&recipe, !declaration_notes.is_empty())
            .map(|(_, content)| match content {
                cooklang::Content::Step(step) => step
                    .items
                    .iter()
                    .map(|item| match item {
                        cooklang::Item::Text { value } => InstructionPart::Text(value.clone()),
                        cooklang::Item::Ingredient { index } => {
                            let ingredient = &recipe.ingredients[*index];
                            let name = ingredient.display_name().into_owned();
                            if ingredient.modifiers().is_optional() {
                                InstructionPart::OptionalIngredient(name)
                            } else {
                                InstructionPart::Ingredient(name)
                            }
                        }
                        cooklang::Item::Cookware { index } => {
                            InstructionPart::Text(recipe.cookware[*index].name.clone())
                        }
                        cooklang::Item::Timer { index } => {
                            let timer = &recipe.timers[*index];
                            InstructionPart::Text(match (&timer.name, &timer.quantity) {
                                (Some(name), Some(quantity)) => {
                                    format!("{name} ({})", format_quantity(quantity))
                                }
                                (Some(name), None) => name.clone(),
                                (None, Some(quantity)) => format_quantity(quantity),
                                (None, None) => String::new(),
                            })
                        }
                        cooklang::Item::InlineQuantity { index } => InstructionPart::Text(
                            format_quantity(&recipe.inline_quantities[*index]),
                        ),
                    })
                    .collect(),
                cooklang::Content::Text(value) => vec![InstructionPart::Text(value.clone())],
            })
            .collect();
    let view = ScaledRecipe {
        id: input.id.to_owned(),
        title: input.title.to_owned(),
        description: input.description.to_owned(),
        base_servings: input.base_servings,
        servings: target,
        tags: serde_json::from_str(input.tags_json).unwrap_or_default(),
        image: input.image,
        ingredients,
        gather_ingredients: recipe_web::gather(&recipe, &declaration_notes, parser.converter()),
        print_method: recipe_web::print_method(&recipe, &declaration_notes, &instructions),
        instructions,
        notes: input.notes,
        source_url: input.source_url,
        references: serde_json::from_str(input.references_json)
            .map_err(ScaleError::InvalidReferences)?,
    };
    let extra = render(&recipe, &declaration_notes, &view);
    Ok((view, extra))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> ScaleInput<'static> {
        ScaleInput {
            id: "recipe",
            title: "Soup",
            description: "",
            base_servings: 2,
            tags_json: "[]",
            image: None,
            body: "@onion{1}, diced\n@carrot{2}, sliced\n\nCook @onion{} and @carrot{}.",
            notes: None,
            source_url: None,
            references_json: "[]",
        }
    }

    #[test]
    fn produces_scaled_view_and_print_data_from_cooklang() {
        let (view, ()) =
            scaled_view_with(&CooklangParser::extended(), input(), 4, |_, _, _| ()).unwrap();
        assert_eq!(view.servings, 4);
        assert_eq!(view.gather_ingredients.len(), 2);
        assert_eq!(view.gather_ingredients[0].quantity, "2");
        assert_eq!(view.gather_ingredients[0].note, "diced");
        assert_eq!(view.print_method.len(), 1);
        assert_eq!(
            view.instructions[0]
                .iter()
                .map(InstructionPart::text)
                .collect::<String>(),
            "Cook onion and carrot."
        );
    }

    #[test]
    fn rejects_invalid_target() {
        assert!(matches!(
            scaled_view_with(&CooklangParser::extended(), input(), 0, |_, _, _| ()),
            Err(ScaleError::InvalidServings)
        ));
    }
}
