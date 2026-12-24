# Font assets

## Lora (body text and PDFs)

`Lora.ttf` is the Lora variable font from the Google Fonts repository:

- Source: `ofl/lora/Lora[wght].ttf`
- Source revision: `b4c417dfee46b06751f094f0362b2d7a7e8c5eb3`
- License: SIL Open Font License 1.1, included as `Lora-OFL.txt`
- SHA-256: `822a6621ccbe8d97d20ac88c1c41f5615c9c2c202eaa75f272cd452aac6475a7`

The file is compiled into the application and supplied directly to Typst. PDF
generation does not search the host's system fonts.

## Bricolage Grotesque (site title and headings)

`BricolageGrotesque.woff2` is derived from the Bricolage Grotesque variable font
in the Google Fonts repository:

- Source: `ofl/bricolagegrotesque/BricolageGrotesque[opsz,wdth,wght].ttf`
- Source revision: `f2b2c93db528b83e98aba39a5d17ca0decd5ca63`
- Source SHA-256: `413e7357809ddd12fd80a96a8a396de0e401638d4acd3cb3e37532f0472ac682`
- License: SIL Open Font License 1.1, included as `BricolageGrotesque-OFL.txt`

It is pinned to weight 800 and width 100 (the optical-size axis is kept) and
subset to Basic Latin, Latin-1 and common punctuation, to keep it around 40 KB:

```sh
fonttools varLib.instancer 'BricolageGrotesque[opsz,wdth,wght].ttf' wght=800 wdth=100 opsz=12:96 -o inst.ttf
pyftsubset inst.ttf --unicodes="U+0020-007E,U+00A0-00FF,U+2018-201D,U+2026,U+2013,U+2014,U+2192,U+2197" \
  --layout-features='*' --flavor=woff2 --output-file=BricolageGrotesque.woff2
```

It is only used by the website; PDFs use Lora.

## Country flags (cuisines)

`flags/` holds the 4:3 flags of [flag-icons](https://github.com/lipis/flag-icons)
7.9.0 (MIT, see `flags-LICENSE.txt`), minified with SVGO 3. It has every
two-letter code except the placeholder `xx`, plus the flags of England, Northern Ireland, Scotland, Wales,
Catalonia, Galicia and the Basque Country. A file's name is the country code a
cuisine can use, and the files are compiled into the application.
