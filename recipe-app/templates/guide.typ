// Kitchen guides: one A5 page, or two A5 panels on a landscape A4 sheet that
// folds down the middle like the recipes. All values come from guides.yaml.
#import sys: inputs
#let guide = json.decode(inputs.guide)
// Text size and row spacing for each panel, chosen by `Guide::render`.
#let layouts = json.decode(inputs.layout)
#let air = state("air", 1.0)
#let ink = rgb("#253330")
#let muted = rgb("#52635f")
#let line-color = rgb("#d5e1de")
#let accent = rgb("#d0643a")
#let accent-text = rgb("#a3461f")
#let folded = guide.panels.len() > 1

#set page(..if folded { (paper: "a4", flipped: true, margin: (x: 14mm, y: 11mm)) } else { (paper: "a5", margin: (x: 12mm, y: 10mm)) })
#set text(font: "Lora", lang: "en", fill: ink)
#set par(leading: 0.42em, spacing: 0.5em)
#set block(spacing: 0.5em)
#let small(value, fill: muted) = text(size: 0.82em, fill: fill, value)
// The variable font has no bold instance in Typst, so thicken it as recipes do.
#let bold(value, fill: ink) = text(weight: "bold", fill: fill, stroke: 0.025em + fill, value)

#let heading-of(block-data) = {
  if block-data.title != "" {
    block(below: 0.45em, sticky: true, text(size: 1.25em, bold(block-data.title)))
  }
  if block-data.intro != "" { block(below: 0.5em, sticky: true, small(block-data.intro)) }
}

#let bar-height = 0.72em
#let row-height() = 1.12em + 0.38em * air.get()
#let name-width = 41%
#let value-width = 5.9em

#let axis(ticks) = block(below: 0.15em, sticky: true, grid(columns: (name-width, 1fr, value-width), column-gutter: 0.6em,
  [], box(width: 100%, height: 0.8em, for tick in ticks {
    place(dx: tick.at * 1% - 2em, box(width: 4em, align(center, text(size: 0.72em, fill: muted, tick.label))))
  }), []))

#let chart-row(name, note, ticks, marks, value) = context block(spacing: 0pt, stroke: (top: 0.35pt + line-color), grid(
  columns: (name-width, 1fr, value-width), column-gutter: 0.6em, align: (left + horizon, left + horizon, right + horizon),
  box({ name; if note != "" { h(0.35em); small(note) } }),
  box(width: 100%, height: row-height(), {
    for tick in ticks { place(dx: tick.at * 1%, line(angle: 90deg, length: row-height(), stroke: 0.35pt + line-color)) }
    marks
  }),
  bold(value),
))

#let safe-mark = rotate(45deg, rect(width: 0.52em, height: 0.52em, fill: ink, stroke: 0.6pt + white))

#let ranges(data) = {
  let at(value) = 100 * (value - data.min) / (data.max - data.min)
  let ticks = data.ticks.map(tick => (at: at(tick), label: str(tick)))
  if data.legend {
    small({
      box(baseline: -0.05em, rect(width: 1.5em, height: 0.6em, radius: 0.3em, fill: rgb("#c08a3e")))
      [ Best to eat, peak temperature #h(1em) ]
      box(width: 0.8em, height: 0.6em, place(center + horizon, safe-mark))
      [ Official safe minimum]
    })
  }
  axis(ticks)
  for row in data.rows {
    chart-row(row.name, row.note, ticks, {
      if row.from != none and row.to != none {
        place(left + horizon, dx: at(row.from) * 1%, rect(width: (at(row.to) - at(row.from)) * 1%, height: bar-height, radius: bar-height / 2, fill: rgb(row.color)))
      } else if row.from != none {
        place(left + horizon, dx: at(row.from) * 1% - bar-height / 2, circle(radius: bar-height / 2, fill: rgb(row.color)))
      }
      if row.safe != none { place(left + horizon, dx: at(row.safe) * 1% - 0.26em, safe-mark) }
    }, row.value)
  }
}

#let days(data) = {
  axis(data.ticks)
  for row in data.rows {
    chart-row(row.name, "", data.ticks, {
      if row.possible > row.at {
        place(left + horizon, rect(width: row.possible * 1%, height: bar-height, radius: (right: bar-height / 2), fill: rgb(row.color).lighten(55%)))
      }
      place(left + horizon, rect(width: row.at * 1%, height: bar-height, radius: (right: bar-height / 2), fill: rgb(row.color)))
    }, row.value)
  }
}

