// Each variant restructures the live-rendered home page in the browser, so the
// mockups use the real recipes, images, fonts and base CSS.
const searchIcon = `<svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>`;

const common = `
  button.browse-filter { -webkit-appearance: none; appearance: none; background: transparent; font: 650 var(--text-small)/1.3 var(--font-ui); }
  select { font-family: var(--font-ui); font-weight: 650; }
  button.browse-filter.is-active { background: var(--color-accent-dark); }
  .sr-only { position:absolute; width:1px; height:1px; overflow:hidden; clip-path: inset(50%); white-space:nowrap; }
`;

function setup(doc) {
  const $ = (s) => doc.querySelector(s);
  const count = doc.querySelectorAll('.recipe-card').length;
  const panel = $('.browse-panel');
  const search = $('.recipe-search');
  const input = search.querySelector('input[type=search]');
  const label = search.querySelector('label');
  // Pull the input out of its label, keep an accessible label.
  label.replaceWith(input);
  input.setAttribute('aria-label', 'Search recipes');
  const btn = search.querySelector('button');
  const dish = $('.browse-filters');
  const quick = $('.effort-filter a');
  const sortForm = $('.sort-form');
  const toggle = $('.selection-toggle');
  return { $, count, panel, search, input, btn, dish, quick, sortForm, toggle };
}

