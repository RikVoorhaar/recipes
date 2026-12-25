//! Kitchen guides: reference charts shown at `/guides` and printed as PDFs.
//!
//! The content lives in `assets/guides.yaml`. The web page and the Typst
//! template draw the same data, so the two cannot disagree.
use std::sync::{LazyLock, OnceLock};

use axum::{
    extract::{Path, State},
    http::header::{CONTENT_DISPOSITION, CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use typst::{
    foundations::{Dict, IntoValue},
    layout::PagedDocument,
};
use typst_as_lib::TypstEngine;

use crate::{
    asset_version, escape_html, internal_error, pdf, pdf_permit, public_page, seo, ApiError,
    RecipeService, PDF_SHARE_JS,
};

const TEMPLATE: &str = include_str!("../templates/guide.typ");
/// Text sizes in points and the row spacing to try, roomiest first. Each panel
/// uses the first pair that fits.
const PRINT_SIZES: [f64; 5] = [10.5, 10.0, 9.5, 9.0, 8.5];
const PRINT_AIR: [f64; 8] = [2.4, 2.2, 2.0, 1.8, 1.6, 1.4, 1.2, 1.0];

static GUIDES: LazyLock<Vec<Guide>> = LazyLock::new(|| {
    serde_yaml::from_str(include_str!("../assets/guides.yaml")).expect("valid assets/guides.yaml")
});

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Guide {
    pub(crate) slug: String,
    title: String,
    summary: String,
    /// One entry per printed A5 panel.
    panels: Vec<Vec<Block>>,
    sources: Vec<Source>,
    /// The PDF; the content is fixed, so it is rendered once per process.
    #[serde(skip)]
    printed: OnceLock<Vec<u8>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    name: String,
    url: String,
}

#[derive(Deserialize, Serialize)]
struct Block {
    #[serde(default)]
    title: String,
    #[serde(default)]
    intro: String,
    #[serde(flatten)]
    body: Body,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Body {
    /// Slices of steak at each doneness.
    Steaks {
        items: Vec<Steak>,
    },
    /// Temperature ranges on a shared axis.
    Ranges {
        min: f64,
        max: f64,
        ticks: Vec<f64>,
        /// Explain the bar and the safe-minimum marker.
        #[serde(default)]
        legend: bool,
        rows: Vec<Range>,
    },
    /// Chocolate tempering: melt, cool, work.
    Temper {
        rows: Vec<Temper>,
    },
    /// Value and label tiles.
    Pairs {
        items: Vec<Pair>,
    },
    /// Name and value lines.
    Facts {
        items: Vec<Fact>,
    },
    /// Groups of foods with an optional storage time.
    Lists {
        groups: Vec<Group>,
    },
    /// Storage times in days on a shared logarithmic axis.
    Days {
        rows: Vec<Days>,
    },
    Notes {
        items: Vec<String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Steak {
    name: String,
    from: f64,
    to: Option<f64>,
    text: String,
    color: String,
    /// How far the centre colour reaches towards the crust, from 0 to 1.
    core: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Range {
    name: String,
    #[serde(default)]
    note: String,
    from: Option<f64>,
    to: Option<f64>,
    /// Official safe minimum.
    safe: Option<f64>,
    #[serde(default)]
    color: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Temper {
    name: String,
    melt: String,
    cool: String,
    work: String,
    limit: String,
    color: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    value: String,
    label: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Fact {
    name: String,
    value: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Group {
    title: String,
    hint: String,
    color: String,
    /// Spans the full width, with its items in two columns.
    #[serde(default)]
    wide: bool,
    items: Vec<Item>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    #[serde(default)]
    note: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Days {
    name: String,
    days: u32,
    max: Option<u32>,
    /// Shown as "up to".
    #[serde(default)]
    upto: bool,
}

fn number(value: f64) -> String {
    format!("{value}")
}

impl Steak {
    fn value(&self) -> String {
        match self.to {
            Some(to) => format!("{}–{} °C", number(self.from), number(to)),
            None => format!("{} °C or more", number(self.from)),
        }
    }

    /// A slice of steak: a dark crust around a centre that fades to brown.
    fn picture(&self, id: &str) -> String {
        let shape = "M16 10C34 1 74 0 98 9c17 6 21 22 13 34-9 13-30 13-49 16-20 3-42 6-52-8C1 38 2 17 16 10Z";
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 120 66\" aria-hidden=\"true\"><defs><radialGradient id=\"{id}\" cx=\"50%\" cy=\"50%\" r=\"62%\"><stop offset=\"{:.2}\" stop-color=\"{color}\"/><stop offset=\"1\" stop-color=\"#96694c\"/></radialGradient></defs><path d=\"{shape}\" fill=\"url(#{id})\" stroke=\"#4a2a1c\" stroke-width=\"4\" stroke-linejoin=\"round\"/><path d=\"M34 21c14-5 23 5 37 0M46 41c12-6 22 3 36-3M83 23c6 1 9 5 14 4\" fill=\"none\" stroke=\"#f6e4d6\" stroke-opacity=\".5\" stroke-width=\"2\" stroke-linecap=\"round\"/></svg>",
            self.core,
            color = self.color,
        )
    }
}

impl Range {
    fn value(&self) -> String {
        match (self.from, self.to, self.safe) {
            (Some(from), Some(to), _) => format!("{}–{} °C", number(from), number(to)),
            (Some(value), None, _) | (None, _, Some(value)) => format!("{} °C", number(value)),
            (None, _, None) => String::new(),
        }
    }
}

const DAY_TICKS: [(u32, &str); 7] = [
    (1, "1 d"),
    (3, "3 d"),
    (7, "1 wk"),
    (14, ""),
    (30, "1 mo"),
    (90, "3 mo"),
    (365, "1 yr"),
];

/// Position of a storage time on the logarithmic axis, in percent.
fn day_position(days: u32) -> f64 {
    let offset = 0.7;
    100.0 * (f64::from(days).ln() + offset) / (365f64.ln() + offset)
}

impl Days {
    fn value(&self) -> String {
        let max = self.max.unwrap_or(self.days);
        let (unit, name) = match max {
            365.. if self.days < 365 => (30, "month"),
            365.. => (365, "year"),
            30.. => (30, "month"),
            14.. => (7, "week"),
            _ => (1, "day"),
        };
        // A year is twelve months, not 365 / 30.
        let count = |days: u32| {
            if unit == 30 && days == 365 {
                12
            } else {
                days / unit
            }
        };
        let (from, to) = (count(self.days), count(max));
        let plural = if to == 1 { "" } else { "s" };
        let prefix = if self.upto { "up to " } else { "" };
        if from == to {
            format!("{prefix}{to} {name}{plural}")
        } else {
            format!("{prefix}{from}–{to} {name}{plural}")
        }
    }

    /// Short times are red, a few days amber, longer ones green.
    fn color(&self) -> &'static str {
        match self.days {
            0..=2 => "#b8433a",
            3..=7 => "#dd9c3c",
            _ => "#4b9454",
        }
    }
}

fn section(title: &str, intro: &str, class: &str, body: &str) -> String {
    let title = if title.is_empty() {
        String::new()
    } else {
        format!("<h2>{}</h2>", escape_html(title))
    };
    let intro = if intro.is_empty() {
        String::new()
    } else {
        format!("<p class=\"guide-intro\">{}</p>", escape_html(intro))
    };
    format!("<section class=\"guide-card {class}\">{title}{intro}{body}</section>")
}

/// A labelled chart row. `marks` are positioned on the plot in percent.
fn chart_row(name: &str, note: &str, marks: &str, value: &str) -> String {
    let note = if note.is_empty() {
        String::new()
    } else {
        format!(" <small>{}</small>", escape_html(note))
    };
    format!(
        "<li><span class=\"chart-name\">{}{note}</span><span class=\"chart-plot\" aria-hidden=\"true\">{marks}</span><span class=\"chart-value\">{}</span></li>",
        escape_html(name),
        escape_html(value)
    )
}

fn chart(ticks: impl Iterator<Item = (f64, String)>, rows: &str) -> String {
    let (labels, lines): (String, String) = ticks
        .map(|(at, label)| {
            (
                format!(
                    "<span style=\"left:{at:.1}%\">{}</span>",
                    escape_html(&label)
                ),
                format!("<i style=\"left:{at:.1}%\"></i>"),
            )
        })
        .unzip();
    format!("<div class=\"chart\"><div class=\"chart-axis\" aria-hidden=\"true\"><span class=\"chart-ticks\">{labels}</span></div><div class=\"chart-grid\" aria-hidden=\"true\"><span>{lines}</span></div><ul>{rows}</ul></div>")
}

impl Block {
    fn html(&self) -> String {
        let (class, body) = match &self.body {
            Body::Steaks { items } => (
                "guide-steaks",
                format!(
                    "<ul>{}</ul>",
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| format!(
                            "<li>{}<span><strong>{}</strong><small>{}</small></span><b>{}</b></li>",
                            item.picture(&format!("steak-{index}")),
                            escape_html(&item.name),
                            escape_html(&item.text),
                            escape_html(&item.value())
                        ))
                        .collect::<String>()
                ),
            ),
            Body::Ranges {
                min,
                max,
                ticks,
                legend,
                rows,
            } => {
                let at = |value: f64| 100.0 * (value - min) / (max - min);
                let rows = rows
                    .iter()
                    .map(|row| {
                        let mut marks = String::new();
                        if let Some(from) = row.from {
                            let (class, width) = match row.to {
                                Some(to) => ("chart-bar", at(to) - at(from)),
                                None => ("chart-dot", 0.0),
                            };
                            marks.push_str(&format!(
                                "<i class=\"{class}\" style=\"left:{:.1}%;width:{width:.1}%;background:{}\"></i>",
                                at(from),
                                escape_html(&row.color)
                            ));
                        }
                        if let Some(safe) = row.safe {
                            marks.push_str(&format!(
                                "<i class=\"chart-safe\" style=\"left:{:.1}%\"></i>",
                                at(safe)
                            ));
                        }
                        let safe = match (row.from, row.safe) {
                            (Some(_), Some(safe)) => {
                                format!("; official safe minimum {} °C", number(safe))
                            }
                            _ => String::new(),
                        };
                        let html = chart_row(&row.name, &row.note, &marks, &row.value());
                        html.replace(
                            "</span></li>",
                            &format!("<span class=\"sr-only\">{safe}</span></span></li>"),
                        )
                    })
                    .collect::<String>();
                let legend = if *legend {
                    "<p class=\"chart-legend\"><span><i class=\"chart-bar\"></i> Best to eat, peak temperature</span><span><i class=\"chart-safe\"></i> Official safe minimum</span></p>"
                } else {
                    ""
                };
                let ticks = ticks.iter().map(|tick| (at(*tick), number(*tick)));
                ("guide-chart", format!("{legend}{}", chart(ticks, &rows)))
            }
            Body::Days { rows } => {
                let rows = rows
                    .iter()
                    .map(|row| {
                        let max = row.max.unwrap_or(row.days);
                        let marks = format!(
                            "<i class=\"chart-bar is-possible\" style=\"left:0;width:{:.1}%;background:{color}\"></i><i class=\"chart-bar\" style=\"left:0;width:{:.1}%;background:{color}\"></i>",
                            day_position(max),
                            day_position(row.days),
                            color = row.color()
                        );
                        chart_row(&row.name, "", &marks, &row.value())
                    })
                    .collect::<String>();
                let ticks = DAY_TICKS
                    .iter()
                    .map(|(days, label)| (day_position(*days), (*label).to_owned()));
                ("guide-chart guide-days", chart(ticks, &rows))
            }
            Body::Temper { rows } => {
                let rows = rows
                    .iter()
                    .map(|row| {
                        format!(
                            "<tr><th scope=\"row\"><i class=\"temper-chip\" style=\"background:{}\"></i>{}</th><td>{} °C</td><td>{} °C</td><td><strong>{} °C</strong></td><td>{} °C</td></tr>",
                            escape_html(&row.color),
                            escape_html(&row.name),
                            escape_html(&row.melt),
                            escape_html(&row.cool),
                            escape_html(&row.work),
                            escape_html(&row.limit)
                        )
                    })
                    .collect::<String>();
                (
                    "guide-temper",
                    format!("<table><thead><tr class=\"temper-curve\" aria-hidden=\"true\"><td></td><td colspan=\"3\">{TEMPER_CURVE}</td><td></td></tr><tr><td></td><th scope=\"col\">Melt</th><th scope=\"col\">Cool</th><th scope=\"col\">Work</th><th scope=\"col\">Never above</th></tr></thead><tbody>{rows}</tbody></table>"),
                )
            }
            Body::Pairs { items } => (
                "guide-pairs",
                format!(
                    "<ul>{}</ul>",
                    items
                        .iter()
                        .map(|item| format!(
                            "<li><strong>{}</strong><span>{}</span></li>",
                            escape_html(&item.value),
                            escape_html(&item.label)
                        ))
                        .collect::<String>()
                ),
            ),
            Body::Facts { items } => (
                "guide-facts",
                format!(
                    "<dl>{}</dl>",
                    items
                        .iter()
                        .map(|item| format!(
                            "<div><dt>{}</dt><dd>{}</dd></div>",
                            escape_html(&item.name),
                            escape_html(&item.value)
                        ))
                        .collect::<String>()
                ),
            ),
            Body::Lists { groups } => {
                return groups
                    .iter()
                    .map(|group| {
                        let items = group
                            .items
                            .iter()
                            .map(|item| {
                                format!(
                                    "<li><span>{}</span><small>{}</small></li>",
                                    escape_html(&item.name),
                                    escape_html(&item.note)
                                )
                            })
                            .collect::<String>();
                        format!(
                            "<section class=\"guide-card guide-list{}\" style=\"--tone:{}\"><h2>{}</h2><p class=\"guide-intro\">{}</p><ul>{items}</ul></section>",
                            if group.wide { " is-wide" } else { "" },
                            escape_html(&group.color),
                            escape_html(&group.title),
                            escape_html(&group.hint)
                        )
                    })
                    .collect();
            }
            Body::Notes { items } => (
                "guide-notes",
                items
                    .iter()
                    .map(|item| format!("<p>{}</p>", escape_html(item)))
                    .collect(),
            ),
        };
        section(&self.title, &self.intro, class, &body)
    }
}

/// The tempering curve above the Melt, Cool and Work columns.
const TEMPER_CURVE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 300 44\" preserveAspectRatio=\"none\"><path d=\"M4 40C18 40 24 8 50 8S120 36 150 36s70-13 100-13h46\" fill=\"none\" stroke=\"#9a6a45\" stroke-width=\"3\" stroke-linecap=\"round\"/><circle cx=\"50\" cy=\"8\" r=\"5\" fill=\"#d0643a\"/><circle cx=\"150\" cy=\"36\" r=\"5\" fill=\"#3f78b5\"/><circle cx=\"250\" cy=\"23\" r=\"5\" fill=\"#4b9454\"/></svg>";

impl Guide {
    fn find(slug: &str) -> Result<&'static Guide, ApiError> {
        GUIDES
            .iter()
            .find(|guide| guide.slug == slug)
            .ok_or_else(|| ApiError::new("not_found", "Guide not found"))
    }

    pub(crate) fn path(&self) -> String {
        format!("/guides/{}", self.slug)
    }

    fn paper(&self) -> &'static str {
        if self.panels.len() == 1 {
            "A5"
        } else {
            "A4, folds to A5"
        }
    }

    /// The data for the print template, with everything computed in Rust.
    fn print_data(&self) -> serde_json::Value {
        let mut data = serde_json::to_value(self).expect("serialize guide");
        for (panel, blocks) in self.panels.iter().enumerate() {
            for (index, block) in blocks.iter().enumerate() {
                let target = &mut data["panels"][panel][index];
                match &block.body {
                    Body::Steaks { items } => {
                        for (row, item) in items.iter().enumerate() {
                            target["items"][row]["value"] = item.value().into();
                            target["items"][row]["picture"] = item.picture("steak").into();
                        }
                    }
                    Body::Ranges { rows, .. } => {
                        for (row, item) in rows.iter().enumerate() {
                            target["rows"][row]["value"] = item.value().into();
                        }
                    }
                    Body::Days { rows } => {
                        for (row, item) in rows.iter().enumerate() {
                            let max = item.max.unwrap_or(item.days);
                            target["rows"][row]["value"] = item.value().into();
                            target["rows"][row]["color"] = item.color().into();
                            target["rows"][row]["at"] = day_position(item.days).into();
                            target["rows"][row]["possible"] = day_position(max).into();
                        }
                        target["ticks"] = DAY_TICKS
                            .iter()
                            .map(|(days, label)| {
                                serde_json::json!({"at": day_position(*days), "label": label})
                            })
                            .collect();
                    }
                    Body::Temper { .. } => target["curve"] = TEMPER_CURVE.into(),
                    _ => {}
                }
            }
        }
        data
    }

    /// Render the guide on one sheet, filling each panel as well as possible.
    fn render(&self) -> Result<Vec<u8>, String> {
        let engine = TypstEngine::builder()
            .main_file(TEMPLATE)
            .fonts([pdf::LORA])
            .build();
        let data = self.print_data().to_string();
        // `only` lays out a single panel, to measure whether it fits.
        let compile = |layout: &[(f64, f64)], only: Option<usize>| {
            let mut inputs = Dict::new();
            inputs.insert("guide".into(), data.clone().into_value());
            let layout = serde_json::to_string(layout).expect("serialize layout");
            inputs.insert("layout".into(), layout.into_value());
            let only = only.map_or(-1, |panel| panel as i64);
            inputs.insert("only".into(), only.into_value());
            engine
                .compile_with_input::<_, PagedDocument>(inputs)
                .output
                .map_err(|error| error.to_string())
        };
        let mut layout = vec![(0.0, 0.0); self.panels.len()];
        for panel in 0..self.panels.len() {
            let mut fits = false;
            for (size, air) in PRINT_SIZES
                .into_iter()
                .flat_map(|size| PRINT_AIR.map(|air| (size, air)))
            {
                layout[panel] = (size, air);
                if compile(&layout, Some(panel))?.pages.len() == 1 {
                    fits = true;
                    break;
                }
            }
            if !fits {
                return Err(format!("guide {} does not fit on one sheet", self.slug));
            }
        }
        typst_pdf::pdf(&compile(&layout, None)?, &Default::default())
            .map_err(|error| format!("{error:?}"))
    }
}

/// Opens the share sheet for the `data-print` links.
fn print_script() -> String {
    format!(
        "<script src=\"/assets/pdf-share.js?v={}\" defer></script>",
        asset_version(PDF_SHARE_JS)
    )
}

pub(crate) fn all() -> &'static [Guide] {
    &GUIDES
}

pub(crate) async fn public_guides(State(state): State<RecipeService>) -> Response {
    let cards = all()
        .iter()
        .map(|guide| {
            format!(
                "<li class=\"guide-link\"><h2><a href=\"{path}\">{}</a></h2><p>{}</p><p class=\"guide-print\"><a data-print target=\"_blank\" rel=\"noopener\" href=\"{path}.pdf\">Print</a> · {}</p></li>",
                escape_html(&guide.title),
                escape_html(&guide.summary),
                guide.paper(),
                path = guide.path(),
            )
        })
        .collect::<String>();
    let content = format!("<div class=\"guides-page\"><div class=\"results-head\"><h1 class=\"collection-title\">Kitchen guides</h1></div><ul class=\"guide-index\">{cards}</ul></div>{}", print_script());
    let meta = seo::PageMeta::new(
        "Kitchen guides",
        "Printable kitchen charts: doneness and key temperatures, where to store fruit and vegetables, and how long food keeps in the fridge.",
        "/guides",
    );
    public_page(&state, meta, &content)
}

pub(crate) async fn public_guide(
    State(state): State<RecipeService>,
    Path(segment): Path<String>,
) -> Result<Response, ApiError> {
    if let Some(slug) = segment.strip_suffix(".pdf") {
        return guide_pdf(Guide::find(slug)?).await;
    }
    let guide = Guide::find(&segment)?;
    let panels = guide
        .panels
        .iter()
        .map(|blocks| {
            let blocks = blocks.iter().map(Block::html).collect::<String>();
            format!("<div class=\"guide-panel\">{blocks}</div>")
        })
        .collect::<String>();
    let sources = guide
        .sources
        .iter()
        .map(|source| {
            format!(
                "<li><a rel=\"noopener noreferrer\" href=\"{}\">{}</a></li>",
                escape_html(&source.url),
                escape_html(&source.name)
            )
        })
        .collect::<String>();
    let content = format!(
        "<article class=\"guide-page{}\"><p class=\"guide-back\"><a href=\"/guides\">← Kitchen guides</a></p><div class=\"results-head\"><h1 class=\"collection-title\">{}</h1><a class=\"button button-secondary\" data-print target=\"_blank\" rel=\"noopener\" href=\"{}.pdf\">Print ({})</a></div><p class=\"guide-summary\">{}</p><div class=\"guide-panels\">{panels}</div><section class=\"guide-sources\"><h2>Sources</h2><ul>{sources}</ul></section></article>{}",
        if guide.panels.len() == 1 { " is-single" } else { "" },
        escape_html(&guide.title),
        guide.path(),
        guide.paper(),
        escape_html(&guide.summary),
        print_script(),
    );
    let meta = seo::PageMeta::new(&guide.title, &guide.summary, &guide.path());
    Ok(public_page(&state, meta, &content))
}

async fn guide_pdf(guide: &'static Guide) -> Result<Response, ApiError> {
    let bytes = match guide.printed.get() {
        Some(bytes) => bytes,
        None => {
            let permit = pdf_permit().await?;
            let bytes = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                guide.render()
            })
            .await
            .map_err(internal_error)?
            .map_err(internal_error)?;
            guide.printed.get_or_init(|| bytes)
        }
    };
    Ok((
        [
            (CONTENT_TYPE, "application/pdf".to_owned()),
            (
                CONTENT_DISPOSITION,
                format!(
                    "inline; filename=\"{0}.pdf\"; filename*=UTF-8''{0}.pdf",
                    guide.slug
                ),
            ),
        ],
        bytes.as_slice(),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_guide_prints_on_one_sheet_of_the_right_size() {
        for guide in all() {
            let bytes = guide.render().unwrap();
            let document = lopdf::Document::load_mem(&bytes).unwrap();
            let pages = document.get_pages();
            assert_eq!(pages.len(), 1, "{}", guide.slug);
            let page = document.get_dictionary(pages[&1]).unwrap();
            let size: Vec<i64> = page
                .get(b"MediaBox")
                .and_then(lopdf::Object::as_array)
                .unwrap()
                .iter()
                .map(|value| value.as_float().unwrap().round() as i64)
                .collect();
            let expected = if guide.panels.len() == 1 {
                [0, 0, 420, 595] // A5 portrait
            } else {
                [0, 0, 842, 595] // A4 landscape
            };
            assert_eq!(size, expected, "{}", guide.slug);
        }
    }

    #[test]
    fn values_are_plausible_and_celsius_only() {
        let text = include_str!("../assets/guides.yaml");
        assert!(!text.contains("°F") && !text.to_lowercase().contains("fahrenheit"));
        for block in all().iter().flat_map(|guide| guide.panels.iter().flatten()) {
            match &block.body {
                Body::Ranges { min, max, rows, .. } => {
                    for row in rows {
                        assert!(row.from.is_some() || row.safe.is_some(), "{}", row.name);
                        assert!(row.from.is_none() || !row.color.is_empty(), "{}", row.name);
                        for value in [row.from, row.to, row.safe].into_iter().flatten() {
                            assert!((*min..=*max).contains(&value), "{}", row.name);
                        }
                        assert!(row.to.is_none_or(|to| Some(to) > row.from), "{}", row.name);
                    }
                }
                Body::Days { rows } => {
                    for row in rows {
                        assert!(row.max.is_none_or(|max| max > row.days), "{}", row.name);
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn storage_times_read_naturally() {
        let label = |days, max, upto| {
            Days {
                name: String::new(),
                days,
                max,
                upto,
            }
            .value()
        };
        assert_eq!(label(1, None, false), "1 day");
        assert_eq!(label(5, Some(7), false), "5–7 days");
        assert_eq!(label(28, None, false), "4 weeks");
        assert_eq!(label(30, None, false), "1 month");
        assert_eq!(label(270, Some(365), false), "9–12 months");
        assert_eq!(label(365, None, true), "up to 1 year");
    }
}
