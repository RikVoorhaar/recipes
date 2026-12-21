// Brand font + second accent on top of option C. Green stays the primary
// (links, active states); the accent marks the brand, section labels, the
// active-filter bar and "Quick" tags.
const base = (font, accent, tint, extra = '') => `
  :root { --font-display: ${font}; --color-accent-2: ${accent}; --color-accent-2-tint: ${tint}; }
  .brand { font-family: var(--font-display); }
  .brand em { font-style: normal; color: var(--color-accent-2); }
  .results-head h1 { font-family: var(--font-display); }
  .browse-panel h2 { color: var(--color-accent-2); }
  .site-header { border-bottom: 3px solid var(--color-accent-2); }
  .browse-filters .browse-filter.is-active, .side-list .browse-filter.is-active { box-shadow: inset 3px 0 var(--color-accent-2); }
  .tag.tag-quick { border-color: var(--color-accent-2); background: var(--color-accent-2-tint); color: var(--color-ink); }
  .tag.tag-quick::before { content: "●"; color: var(--color-accent-2); margin-right: .35rem; font-size: .6rem; align-self: center; }
  .check:hover::before { border-color: var(--color-accent-2); }
  .mobile-bar .filters-btn { border-color: var(--color-accent-2); color: var(--color-ink); }
  .mobile-bar .filters-btn svg { color: var(--color-accent-2); }
  ${extra}`;

const themes = {
  // Soft, characterful optical serif; warm tomato red that echoes the gingham in the photos.
  c1: { font: 'Fraunces:opsz,wght,SOFT@9..144,600..800,100', label: 'Fraunces + tomato red',
    css: base('"Fraunces", serif', '#c8473a', '#fbe9e6', `.brand { font-weight: 750; font-variation-settings: "SOFT" 100, "opsz" 72; font-size: 1.55rem; letter-spacing: -.02em; } .results-head h1 { font-weight: 700; font-variation-settings: "SOFT" 100; }`) },
  // High-contrast display serif; saffron/mustard accent.
  c2: { font: 'DM+Serif+Display:ital@0;1', label: 'DM Serif Display + saffron',
    css: base('"DM Serif Display", serif', '#d08a12', '#fdf3df', `.brand { font-weight: 400; font-size: 1.6rem; } .brand em { font-style: italic; } .results-head h1 { font-weight: 400; }`) },
  // Handwritten, recipe-card feel; tomato red.
  c3: { font: 'Caveat:wght@600;700', label: 'Caveat (handwritten) + tomato red',
    css: base('"Caveat", cursive', '#c8473a', '#fbe9e6', `.brand { font-weight: 700; font-size: 2.1rem; line-height: 1; } .results-head h1 { font-weight: 700; font-size: 2.2rem; }`) },
  // Quirky modern grotesque; apricot/terracotta.
  c4: { font: 'Bricolage+Grotesque:opsz,wght@12..96,700..800', label: 'Bricolage Grotesque + terracotta',
    css: base('"Bricolage Grotesque", sans-serif', '#d0643a', '#fcece4', `.brand { font-weight: 800; font-size: 1.5rem; letter-spacing: -.03em; } .results-head h1 { font-weight: 800; letter-spacing: -.03em; }`) },
};

function themeRun(doc = document) {
  const brand = doc.querySelector('.brand');
  brand.innerHTML = 'Rik’s <em>Cookbook</em>';
  doc.querySelectorAll('.tag').forEach((t) => { if (t.textContent.trim().toLowerCase() === 'quick') t.classList.add('tag-quick'); });
}
module.exports = { themes, themeRun };