#let steaks(data) = for item in data.items {
  context block(spacing: 0pt, width: 100%, stroke: (top: 0.35pt + line-color), inset: (y: 0.15em + 0.25em * air.get()), grid(
    columns: (7em, 1fr, auto), column-gutter: 0.9em, align: horizon,
    image(bytes(item.picture), format: "svg", width: 100%),
    [#text(size: 1.1em, bold(item.name)) \ #small(item.text)],
    text(size: 1.2em, bold(item.value)),
  ))
}

#let temper(data) = {
  let columns = (4.6em, 1fr, 1fr, 1fr, 1fr)
  let head(value) = small(value)
  grid(columns: (4.6em, 3fr, 1fr), [], image(bytes(data.curve), format: "svg", width: 100%, height: 2.6em, fit: "stretch"), [])
  grid(columns: columns, align: center, inset: (y: 0.2em), [], head("Melt"), head("Cool"), head("Work"), head("Never above"))
  for row in data.rows {
    context block(spacing: 0pt, stroke: (top: 0.35pt + line-color), grid(columns: columns, align: (left + horizon, center + horizon, center + horizon, center + horizon, center + horizon), inset: (y: 0.16em + 0.2em * air.get()),
      [#box(baseline: 0.1em, rect(width: 0.8em, height: 0.8em, radius: 0.15em, fill: rgb(row.color))) #bold(row.name)],
      [#row.melt °C], [#row.cool °C], bold(row.work + " °C"), [#row.limit °C]))
  }
}

#let pairs(data) = grid(columns: data.items.map(_ => 1fr), gutter: 0.5em, ..data.items.map(item =>
  rect(width: 100%, radius: 3pt, stroke: none, fill: rgb("#e7f1ee"), inset: 0.5em, align(center, [#bold(item.value) \ #small(item.label)]))))

#let facts(data) = grid(columns: (1fr, 1fr), column-gutter: 1.4em, ..data.items.map(item =>
  context block(width: 100%, stroke: (top: 0.35pt + line-color), inset: (y: 0.1em + 0.2em * air.get()), [#item.name #h(1fr) #bold(item.value)])))

#let lists(data) = {
  let group(data) = rect(width: 100%, radius: 3pt, stroke: (top: 2.4pt + rgb(data.color), rest: 0.5pt + line-color), inset: (x: 0.7em, y: 0.6em), {
    block(below: 0.45em, [#text(size: 1.12em, bold(data.title)) #h(0.3em) #small(data.hint)])
    let entry(item) = context block(spacing: 0pt, width: 100%, stroke: (top: 0.3pt + line-color), inset: (y: 0.06em + 0.2em * air.get()), [#item.name #h(1fr) #small(item.note)])
    if data.wide {
      let half = calc.ceil(data.items.len() / 2)
      grid(columns: (1fr, 1fr), column-gutter: 1.2em, data.items.slice(0, half).map(entry).join(), data.items.slice(half).map(entry).join())
    } else { data.items.map(entry).join() }
  })
  let waiting = ()
  for item in data.groups {
    if item.wide {
      if waiting.len() > 0 { grid(columns: waiting.map(_ => 1fr), column-gutter: 0.7em, ..waiting); waiting = () }
      group(item)
    } else { waiting.push(group(item)) }
  }
  if waiting.len() > 0 { grid(columns: waiting.map(_ => 1fr), column-gutter: 0.7em, ..waiting) }
}

#let notes(data) = block(width: 100%, stroke: (left: 2pt + accent), inset: (left: 0.7em, y: 0.15em), {
  for item in data.items { block(spacing: 0.5em, small(item, fill: ink)) }
})

#let kinds = (steaks: steaks, ranges: ranges, days: days, temper: temper, pairs: pairs, facts: facts, lists: lists, notes: notes)
#let show-panel(index, before: none, after: none) = if inputs.only in (-1, index) [
  #let (size, spacing) = layouts.at(index)
  #set text(size: size * 1pt)
  #air.update(spacing)
  #before
  #for (position, data) in guide.panels.at(index).enumerate() {
    if position > 0 { context v(0.45em + 0.55em * air.get(), weak: true) }
    heading-of(data)
    (kinds.at(data.kind))(data)
  }
  #after
]

#let title = {
  block(below: 0.75em, text(size: 2em, bold(guide.title)))
  block(below: 0.7em, small(guide.summary))
  line(length: 100%, stroke: 1.6pt + accent)
  v(0.3em)
}
#let footer = text(size: 0.62em, fill: muted, [Rik’s Cookbook · Sources: #guide.sources.map(source => source.name).dedup().join("; ").])

#if folded {
  grid(columns: (1fr, 1fr), gutter: 20mm,
    show-panel(0, before: title),
    show-panel(1, after: [#v(0.8em) #footer]))
} else {
  show-panel(0, before: title, after: [#v(0.8em) #footer])
}
