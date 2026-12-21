//! The fixed list of ingredient categories, in display order.

/// A category: stable key stored in `ingredient_categories`, display label and
/// a short description used for authoring guidance.
pub(crate) struct Category {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
}

pub(crate) const CATEGORIES: &[Category] = &[
    Category {
        key: "vegetables",
        label: "Vegetables",
        hint: "fresh, frozen and tinned vegetables, alliums, chillies",
    },
    Category {
        key: "fruit",
        label: "Fruit",
        hint: "fresh and dried fruit, citrus juice and zest",
    },
    Category {
        key: "herbs",
        label: "Herbs",
        hint: "fresh and dried leafy herbs",
    },
    Category {
        key: "spices",
        label: "Spices & seasonings",
        hint: "spices, spice mixes, salt, pepper",
    },
    Category {
        key: "meat-fish",
        label: "Meat & fish",
        hint: "meat, poultry, fish and seafood",
    },
    Category {
        key: "dairy-eggs",
        label: "Dairy & eggs",
        hint: "milk, cream, butter, cheese, yoghurt, eggs",
    },
    Category {
        key: "grains",
        label: "Grains, pasta & bread",
        hint: "rice, pasta, noodles, grains, bread, biscuits",
    },
    Category {
        key: "legumes",
        label: "Legumes",
        hint: "lentils, beans, chickpeas, tofu",
    },
    Category {
        key: "nuts-seeds",
        label: "Nuts & seeds",
        hint: "nuts, seeds, nut butters and nut flours",
    },
    Category {
        key: "baking",
        label: "Baking",
        hint: "flours, sugars, leaveners, cocoa, gelatine, vanilla",
    },
    Category {
        key: "oils-vinegars",
        label: "Oils & vinegars",
        hint: "cooking oils and vinegars",
    },
    Category {
        key: "sauces",
        label: "Sauces & condiments",
        hint: "sauces, pastes, jams, chutneys, chilli oils",
    },
    Category {
        key: "liquids",
        label: "Stocks & liquids",
        hint: "water, stock, dashi, wine, coffee",
    },
];

pub(crate) fn find(key: &str) -> Option<&'static Category> {
    CATEGORIES.iter().find(|category| category.key == key)
}

/// Display position of a category key; unknown keys sort last.
pub(crate) fn position(key: &str) -> usize {
    CATEGORIES
        .iter()
        .position(|category| category.key == key)
        .unwrap_or(CATEGORIES.len())
}

/// One line per category for tool descriptions and guidelines.
pub(crate) fn describe() -> String {
    CATEGORIES
        .iter()
        .map(|category| format!("{} ({})", category.key, category.hint))
        .collect::<Vec<_>>()
        .join("; ")
}
