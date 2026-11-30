//! Shared gathering list and cooking view for scaled Cooklang recipes.
use crate::{escape_html, format_quantity, method_content, normalize, ScaledRecipe};
use cooklang::{quantity::Quantity, Content, Converter, Ingredient, Item, Modifiers, Recipe};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

#[derive(Clone, serde::Serialize)]
pub(super) struct GatherIngredient {
    pub name: String,
    pub quantity: String,
    #[serde(skip)]
    pub(super) amount_html: String,
    pub note: String,
    pub optional: bool,
    pub steps: Vec<usize>,
}

#[derive(Clone, serde::Serialize)]
pub(super) struct PrintStep {
    pub number: Option<usize>,
    pub title: Option<String>,
    pub parts: Vec<crate::InstructionPart>,
}

fn join_plain_parts(parts: Vec<crate::InstructionPart>) -> Vec<crate::InstructionPart> {
    let mut joined = Vec::new();
    for part in parts {
        match (joined.last_mut(), part) {
            (Some(crate::InstructionPart::Text(previous)), crate::InstructionPart::Text(text)) => {
                previous.push_str(&text);
            }
            (_, part) => joined.push(part),
        }
    }
    joined
}

pub(super) fn print_method(
    recipe: &Recipe,
    declarations: &HashMap<usize, String>,
    instructions: &[Vec<crate::InstructionPart>],
) -> Vec<PrintStep> {
    let mut number = 0;
    method_content(recipe, !declarations.is_empty())
        .zip(instructions)
        .filter_map(|((title, content), parts)| {
            let Content::Step(step) = content else {
                return Some(PrintStep {
                    number: None,
                    title: None,
                    parts: parts.clone(),
                });
            };
            if step.items.iter().all(|item| {
                matches!(item, Item::Ingredient { .. })
                    || matches!(item, Item::Text { value } if value.trim().is_empty())
            }) {
                return None;
            }
            number += 1;
            let mut result = Vec::new();
            for (item, part) in step.items.iter().zip(parts) {
                if let Item::Ingredient { index } = item {
                    let ingredient = &recipe.ingredients[*index];
                    let phrase = ingredient
                        .quantity
                        .as_ref()
                        .map(|q| format!("{} {}", format_quantity(q), part.text()))
                        .unwrap_or_else(|| part.text().to_owned());
                    if ingredient.relation.is_intermediate_reference()
                        || (ingredient.relation.is_regular_reference()
                            && ingredient.quantity.is_none())
                    {
                        result.push(crate::InstructionPart::Text(phrase));
                    } else {
                        result.push(crate::InstructionPart::Ingredient(phrase));
                    }
                    if let Some(note) = ingredient.note.as_deref().filter(|note| !note.is_empty()) {
                        result.push(crate::InstructionPart::Text(format!(" ({note})")));
                    }
                    if ingredient.modifiers().contains(Modifiers::OPT) {
                        // Keep the label with the ingredient at a line break.
                        result.push(crate::InstructionPart::Text(
                            "\u{00a0}(optional)".to_owned(),
                        ));
                    }
                } else {
                    result.push(part.clone());
                }
            }
            Some(PrintStep {
                number: Some(number),
                title: title.map(str::to_owned),
                parts: join_plain_parts(result),
            })
        })
        .collect()
}

#[derive(Default)]
struct Gather {
    amounts: Vec<Quantity>,
    steps: Vec<usize>,
}

impl Gather {
    fn add(&mut self, amount: &Quantity, converter: &Converter) {
        for total in &mut self.amounts {
            if let Ok(sum) = total.try_add(amount, converter) {
                *total = sum;
                return;
            }
        }
        self.amounts.push(amount.clone());
    }
}

fn gather_key(
    index: usize,
    ingredients: &[Ingredient],
    declared: &HashMap<String, Option<usize>>,
) -> Option<usize> {
    let ingredient = &ingredients[index];
    if ingredient.relation.is_intermediate_reference()
        || ingredient.modifiers().contains(Modifiers::HIDDEN)
    {
        return None;
    }
    if ingredient.relation.is_regular_reference() {
        let (parent, _) = ingredient.relation.references_to()?;
        let original = &ingredients[parent];
        if ingredient.quantity.is_none() {
            // A later unmeasured use contributes a step badge, not a new
            // amount or row. Hidden origins must remain hidden.
            return (!original.modifiers().contains(Modifiers::HIDDEN)).then_some(parent);
        }
        // A note can describe a different preparation, and an optional
        // portion must not become part of a required total.
        return Some(
            if ingredient.note == original.note
                && ingredient.modifiers().contains(Modifiers::OPT)
                    == original.modifiers().contains(Modifiers::OPT)
                && !original.modifiers().contains(Modifiers::HIDDEN)
            {
                parent
            } else {
                index
            },
        );
    }
    if ingredient.quantity.is_none() && ingredient.note.is_none() {
        if let Some(Some(parent)) = declared.get(&normalize(&ingredient.name)) {
            if ingredient.modifiers().is_optional()
                == ingredients[*parent].modifiers().is_optional()
            {
                return Some(*parent);
            }
        }
    }
    Some(index)
}

