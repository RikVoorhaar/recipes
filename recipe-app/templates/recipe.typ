#import sys: inputs
#let recipe = json.decode(inputs.recipe)
#let colors = ("#843c30", "#35684b", "#345b86", "#795080", "#806016", "#216b6e", "#9a465d", "#555c86")
#let step-color(number) = rgb(colors.at(calc.rem(number - 1, colors.len())))
#set page(paper: "a4", flipped: true, margin: (x: 14mm, y: 13mm))
#set text(font: "Lora", lang: "en", fill: rgb("#25251f"))
#let strong-text(value) = text(weight: "bold", stroke: 0.1pt + rgb("#25251f"), value)
#let section(title, size) = block(sticky: true)[#text(size: size * 1.3pt, weight: "bold", stroke: 0.2pt + rgb("#25251f"), title) #line(length: 100%, stroke: 0.5pt + rgb("#d8d3c8")) #v(if size >= 10 { 2.5mm } else { 1.5mm })]
#let badge(number, size) = box(fill: step-color(number), radius: 2pt, inset: (x: 2pt, y: 1pt), text(size: size * 0.9pt, fill: white, weight: "bold", stroke: 0.1pt + white, str(number)))
#let step-badge(number, size) = box(width: 6mm, height: 6mm, fill: step-color(number), radius: 2pt, align(center + horizon, text(size: size * 1.1pt, fill: white, weight: "bold", stroke: 0.1pt + white, str(number))))
#let muted-optional(value) = value.split("(optional)").map(text).join(text(fill: rgb("#62635c"), "(optional)"))
#let spaced(value) = {
  if value == " " { return h(0.45em) + text("\u{200b}") }
  let start = if value.starts-with(" ") { h(0.45em) + text("\u{200b}") } else { [] }
  let end = if value.ends-with(" ") { h(0.45em) + text("\u{200b}") } else { [] }
  start + muted-optional(value.replace(regex("^ "), "").replace(regex(" $"), "")) + end
}

#grid(columns: (1fr, 1fr), gutter: 20mm,
[
#if inputs.panel != "right" [
#let size = inputs.left-size
#set text(size: size * 1pt)
#set par(leading: size * 0.3pt, spacing: size * 0.3pt)
#context {
  let base = size * 1.8pt
  let width = measure(text(size: base, weight: "bold", recipe.title)).width
  let factor = if width > 124mm { 124mm / width } else { 1.0 }
  text(size: base * factor, weight: "bold", stroke: 0.2pt + rgb("#25251f"), recipe.title)
}
#if recipe.has_image [
  #v(4mm)
  #image("recipe-image.jpg", width: 100%, height: inputs.image-height * 1mm, fit: "cover")
]
#if recipe.description != "" [#v(2.5mm) #text(fill: rgb("#55564f"), recipe.description)]
#v(2mm) #text(size: size * 1.15pt, weight: "bold", stroke: 0.1pt + rgb("#25251f"), "Serves " + str(recipe.servings))
#v(if size >= 10 { 4mm } else { 2.5mm })
#section("Ingredients", size)
#for ingredient in recipe.ingredients [
  #grid(columns: (1fr, auto, auto), gutter: 2mm,
    [#text(weight: "semibold", ingredient.name)#if ingredient.optional [#text(fill: rgb("#62635c"), "\u{a0}(optional)")]],
    [#ingredient.quantity],
    [#for number in ingredient.steps [#badge(number, size) #h(0.5mm)]],
  )
  #if ingredient.note != "" [#text(size: size * 0.85pt, fill: rgb("#62635c"), ingredient.note)]
  #line(length: 100%, stroke: 0.35pt + rgb("#e1ded6"))
]
]
],
[
#if inputs.panel != "left" [
#let size = inputs.right-size
#set text(size: size * 1pt)
#set par(leading: size * 0.3pt, spacing: size * 0.3pt)
#let method = [
#section("Method", size)
#for step in recipe.instructions [
  #if step.number == none [
    #step.parts.map(part => if part.kind == "strong" { strong-text(part.text) } else { text(part.text) }).join()
  ] else [
    #grid(columns: (6mm, 1fr), gutter: 3mm,
      [#step-badge(step.number, size)],
      [#if step.title != none [#block(below: size * 0.5pt, sticky: true)[#text(weight: "semibold", stroke: 0.1pt + rgb("#25251f"), step.title)]]
       #step.parts.map(part => if part.kind == "ingredient" or part.kind == "optional_ingredient" {
         highlight(fill: step-color(step.number).lighten(88%), top-edge: "cap-height", bottom-edge: "baseline", text(weight: "semibold", fill: step-color(step.number), part.text))
       } else if part.kind == "strong" { strong-text(part.text) } else { spaced(part.text) }).join()],
    )
  ]
  #v(if size >= 11 and recipe.instructions.len() <= 3 { 5mm } else if size >= 10 { 3mm } else { 2mm })
]
]
#let notes = if recipe.notes != "" [#section("Notes", size) #recipe.notes] else { [] }
#context {
  let method-height = measure(block(width: 124.5mm, method)).height
  let notes-height = measure(block(width: 124.5mm, notes)).height
  method
  if recipe.notes != "" {
    v(calc.max(2mm, 180mm - method-height - notes-height))
    notes
  }
}
]
],
)