const variants = {
  // A: compact toolbar. Slim header, joined search field, one scrolling chip row,
  // small tool row (Quick, Sort dropdown, Select).
  a: {
    css: `
      .site-header { justify-content: space-between; align-items: baseline; padding: .9rem 0; }
      .brand { font: 700 1.35rem/1.2 var(--font-body); color: var(--color-ink); text-decoration: none; letter-spacing: -.01em; }
      .minor-nav { display:flex; gap: 1.25rem; font: 600 .8rem/1.2 var(--font-ui); }
      .minor-nav a { color: var(--color-muted); text-decoration: none; }
      .minor-nav a:hover { color: var(--color-accent-dark); text-decoration: underline; }
      main { padding-top: 1.5rem; }
      .collection-title { display: none; }
      .browse-panel { display: grid; grid-template-columns: minmax(16rem, 26rem) 1fr; grid-template-areas: "search tools" "chips chips"; gap: .9rem 1.5rem; align-items: center; border: 0; margin-bottom: 1.25rem; padding: 0; }
      .recipe-search { grid-area: search; margin: 0; position: relative; display: block; }
      .recipe-search input[type=search] { width: 100%; min-height: 2.75rem; padding: .6rem 3rem .6rem 1rem; border-radius: var(--radius-pill); border-color: var(--color-line); background: var(--color-surface); font-family: var(--font-ui); }
      .recipe-search input[type=search]:focus { border-color: var(--color-accent); background: white; }
      .recipe-search .button { position: absolute; right: .3rem; top: .3rem; min-height: 0; width: 2.15rem; height: 2.15rem; padding: 0; border-radius: 50%; }
      .browse-filters { grid-area: chips; flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; gap: .4rem; padding-bottom: 2px; }
      .browse-filters::-webkit-scrollbar { display:none; }
      .browse-filter { white-space: nowrap; padding: .4rem .85rem; background: white; }
      .tools { grid-area: tools; display: flex; justify-content: flex-end; align-items: center; gap: .5rem; font: 600 var(--text-small)/1.2 var(--font-ui); color: var(--color-muted); }
      .tools select { font: inherit; color: var(--color-accent-dark); padding: .4rem 1.8rem .4rem .8rem; border: 1px solid var(--color-line); border-radius: var(--radius-pill); background: white url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='6'%3E%3Cpath d='M0 0l5 6 5-6z' fill='%23175149'/%3E%3C/svg%3E") no-repeat right .75rem center; -webkit-appearance: none; appearance: none; width: auto; }
      .tools .selection-toggle { margin: 0; border-style: dashed; }
      .effort-filter, .sort-form { display: none; }
      .recipe-grid { grid-template-columns: repeat(auto-fill, minmax(13rem, 1fr)); }
      @media (max-width: 40rem) {
        .site-header { padding: .75rem 0; }
        .minor-nav .ext { display: none; }
        main { padding-top: 1rem; }
        .browse-panel { grid-template-columns: 1fr; grid-template-areas: "search" "chips" "tools"; gap: .7rem; }
        .browse-filters { margin-right: -1rem; padding-right: 1rem; }
        .tools { justify-content: flex-start; }
        .tools .selection-toggle { margin-left: auto; }
        .recipe-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
      }`,
    run(doc) {
      const v = setup(doc);
      doc.querySelector('.site-header').innerHTML = `<a class="brand" href="/recipes">Rik’s Cookbook</a><nav class="minor-nav" aria-label="Site"><a href="/ingredients">Ingredients</a><a class="ext" href="https://rikvoorhaar.com">rikvoorhaar.com ↗</a></nav>`;
      v.input.placeholder = `Search ${v.count} recipes`;
      v.btn.innerHTML = searchIcon + '<span class="sr-only">Search</span>';
      const tools = doc.createElement('div');
      tools.className = 'tools';
      v.quick.classList.add('quick');
      tools.append(v.quick);
      const sel = doc.createElement('select');
      sel.setAttribute('aria-label', 'Sort recipes');
      sel.innerHTML = `<option>A–Z</option><option>Newest first</option>`;
      tools.append(sel, v.toggle);
      v.toggle.textContent = 'Select';
      v.panel.append(tools);
    },
  },

  // B: centred masthead. The title is the brand; a big rounded search; dish types
  // as text tabs; a results bar holds count, Quick switch, sort and Select.
  b: {
    css: `
      .site-header { justify-content: flex-end; border: 0; padding: .9rem 0 0; }
      .minor-nav { display:flex; gap: 1.25rem; font: 600 .8rem/1.2 var(--font-ui); }
      .minor-nav a { color: var(--color-muted); text-decoration: none; }
      .minor-nav a:hover { color: var(--color-accent-dark); text-decoration: underline; }
      main { padding-top: 1.5rem; }
      .masthead { text-align: center; margin: 0 auto 1.75rem; }
      .collection-title { max-width: none; margin: 0 0 .35rem; font-size: clamp(2.4rem, 6vw, 3.6rem); }
      .masthead .lede { margin: 0 auto 1.4rem; font-size: 1.05rem; font-style: italic; }
      .browse-panel { border: 0; margin: 0; padding: 0; }
      .recipe-search { max-width: 36rem; margin: 0 auto 1.75rem; position: relative; display: block; }
      .recipe-search input[type=search] { width: 100%; min-height: 3.25rem; padding: .7rem 1rem .7rem 3rem; border-radius: var(--radius-pill); border-color: var(--color-line); box-shadow: 0 .3rem 1.2rem #17514914; font: 1.05rem var(--font-ui); }
      .recipe-search .icon { position: absolute; left: 1.15rem; top: 50%; transform: translateY(-50%); color: var(--color-muted); }
      .recipe-search .button { display: none; }
      .browse-filters { justify-content: center; flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; gap: 0; border-bottom: 1px solid var(--color-line); }
      .browse-filters::-webkit-scrollbar { display:none; }
      .browse-filters .browse-filter { border: 0; border-radius: 0; background: none; padding: .7rem 1rem; color: var(--color-muted); white-space: nowrap; border-bottom: 3px solid transparent; margin-bottom: -1px; font-size: .95rem; }
      .browse-filters .browse-filter:hover { color: var(--color-accent-dark); background: none; }
      .browse-filters .browse-filter.is-active { background: none; color: var(--color-ink); border-bottom-color: var(--color-accent); }
      .results-bar { display: flex; align-items: center; gap: 1.25rem; padding: .9rem 0 1.1rem; font: 600 var(--text-small)/1.2 var(--font-ui); color: var(--color-muted); }
      .results-bar .count { margin-right: auto; }
      .switch { display: inline-flex; align-items: center; gap: .5rem; color: var(--color-ink); text-decoration: none; }
      .switch .track { width: 2.1rem; height: 1.2rem; border-radius: 1rem; background: var(--color-line); position: relative; }
      .switch .track::after { content: ""; position: absolute; top: .15rem; left: .15rem; width: .9rem; height: .9rem; border-radius: 50%; background: white; box-shadow: 0 1px 2px #0003; }
      .results-bar select { font: inherit; color: var(--color-ink); border: 0; background: none; padding: .3rem 0; }
      .results-bar .selection-toggle { margin: 0; border: 0; padding: .3rem 0; color: var(--color-accent-dark); text-decoration: underline; text-underline-offset: .2em; }
      .effort-filter, .sort-form { display: none; }
      .recipe-grid { grid-template-columns: repeat(auto-fill, minmax(14rem, 1fr)); }
      @media (max-width: 40rem) {
        .site-header { padding-top: .6rem; }
        .minor-nav .ext { display: none; }
        main { padding-top: .75rem; }
        .browse-filters { justify-content: flex-start; margin: 0 -1rem; padding: 0 .5rem; }
        .results-bar { gap: 1rem; }
        .results-bar .count { display: none; }
        .results-bar .switch { margin-right: auto; }
        .recipe-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
      }`,
    run(doc) {
      const v = setup(doc);
      doc.querySelector('.site-header').innerHTML = `<nav class="minor-nav" aria-label="Site"><a href="/ingredients">Ingredients</a><a class="ext" href="https://rikvoorhaar.com">rikvoorhaar.com ↗</a></nav>`;
      const mast = doc.createElement('div');
      mast.className = 'masthead';
      const h1 = doc.querySelector('.collection-title');
      h1.before(mast);
      const lede = doc.createElement('p');
      lede.className = 'lede';
      lede.textContent = `${v.count} recipes`;
      mast.append(h1, lede, v.search);
      v.input.placeholder = 'Search recipes';
      v.search.insertAdjacentHTML('afterbegin', `<span class="icon">${searchIcon}</span>`);
      const bar = doc.createElement('div');
      bar.className = 'results-bar';
      bar.innerHTML = `<span class="count">Showing all</span>`;
      v.quick.className = 'switch';
      v.quick.innerHTML = '<span class="track"></span>Quick only';
      const sel = doc.createElement('select');
      sel.setAttribute('aria-label', 'Sort recipes');
      sel.innerHTML = `<option>Sort: A–Z</option><option>Sort: Newest</option>`;
      v.toggle.textContent = 'Select to print';
      bar.append(v.quick, sel, v.toggle);
      v.panel.append(bar);
    },
  },

  // C: app-like. Search lives in the header; desktop has a sticky filter sidebar;
  // mobile gets one scrolling chip row plus a "Filters" button for the rest.
  c: {
    css: `
      body { background: var(--color-surface); }
      .site-header { width: 100%; max-width: none; padding: .7rem max(1rem, calc((100% - var(--content-width)) / 2)); background: white; position: sticky; top: 0; z-index: 3; gap: 1.5rem; justify-content: flex-start; align-items: center; }
      .brand { font: 700 1.3rem/1.2 var(--font-body); color: var(--color-ink); text-decoration: none; white-space: nowrap; }
      .site-header .recipe-search { flex: 1; max-width: 32rem; margin: 0; position: relative; display: block; }
      .site-header .recipe-search input[type=search] { width: 100%; min-height: 2.5rem; padding: .5rem 1rem .5rem 2.6rem; border-radius: var(--radius-small); border-color: var(--color-line); background: var(--color-surface); font-family: var(--font-ui); }
      .site-header .recipe-search .icon { position: absolute; left: .85rem; top: 50%; transform: translateY(-50%); color: var(--color-muted); }
      .site-header .recipe-search .button { display: none; }
      .minor-nav { margin-left: auto; display: flex; gap: 1.25rem; font: 600 .8rem/1.2 var(--font-ui); }
      .minor-nav a { color: var(--color-muted); text-decoration: none; white-space: nowrap; }
      main { display: grid; grid-template-columns: 13rem 1fr; gap: 2.5rem; padding-top: 2rem; align-items: start; }
      .collection-title { display: none; }
      .browse-panel { position: sticky; top: 5rem; border: 0; margin: 0; padding: 0; font-family: var(--font-ui); }
      .browse-panel h2 { margin: 0 0 .5rem; font: 750 .7rem/1 var(--font-ui); letter-spacing: .12em; text-transform: uppercase; color: var(--color-muted); }
      .browse-panel .group { margin-bottom: 1.6rem; }
      .browse-filters { flex-direction: column; align-items: stretch; gap: .1rem; }
      .browse-filters .browse-filter, .side-list .browse-filter { border: 0; border-radius: var(--radius-small); padding: .45rem .7rem; color: var(--color-ink); font-weight: 550; text-align: left; background: none; }
      .browse-filters .browse-filter:hover, .side-list .browse-filter:hover { background: var(--color-wash); }
      .browse-filters .browse-filter.is-active, .side-list .browse-filter.is-active { background: var(--color-wash); color: var(--color-accent-dark); font-weight: 750; box-shadow: inset 3px 0 var(--color-accent); }
      .side-list { display: flex; flex-direction: column; gap: .1rem; }
      .check { display: flex; align-items: center; gap: .55rem; padding: .45rem .7rem; color: var(--color-ink); text-decoration: none; font-weight: 550; }
      .check::before { content: ""; width: 1rem; height: 1rem; border: 1.5px solid var(--color-input-border); border-radius: .25rem; background: white; }
      .browse-panel .selection-toggle { margin: 0; width: 100%; justify-content: center; }
      .effort-filter, .sort-form, .mobile-bar { display: none; }
      .results { min-width: 0; }
      .results-head { display: flex; align-items: baseline; justify-content: space-between; margin-bottom: 1rem; }
      .results-head h1 { margin: 0; font-size: 1.6rem; }
      .results-head span { color: var(--color-muted); font: 600 var(--text-small) var(--font-ui); }
      .recipe-grid { grid-template-columns: repeat(auto-fill, minmax(13.5rem, 1fr)); }
      .recipe-card { background: white; }
      @media (max-width: 40rem) {
        .site-header { flex-wrap: wrap; gap: .6rem 1rem; padding: .6rem 1rem; }
        .site-header .recipe-search { order: 3; flex-basis: 100%; max-width: none; }
        .minor-nav .ext { display: none; }
        main { display: block; padding-top: .75rem; }
        .browse-panel { display: none; }
        .mobile-bar { display: flex; gap: .4rem; overflow-x: auto; scrollbar-width: none; margin: 0 -1rem .9rem; padding: 0 1rem; font: 650 var(--text-small)/1.3 var(--font-ui); }
        .mobile-bar .browse-filter { white-space: nowrap; background: white; }
        .mobile-bar .browse-filter.is-active { background: var(--color-accent-dark); color: white; }
        .mobile-bar .filters-btn { display: inline-flex; gap: .35rem; align-items: center; white-space: nowrap; border-color: var(--color-accent-dark); color: var(--color-accent-dark); }
        .results-head h1 { font-size: 1.35rem; }
        .recipe-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
      }`,
    run(doc) {
      const v = setup(doc);
      const header = doc.querySelector('.site-header');
      header.innerHTML = `<a class="brand" href="/recipes">Rik’s Cookbook</a>`;
      v.search.insertAdjacentHTML('afterbegin', `<span class="icon">${searchIcon}</span>`);
      v.input.placeholder = `Search ${v.count} recipes`;
      header.append(v.search);
      header.insertAdjacentHTML('beforeend', `<nav class="minor-nav" aria-label="Site"><a href="/ingredients">Ingredients</a><a class="ext" href="https://rikvoorhaar.com">rikvoorhaar.com ↗</a></nav>`);
      // Mobile chip row (cloned dish types) with a Filters button first.
      const mbar = doc.createElement('div');
      mbar.className = 'mobile-bar';
      mbar.innerHTML = `<button class="browse-filter filters-btn" type="button"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M3 6h18M6 12h12M10 18h4"/></svg>Filters</button>`;
      v.dish.querySelectorAll('a').forEach((a) => mbar.append(a.cloneNode(true)));
      // Desktop sidebar.
      const g = (title, ...nodes) => { const d = doc.createElement('div'); d.className = 'group'; d.innerHTML = `<h2>${title}</h2>`; d.append(...nodes); return d; };
      v.quick.className = 'check';
      v.quick.textContent = 'Quick only';
      const sortList = doc.createElement('div');
      sortList.className = 'side-list';
      v.sortForm.querySelectorAll('button[name=sort]').forEach((b) => sortList.append(b));
      v.sortForm.append(sortList);
      v.sortForm.style.display = 'block';
      v.sortForm.querySelector('span').remove();
      v.toggle.classList.add('button-secondary');
      v.toggle.textContent = 'Select recipes to print';
      v.panel.prepend(g('Dish type', v.dish), g('Effort', v.quick), g('Sort', v.sortForm), g('Print', v.toggle));
      doc.querySelector('.effort-filter').remove();
      const results = doc.createElement('div');
      results.className = 'results';
      const grid = doc.querySelector('.recipe-grid');
      grid.before(results);
      results.innerHTML = `<div class="results-head"><h1>All recipes</h1><span>${v.count} recipes</span></div>`;
      results.prepend(mbar);
      results.append(grid);
      doc.querySelector('.collection-title').remove();
    },
  },
};

if (typeof module !== 'undefined') module.exports = { variants, common };