pub(super) fn gather(
    recipe: &Recipe,
    declarations: &HashMap<usize, String>,
    converter: &Converter,
) -> Vec<GatherIngredient> {
    let mut declared = HashMap::new();
    for &index in declarations.keys() {
        // Duplicate declarations make an unmeasured mention ambiguous.
        declared
            .entry(normalize(&recipe.ingredients[index].name))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(index));
    }
    let keys = (0..recipe.ingredients.len())
        .map(|index| {
            if declarations.contains_key(&index) {
                Some(index)
            } else {
                gather_key(index, &recipe.ingredients, &declared)
            }
        })
        .collect::<Vec<_>>();
    let mut gather = BTreeMap::<usize, Gather>::new();
    for (ingredient, key) in recipe.ingredients.iter().zip(&keys) {
        if let Some(index) = key {
            let row = gather.entry(*index).or_default();
            if let Some(amount) = &ingredient.quantity {
                row.add(amount, converter);
            }
        }
    }
    let mut number = 0;
    for (_, content) in method_content(recipe, !declarations.is_empty()) {
        let Content::Step(step) = content else {
            continue;
        };
        if step.items.iter().all(|item| {
            matches!(item, Item::Ingredient { .. })
                || matches!(item, Item::Text { value } if value.trim().is_empty())
        }) {
            continue;
        }
        number += 1;
        for item in &step.items {
            if let Item::Ingredient { index } = item {
                if let Some(row) = keys[*index].and_then(|key| gather.get_mut(&key)) {
                    if row.steps.last() != Some(&number) {
                        row.steps.push(number);
                    }
                }
            }
        }
    }
    gather
        .into_iter()
        .map(|(key, row)| {
            let ingredient = &recipe.ingredients[key];
            let note = ingredient
                .note
                .iter()
                .chain(declarations.get(&key))
                .map(String::as_str)
                .filter(|note| !note.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let amount_html = row
                .amounts
                .iter()
                .map(|amount| {
                    let formatted = format_quantity(amount);
                    match amount.unit().and_then(|unit| {
                        formatted
                            .strip_suffix(&format!(" {unit}"))
                            .map(|value| (value, unit))
                    }) {
                        Some((value, unit)) => format!(
                            "{} <span class=\"gather-unit\">{}</span>",
                            escape_html(value),
                            escape_html(unit)
                        ),
                        None => escape_html(&formatted),
                    }
                })
                .collect::<Vec<_>>()
                .join(" + ");
            GatherIngredient {
                name: ingredient.display_name().into_owned(),
                quantity: row
                    .amounts
                    .iter()
                    .map(format_quantity)
                    .collect::<Vec<_>>()
                    .join(" + "),
                amount_html,
                note,
                optional: ingredient.modifiers().contains(Modifiers::OPT),
                steps: row.steps,
            }
        })
        .collect()
}

pub(super) fn render(
    recipe: &Recipe,
    declarations: &HashMap<usize, String>,
    view: &ScaledRecipe,
    _converter: &Converter,
) -> (String, String) {
    let mut titles = Vec::new();
    let mut method = String::new();
    let mut list_open = false;
    for ((title, content), parts) in
        method_content(recipe, !declarations.is_empty()).zip(&view.instructions)
    {
        let Content::Step(step) = content else {
            if list_open {
                method.push_str("</ol>");
                list_open = false;
            }
            for part in parts {
                let _ = write!(
                    method,
                    "<p class=\"method-note\">{}</p>",
                    escape_html(part.text())
                );
            }
            continue;
        };
        // A list with no action does not need a pretend step.
        if step.items.iter().all(|item| {
            matches!(item, Item::Ingredient { .. })
                || matches!(item, Item::Text { value } if value.trim().is_empty())
        }) {
            continue;
        }
        let number = titles.len() + 1;
        titles.push(title);
        if !list_open {
            let _ = write!(
                method,
                "<ol class=\"method-list\" start=\"{number}\" role=\"list\">"
            );
            list_open = true;
        }
        let heading_class = if title.is_some() {
            "step-heading step-heading--named"
        } else {
            "step-heading"
        };
        let _ = write!(
            method,
            "<li id=\"step-{number}\" tabindex=\"-1\" class=\"step-color-{}\"><h3 class=\"{heading_class}\"><span class=\"step-number\" aria-hidden=\"true\">{number}</span><span class=\"sr-only\">Step {number}</span>{}</h3><p>",
            (number - 1) % 8 + 1,
            title.map(|title| format!("<span class=\"sr-only\">: </span>{}", escape_html(title))).unwrap_or_default()
        );
        for (item, part) in step.items.iter().zip(parts) {
            match item {
                Item::Ingredient { index } => {
                    let ingredient = &recipe.ingredients[*index];
                    let phrase = match &ingredient.quantity {
                        Some(amount) => format!("{} {}", format_quantity(amount), part.text()),
                        None => part.text().to_owned(),
                    };
                    if ingredient.relation.is_intermediate_reference()
                        || (ingredient.relation.is_regular_reference()
                            && ingredient.quantity.is_none())
                    {
                        method.push_str(&escape_html(&phrase));
                    } else {
                        let _ = write!(
                            method,
                            "<span class=\"ingredient-name\">{}</span>",
                            escape_html(&phrase)
                        );
                    }
                    if let Some(note) = ingredient.note.as_deref().filter(|note| !note.is_empty()) {
                        let _ = write!(method, " ({})", escape_html(note));
                    }
                    if ingredient.modifiers().contains(Modifiers::OPT) {
                        method.push_str(" (optional)");
                    }
                }
                _ => method.push_str(&escape_html(part.text())),
            }
        }
        method.push_str("</p></li>");
    }
    if list_open {
        method.push_str("</ol>");
    }

    let mut ingredients = String::from("<ul class=\"ingredient-list\" role=\"list\">");
    for row in &view.gather_ingredients {
        let amounts = &row.amount_html;
        let _ = write!(
            ingredients,
            "<li><span class=\"gather-name\">{}</span> <span class=\"gather-amount\">{}</span>",
            escape_html(&row.name),
            amounts
        );
        let notes = [
            (!row.note.is_empty()).then_some(row.note.as_str()),
            row.optional.then_some("optional"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        if !notes.is_empty() {
            let _ = write!(
                ingredients,
                " <span class=\"gather-note\">{}</span>",
                escape_html(&notes)
            );
        }
        ingredients.push_str(" <span class=\"gather-steps\" aria-label=\"Used in steps\">");
        if !row.steps.is_empty() {
            for (index, number) in row.steps.iter().enumerate() {
                if index > 0 {
                    ingredients.push(' ');
                }
                let label = match titles[*number - 1] {
                    Some(title) => format!("Step {number}: {title}"),
                    None => format!("Step {number}"),
                };
                let _ = write!(
                    ingredients,
                    "<a href=\"#step-{number}\" aria-label=\"{}\" class=\"step-color-{}\">{number}</a>",
                    escape_html(&label), (number - 1) % 8 + 1
                );
            }
        }
        ingredients.push_str("</span>");
        ingredients.push_str("</li>");
    }
    ingredients.push_str("</ul>");
    (ingredients, method)
}

#[cfg(test)]
mod tests {
    use cooklang::quantity::Number;

    #[test]
    fn print_plain_fragments_keep_their_exact_text() {
        use crate::InstructionPart::{Ingredient, Text};
        let parts = super::join_plain_parts(vec![
            Text("Add the ".into()),
            Text("onion".into()),
            Text(", garlic, ".into()),
            Text("tomato".into()),
            Text(", and ".into()),
            Ingredient("2 g salt".into()),
            Text(" to ".into()),
            Text("the pan.".into()),
        ]);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].text(), "Add the onion, garlic, tomato, and ");
        assert_eq!(parts[1].text(), "2 g salt");
        assert_eq!(parts[2].text(), " to the pan.");
    }

    #[test]
    fn decimal_display_rounds_noise_without_erasing_small_amounts() {
        assert_eq!(
            crate::format_quantity_number(&Number::Regular(7.50000000001)),
            "7.5"
        );
        assert_eq!(
            crate::format_quantity_number(&Number::Regular(0.00001)),
            "0.00001"
        );
        assert_eq!(
            crate::format_quantity_number(&Number::Fraction {
                whole: 2,
                num: 1,
                den: 3,
                err: 0.0,
            }),
            "2.3333"
        );
    }
}
