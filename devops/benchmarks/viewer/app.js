// DESCRIPTION: The Pill Lab viewer: browse, compare and start benchmark runs.
//
//   A plain ES module with no build step and no framework, laid out like the
//   earlier Pill Lab dashboard: a sticky sidebar (benchmarks, the run state,
//   a table of contents with sparklines) beside a main column that reads top
//   to bottom - the measurement and compare pickers, the two environments,
//   the run panel with its terminal, headline tiles, breakdowns, history, the
//   table of every metric and one collapsible card per metric.
//
//   The page holds one small state object - the benchmark, the run under test
//   and its baseline - mirrors it into the URL hash so a view can be linked or
//   reloaded, and re-renders whenever it changes.
//
//   Everything numeric comes from the server: the stored measurement (raw
//   samples and their summaries) and the comparison document, which
//   `benchmark_framework/comparison.py` computes for the CLI too. This file
//   formats and draws; it never decides a verdict.
//
//   Live reload: the page polls `/api/viewer-version` once a second while it
//   is visible. A change to `styles.css` alone swaps the stylesheet in place;
//   any other viewer file reloads the page, which keeps its selection (the
//   hash) and its scroll position.
//
// --- SCRIPT ---

import {
  barChart,
  cssColor,
  hideTooltip,
  histogramChart,
  samplesChart,
  setTooltipHost,
  sparkline,
  trendChart,
} from './charts.js';

// =============================================================================
// Formatting
// =============================================================================

const MILLISECONDS_PER_UNIT = { ns: 1e-6, us: 1e-3, ms: 1, s: 1000 };

/**
 * A duration in milliseconds as the dashboard writes it: 300 µs, 4.00 ms,
 * 53.2 ms, 430 ms, 1.30 s. The tens of milliseconds keep one decimal because
 * frame times live there and a whole number would hide a 2% change.
 */
function formatMilliseconds(milliseconds) {
  const magnitude = Math.abs(milliseconds);
  if (magnitude === 0) return '0 ms';
  if (magnitude < 0.001) return `${(milliseconds * 1e6).toFixed(0)} ns`;
  if (magnitude < 1) return `${(milliseconds * 1000).toFixed(0)} µs`;
  if (magnitude < 10) return `${milliseconds.toFixed(2)} ms`;
  if (magnitude < 100) return `${milliseconds.toFixed(1)} ms`;
  if (magnitude < 1000) return `${milliseconds.toFixed(0)} ms`;
  if (magnitude < 60000) return `${(milliseconds / 1000).toFixed(2)} s`;
  const minutes = Math.floor(milliseconds / 60000);
  return `${minutes}m ${((milliseconds - minutes * 60000) / 1000).toFixed(0)}s`;
}

/** A value in its unit. */
function formatValue(value, unit) {
  if (value === null || value === undefined || Number.isNaN(value)) return '-';
  if (unit in MILLISECONDS_PER_UNIT) return formatMilliseconds(value * MILLISECONDS_PER_UNIT[unit]);
  if (unit === 'percent') return `${value.toFixed(1)}%`;
  if (unit === 'fps') return `${value.toFixed(1)} fps`;
  if (unit === 'ratio') return `${value.toFixed(2)}x`;
  if (unit === 'bytes') {
    if (Math.abs(value) >= 1024 ** 3) return `${(value / 1024 ** 3).toFixed(1)} GB`;
    if (Math.abs(value) >= 1024 ** 2) return `${(value / 1024 ** 2).toFixed(1)} MB`;
    if (Math.abs(value) >= 1024) return `${(value / 1024).toFixed(1)} KB`;
    return `${value.toFixed(0)} B`;
  }
  return Number.isInteger(value) ? value.toLocaleString('en-US') : value.toLocaleString('en-US', { maximumFractionDigits: 2 });
}

/** The unit suffix a value gets. */
function unitLabel(unit) {
  return { ns: 'ns', us: 'µs', ms: 'ms', s: 's', fps: 'fps', count: 'count', percent: '%', bytes: 'bytes', ratio: 'x' }[unit] || unit;
}

/** The full axis title naming the quantity and its unit, not just the unit. */
function valueAxisTitle(unit) {
  const quantity = { ns: 'Time', us: 'Time', ms: 'Time', s: 'Time', fps: 'Frame rate', count: 'Count', percent: 'Percent', bytes: 'Size', ratio: 'Ratio' }[unit] || 'Value';
  if (unit === 'count') return quantity;
  return `${quantity} (${unitLabel(unit)})`;
}

/** A signed relative change: `+3.89%`. */
function formatRatioPercent(ratio) {
  if (ratio === null || ratio === undefined) return '-';
  return `${(ratio * 100).toFixed(2).replace(/^(?!-)/, '+')}%`;
}

/** `2026-11-28T23:41:07+01:00` -> `2026-11-28 23:41:07`. */
function formatTimestamp(iso) {
  return (iso || '').replace('T', ' ').slice(0, 19);
}

// The verdicts as words; a verdict never rests on colour alone.
const VERDICT_WORDS = {
  regressed: 'regressed',
  improved: 'improved',
  noise: 'within noise',
  too_few_samples: 'too few samples',
  unchanged: 'unchanged',
  only_current: 'new',
  only_baseline: 'gone',
  informational: 'reported only',
  single: '',
};
const CHANGED_VERDICTS = new Set(['regressed', 'improved', 'noise', 'too_few_samples', 'only_current', 'only_baseline']);
const TIME_UNITS = new Set(['ns', 'us', 'ms', 's']);

/** The short phrase a tile or header shows beside a change: "37.1% faster", "within noise". */
function shortVerdict(row) {
  const change = row.relative_change;
  if (row.verdict === 'improved' || row.verdict === 'regressed') {
    const percent = `${Math.abs(change * 100).toFixed(1)}%`;
    if (TIME_UNITS.has(row.unit)) return `${percent} ${change < 0 ? 'faster' : 'slower'}`;
    return `${percent} ${change > 0 ? 'higher' : 'lower'}`;
  }
  if (row.verdict === 'unchanged') return 'no meaningful change';
  return VERDICT_WORDS[row.verdict] || '';
}

// =============================================================================
// DOM and HTTP helpers
// =============================================================================

/**
 * Creates an element. `properties` sets attributes (and `class`, `text`,
 * `on<event>` handlers); string children become text nodes, never HTML.
 */
function h(tag, properties = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(properties || {})) {
    if (value === undefined || value === null || value === false) continue;
    if (key === 'class') element.className = value;
    else if (key === 'text') element.textContent = value;
    else if (key.startsWith('on') && typeof value === 'function') element.addEventListener(key.slice(2), value);
    else if (key === 'value') element.value = value;
    else element.setAttribute(key, value === true ? '' : String(value));
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    element.appendChild(typeof child === 'string' || typeof child === 'number' ? document.createTextNode(String(child)) : child);
  }
  return element;
}

/** Runs a click handler on Enter or Space for a non-button control. */
function activateOnKey(handler) {
  return (event) => {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    handler(event);
  };
}

/** GETs or POSTs JSON; throws the server's error message. */
async function api(path, body) {
  const response = await fetch(path, body === undefined ? {} : {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  const payload = await response.json().catch(() => ({ error: `HTTP ${response.status}` }));
  if (!response.ok) throw new Error(payload.error || `HTTP ${response.status}`);
  return payload;
}

/** A table header row; a cell is text or `{ text, class }`. */
function tableHead(cells) {
  return h('thead', {}, h('tr', {}, ...cells.map((cell) => (typeof cell === 'string' ? h('th', { text: cell }) : h('th', { class: cell.class, text: cell.text })))));
}

/** A table row; a cell is text, a node, or `{ text | node, class, onclick, title }`. */
function tableRow(cells, properties = {}) {
  return h(
    'tr',
    properties,
    ...cells.map((cell) => {
      if (cell instanceof Node) return h('td', {}, cell);
      if (typeof cell === 'string' || typeof cell === 'number') return h('td', { text: String(cell) });
      return h('td', { class: cell.class, onclick: cell.onclick, title: cell.title }, cell.node ?? cell.text ?? '');
    }),
  );
}

// =============================================================================
// State
// =============================================================================

const sidebar = document.getElementById('sidebar');
const main = document.getElementById('main');

// Where the chosen "All metrics" layout waits for the next visit, for this browser.
const METRIC_VIEW_STORAGE_KEY = 'pill-lab-metric-view';
setTooltipHost(document.getElementById('tooltip'));

const state = {
  catalog: null,
  benchmark: null,
  currentRun: null,
  baselineRun: null,
  measurement: null,
  baselineMeasurement: null,
  comparison: null,
  trend: null,
  openCards: new Set(),
  chartModes: new Map(),
  openEnvironments: new Set(),
  metricFilter: '',
  tocFilter: '',
  changedOnly: false,
  // How the "All metrics" table lays the run out: the sequence as a tree, or
  // one flat list.
  metricView: 'tree',
  // The tree's folded nodes, by the id `metricTree` gives them.
  collapsedTreeNodes: new Set(),
  // A fold waiting out its closing animation before the table is redrawn.
  treeFoldTimer: null,
  terminalOpen: false,
  job: null,
  jobOutput: '',
  jobOffset: 0,
  lastArguments: {},
  // The run panel's decoded option values, keyed by benchmark name and dest.
  runOptions: new Map(),
  loadToken: 0,
  pendingOpenMetric: null,
};

/** The catalog entry of the selected benchmark. */
function selectedBenchmark() {
  return state.catalog?.benchmarks.find((benchmark) => benchmark.name === state.benchmark) || null;
}

/** Reads `#b=<benchmark>&run=<id>&base=<id>&open=<metric id>`. */
function readHash() {
  const parameters = new URLSearchParams(window.location.hash.replace(/^#/, ''));
  return { benchmark: parameters.get('b'), run: parameters.get('run'), base: parameters.get('base'), open: parameters.get('open') };
}

/** Writes the selection into the hash without adding a history entry. */
function writeHash() {
  const parameters = new URLSearchParams();
  if (state.benchmark) parameters.set('b', state.benchmark);
  if (state.currentRun) parameters.set('run', state.currentRun);
  if (state.baselineRun) parameters.set('base', state.baselineRun);
  // The one open card is part of a shareable link; several are not.
  if (state.openCards.size === 1) parameters.set('open', [...state.openCards][0]);
  const next = `#${parameters.toString()}`;
  if (window.location.hash !== next) history.replaceState(null, '', next);
}

// =============================================================================
// Loading
// =============================================================================

/** Fetches the catalog and redraws the sidebar. */
async function refreshCatalog() {
  state.catalog = await api('/api/catalog');
  renderSidebar();
}

/** Selects a benchmark with its default runs: the newest against the one before it. */
function selectBenchmark(name, run = null, base = undefined) {
  state.benchmark = name;
  const runs = selectedBenchmark()?.runs || [];
  state.currentRun = run && runs.some((entry) => entry.run_id === run) ? run : runs[0]?.run_id || null;
  if (base === undefined) {
    state.baselineRun = runs.find((entry) => entry.run_id !== state.currentRun)?.run_id || null;
  } else {
    state.baselineRun = base && base !== state.currentRun && runs.some((entry) => entry.run_id === base) ? base : null;
  }
  state.trend = null;
  state.openCards.clear();
  state.chartModes.clear();
  state.metricFilter = '';
  state.tocFilter = '';
  void loadSelection();
}

/** Loads the selected runs, their comparison and the trend, then renders. */
async function loadSelection() {
  const token = ++state.loadToken;
  writeHash();
  state.measurement = null;
  state.baselineMeasurement = null;
  state.comparison = null;
  main.classList.add('is-loading');
  try {
    const benchmark = encodeURIComponent(state.benchmark || '');
    if (state.currentRun) {
      state.measurement = await api(`/api/measurement?benchmark=${benchmark}&run=${encodeURIComponent(state.currentRun)}`);
    }
    if (state.baselineRun) {
      const baselineRun = encodeURIComponent(state.baselineRun);
      [state.baselineMeasurement, state.comparison] = await Promise.all([
        api(`/api/measurement?benchmark=${benchmark}&run=${baselineRun}`),
        api(`/api/compare?benchmark=${benchmark}&current=${encodeURIComponent(state.currentRun)}&baseline=${baselineRun}`),
      ]);
    }
    if (!state.trend && state.currentRun) state.trend = await api(`/api/trend?benchmark=${benchmark}`);
  } catch (error) {
    if (token !== state.loadToken) return;
    main.classList.remove('is-loading');
    renderError(error.message);
    return;
  }
  if (token !== state.loadToken) return;
  main.classList.remove('is-loading');
  // A regression opens its card, so the page leads with what broke.
  for (const row of metricRows()) if (row.verdict === 'regressed') state.openCards.add(row.id);
  renderAll();
  restoreScrollAfterReload();
  if (state.pendingOpenMetric) {
    const identifier = state.pendingOpenMetric;
    state.pendingOpenMetric = null;
    focusMetric(identifier);
  }
}

// =============================================================================
// Metric rows: the comparison's rows, or the run's own metrics alone
// =============================================================================

/** One row per metric with both sides' samples and summaries attached. */
function metricRows() {
  const currentById = new Map((state.measurement?.metrics || []).map((metric) => [metric.id, metric]));
  const baselineById = new Map((state.baselineMeasurement?.metrics || []).map((metric) => [metric.id, metric]));
  const attach = (row) => ({
    ...row,
    description: currentById.get(row.id)?.description || baselineById.get(row.id)?.description || '',
    currentSamples: currentById.get(row.id)?.samples || [],
    baselineSamples: baselineById.get(row.id)?.samples || [],
    currentSummary: currentById.get(row.id)?.summary || null,
    baselineSummary: baselineById.get(row.id)?.summary || null,
  });
  if (state.comparison) return state.comparison.metrics.map(attach);
  return (state.measurement?.metrics || []).map((metric) =>
    attach({
      id: metric.id,
      label: metric.label,
      group: metric.group,
      unit: metric.unit,
      better: metric.better,
      current: metric.summary,
      baseline: null,
      verdict: 'single',
      verdict_text: '',
      relative_change: null,
      relative_change_interval: null,
      p_value: null,
    }),
  );
}

/**
 * The run's metrics as a tree, in the order the launch produced them: one node
 * per metric, and a section node before a breakdown's phases that no total
 * heads. A breakdown nests under its total, or under the `parent_metric_id`
 * the benchmark gave it when it splits a phase's span from the outside; a
 * metric no breakdown lists is a root.
 *
 * A node is `{ id, depth, row, section, children }`: `id` is the metric's, or
 * a name built from the breakdown for a section, so folding one level keeps its
 * place across a redraw.
 */
function metricTree(rows) {
  const byId = new Map(rows.map((row) => [row.id, row]));
  const sections = new Map();
  const childIds = new Set();
  for (const breakdown of state.measurement?.breakdowns || []) {
    const phases = (breakdown.metric_ids || []).filter((identifier) => byId.has(identifier));
    if (!phases.length) continue;
    let parent = breakdown.parent_metric_id || breakdown.total_metric_id || '';
    if (parent && !byId.has(parent)) parent = '';
    if (!sections.has(parent)) sections.set(parent, []);
    sections.get(parent).push({ breakdown, phases });
    for (const identifier of phases) childIds.add(identifier);
  }
  const visited = new Set();
  const metricNode = (row, depth) => {
    const node = { id: row.id, depth, row, section: null, children: [] };
    if (visited.has(row.id)) return null;
    visited.add(row.id);
    for (const { breakdown, phases } of sections.get(row.id) || []) {
      if (breakdown.total_metric_id === row.id) {
        node.children.push(...phases.map((identifier) => metricNode(byId.get(identifier), depth + 1)).filter(Boolean));
      } else {
        const section = {
          id: `section:${breakdown.id}`,
          depth: depth + 1,
          row: null,
          section: breakdown.label || breakdown.id,
          children: phases.map((identifier) => metricNode(byId.get(identifier), depth + 2)).filter(Boolean),
        };
        node.children.push(section);
      }
    }
    return node;
  };
  const roots = [];
  for (const row of rows) if (!childIds.has(row.id)) {
    const node = metricNode(row, 0);
    if (node) roots.push(node);
  }
  for (const { breakdown, phases } of sections.get('') || []) {
    roots.push({
      id: `section:${breakdown.id}`,
      depth: 0,
      row: null,
      section: breakdown.label || breakdown.id,
      children: phases.map((identifier) => metricNode(byId.get(identifier), 1)).filter(Boolean),
    });
  }
  // A phase whose parent did not record still shows, at the root.
  for (const row of rows) {
    if (visited.has(row.id)) continue;
    const node = metricNode(row, 0);
    if (node) roots.push(node);
  }
  return roots;
}

/** The tree's nodes in display order, leaving out what a folded node hides.

Each node also learns its `treePath` - the ids of the nodes it sits under,
itself last - so a rendered row can name the rows a fold has to move.
*/
function flattenTree(nodes) {
  const shown = [];
  const walk = (node, ancestorPath) => {
    node.treePath = [...ancestorPath, node.id];
    shown.push(node);
    if (!node.children.length || state.collapsedTreeNodes.has(node.id)) return;
    for (const child of node.children) walk(child, node.treePath);
  };
  for (const node of nodes) walk(node, []);
  return shown;
}

/** How long a row takes to close or open, and how the group's rows follow each other. */
const TREE_FOLD_ROW_MILLISECONDS = 150;
// The gap between the first and last row of a closing group, so a big group
// does not take longer than a small one.
const TREE_FOLD_STAGGER_CAP = 90;
// Each row's text fades over its last milliseconds, once its box is mostly gone.
const TREE_FOLD_FADE_MILLISECONDS = 60;
const TREE_OPEN_MILLISECONDS = 200;
// An unfolded group comes in one row after another, up to this gap.
const TREE_OPEN_STAGGER_MILLISECONDS = 12;
const TREE_OPEN_STAGGER_CAP = 140;
// A user who asked for less motion gets none.
function prefersReducedMotion() {
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/** The rendered rows of a node's phases, which a fold hides and an unfold reveals. */
function treeRowsUnder(identifier) {
  return [...main.querySelectorAll('.section tr[data-tree-path]')].filter((row) => {
    const path = (row.dataset.treePath || '').split('|');
    return path.length > 1 && path.slice(0, -1).includes(identifier);
  });
}

/** Each cell's content wrapper, whose height is what makes a row tall. */
function cellClips(row) {
  return [...row.children]
    .map((cell) => cell.firstElementChild)
    .filter((element) => element && element.classList.contains('cell-clip'));
}

/** Clears the inline styles an animation left, so the next render starts clean. */
function clearClipStyles(clips) {
  for (const clip of clips) {
    clip.style.transition = '';
    clip.style.height = '';
    clip.style.opacity = '';
    clip.style.transform = '';
    clip.style.overflow = '';
  }
}

/**
 * Closes `rows` as one movement, then calls `done`.
 *
 * A table row's height comes from its tallest cell, so hiding a group means
 * shrinking every row in it. Doing that to all of them at once reads as each
 * nested parent collapsing on its own, so the group closes like a blind: the
 * rows nearest the folded one start first and the ones below follow a few
 * milliseconds behind, and the block's lower edge sweeps up as one edge. Each
 * row's text fades late, once its own box is mostly gone. Returns the timer
 * that redraws when the movement ends.
 */
function closeRowsAnimated(rows, done) {
  const measured = rows.map((row) => cellClips(row).map((clip) => ({ clip, height: clip.getBoundingClientRect().height })));
  // A row's height is its content plus its cells' padding, so both have to run
  // on the same delay and curve: animating the padding on its own schedule
  // makes every row step down sharply before its content starts to move.
  const closingCells = rows.map((row) => [...row.children]);
  for (const cells of measured) {
    for (const { clip, height } of cells) {
      clip.style.overflow = 'hidden';
      clip.style.height = `${height}px`;
    }
  }
  // One layout for every row, then the shrink runs from the height just set.
  void rows[0].offsetHeight;
  const last = Math.max(measured.length - 1, 1);
  let longestDelay = 0;
  for (const [index, cells] of measured.entries()) {
    const delay = Math.round((index * TREE_FOLD_STAGGER_CAP) / last);
    longestDelay = delay;
    rows[index].classList.add('tree-row-closing');
    const movement = `cubic-bezier(0.4, 0, 0.2, 1) ${TREE_FOLD_ROW_MILLISECONDS}ms ${delay}ms`;
    for (const { clip, height } of cells) {
      // The content slides up out of its own box while the box closes, so the
      // text leaves through a moving edge instead of being cut in place; the
      // fade is early so nothing is still readable while it is being clipped.
      clip.style.transition = `height ${movement}, transform ${movement}, opacity ${TREE_FOLD_FADE_MILLISECONDS}ms ease-out ${delay}ms`;
      clip.style.height = '0px';
      clip.style.transform = `translateY(-${height}px)`;
      clip.style.opacity = '0';
    }
    for (const cell of closingCells[index]) {
      cell.style.transition = `padding-top ${movement}, padding-bottom ${movement}`;
      cell.style.paddingTop = '0px';
      cell.style.paddingBottom = '0px';
    }
  }
  return window.setTimeout(() => {
    for (const [index, cells] of measured.entries()) {
      for (const { clip } of cells) clip.style.transition = '';
      for (const cell of closingCells[index]) {
        cell.style.transition = '';
        cell.style.paddingTop = '';
        cell.style.paddingBottom = '';
      }
      rows[index].classList.remove('tree-row-closing');
    }
    done();
  }, longestDelay + TREE_FOLD_ROW_MILLISECONDS + 30);
}

/**
 * Opens freshly rendered `rows` by growing their cells from nothing.
 *
 * The table has already been redrawn, so the rows sit at their real height;
 * each cell wrapper is measured, pinned to zero, then grown back with a small
 * delay per row, which reads as a list unfolding rather than appearing.
 */
function openRowsAnimated(rows) {
  // Read phase: each cell's content height and its resting padding, so the row
  // starts at nothing and grows into the shape it would have had.
  const measured = rows.map((row) => ({
    cells: [...row.children].map((cell) => {
      const style = getComputedStyle(cell);
      return {
        cell,
        paddingTop: style.paddingTop,
        paddingBottom: style.paddingBottom,
        clip: cell.firstElementChild && cell.firstElementChild.classList.contains('cell-clip') ? cell.firstElementChild : null,
      };
    }),
  }));
  const heights = measured.map((row) => row.cells.map((cell) => (cell.clip ? cell.clip.scrollHeight : 0)));
  // Write phase: pin every row to nothing before the first frame is painted,
  // its content waiting just above the box it will slide down into.
  measured.forEach((row, index) => {
    row.cells.forEach((cell, cellIndex) => {
      const height = heights[index][cellIndex];
      if (cell.clip) {
        cell.clip.style.overflow = 'hidden';
        cell.clip.style.height = '0px';
        cell.clip.style.transform = `translateY(-${height}px)`;
        cell.clip.style.opacity = '0';
        cell.clip.dataset.openHeight = String(height);
      }
      cell.cell.style.paddingTop = '0px';
      cell.cell.style.paddingBottom = '0px';
    });
  });
  if (!rows.length) return;
  void rows[0].offsetHeight;
  // Then grow each row back on its own small delay; the content slides down
  // into its box from above, as it slid out when the group closed.
  measured.forEach((row, index) => {
    const delay = Math.min(index * TREE_OPEN_STAGGER_MILLISECONDS, TREE_OPEN_STAGGER_CAP);
    for (const cell of row.cells) {
      const movement = `cubic-bezier(0.4, 0, 0.2, 1) ${TREE_OPEN_MILLISECONDS}ms ${delay}ms`;
      cell.cell.style.transition = `padding-top ${movement}, padding-bottom ${movement}`;
      cell.cell.style.paddingTop = cell.paddingTop;
      cell.cell.style.paddingBottom = cell.paddingBottom;
      if (!cell.clip) continue;
      cell.clip.style.transition = `height ${movement}, transform ${movement}, opacity ${TREE_OPEN_MILLISECONDS}ms ease-out ${delay}ms`;
      cell.clip.style.height = `${cell.clip.dataset.openHeight}px`;
      cell.clip.style.transform = 'none';
      cell.clip.style.opacity = '1';
    }
    window.setTimeout(() => {
      for (const cell of row.cells) {
        cell.cell.style.transition = '';
        cell.cell.style.paddingTop = '';
        cell.cell.style.paddingBottom = '';
        if (!cell.clip) continue;
        clearClipStyles([cell.clip]);
        delete cell.clip.dataset.openHeight;
      }
    }, delay + TREE_OPEN_MILLISECONDS + 40);
  });
}

/** Every rendered row that sits under another row. */
function nestedTreeRows() {
  return [...main.querySelectorAll('.section tr[data-tree-path]')].filter((row) => (row.dataset.treePath || '').split('|').length > 1);
}

/**
 * The ids of the top-level groups, which is all "collapse all" folds.
 *
 * Folding every nested group as well would throw away what the reader had
 * opened inside: reopening a top-level group must bring its contents back the
 * way they were, so the bulk fold only closes the rows that stand on their own.
 */
function topLevelIdentifiers() {
  return [...main.querySelectorAll('.section tr[data-tree-path]')]
    .filter((row) => row.querySelector('.tree-chevron') && (row.dataset.treePath || '').split('|').length === 1)
    .map((row) => row.dataset.treePath);
}

/** Whether every top-level group of `tree` is already folded. */
function topLevelsFolded(tree) {
  const tops = tree.filter((node) => node.children.length).map((node) => node.id);
  return tops.length > 0 && tops.every((identifier) => state.collapsedTreeNodes.has(identifier));
}

/** Folds the top-level groups, or opens everything, with the same animation a single row gets. */
function setAllTreeCollapsed(collapsed) {
  settlePendingFold();
  // Read the top-level groups now: by the time the animation ends the table is
  // still the current one, but the redraw replaces it.
  const tops = topLevelIdentifiers();
  if (collapsed && !prefersReducedMotion()) {
    const rows = nestedTreeRows();
    if (rows.length) {
      state.treeFoldTimer = closeRowsAnimated(rows, () => {
        state.treeFoldTimer = null;
        // Only the top-level groups join the folded set: a group the reader had
        // opened inside stays open, and comes back that way.
        state.collapsedTreeNodes = new Set([...state.collapsedTreeNodes, ...tops]);
        renderMain();
      });
      return;
    }
  }
  state.collapsedTreeNodes = collapsed ? new Set([...state.collapsedTreeNodes, ...tops]) : new Set();
  renderMain();
  if (!collapsed && !prefersReducedMotion()) openRowsAnimated(nestedTreeRows());
}

/** A pending fold is settled before a new one starts, so the table is never measured mid-movement. */
function settlePendingFold() {
  if (state.treeFoldTimer === null) return false;
  window.clearTimeout(state.treeFoldTimer);
  state.treeFoldTimer = null;
  renderMain();
  return true;
}

/**
 * Folds or unfolds one node of the "All metrics" tree.
 *
 * A fold shrinks the rows it hides and then redraws; an unfold redraws and
 * grows the revealed rows back. Both are instant when the person asked for
 * reduced motion.
 */
function setTreeCollapsed(identifier, collapsed) {
  settlePendingFold();
  if (prefersReducedMotion()) {
    if (collapsed) state.collapsedTreeNodes.add(identifier);
    else state.collapsedTreeNodes.delete(identifier);
    renderMain();
    return;
  }
  if (!collapsed) {
    state.collapsedTreeNodes.delete(identifier);
    renderMain();
    openRowsAnimated(treeRowsUnder(identifier));
    return;
  }
  const rows = treeRowsUnder(identifier);
  if (!rows.length) {
    state.collapsedTreeNodes.add(identifier);
    renderMain();
    return;
  }
  state.treeFoldTimer = closeRowsAnimated(rows, () => {
    state.treeFoldTimer = null;
    state.collapsedTreeNodes.add(identifier);
    renderMain();
  });
}

/** What a click on a tree row's background does: fold the row, or nothing at all.

Only a row with phases under it answers: a row's name is its link to the
metric's card, so a click beside the name must not navigate anywhere.
*/
function treeRowClick(node) {
  if (node.children.length) setTreeCollapsed(node.id, !state.collapsedTreeNodes.has(node.id));
}

/**
 * A tree row's fold icon, on a row that has phases under it.
 *
 * It is a mark, not a control: the row's whole left side is the target, so a
 * leaf gets the same width of empty space and every name lines up.
 */
function treeChevron(node) {
  const depthPad = node.depth * 1.2;
  if (!node.children.length) return h('span', { class: 'tree-chevron-gap', style: `margin-left: ${depthPad}em` });
  const collapsed = state.collapsedTreeNodes.has(node.id);
  return h(
    'span',
    {
      class: `tree-chevron${collapsed ? '' : ' open'}`,
      style: `margin-left: ${depthPad}em`,
      title: collapsed ? 'Expand' : 'Collapse',
      'aria-hidden': 'true',
    },
    h('span', { class: 'tree-chevron-mark' }),
  );
}

/** The headline metrics: the Totals group, or else the first group's judged metrics. */
function headlineRows(rows) {
  let chosen = rows.filter((row) => row.group === 'Totals' && row.better !== null);
  if (!chosen.length) {
    const firstGroup = rows[0]?.group;
    chosen = rows.filter((row) => row.group === firstGroup && row.better !== null);
  }
  return chosen.slice(0, 6);
}

/** A verdict tag: the word, tinted by the verdict. */
function verdictTag(row) {
  const word = VERDICT_WORDS[row.verdict];
  if (!word) return null;
  return h('span', { class: `verdict-tag ${row.verdict}`, title: row.verdict_text || '' }, word);
}

/** The verdict's colour class for a card or a tile's rail. */
function railClass(row) {
  return row.verdict === 'improved' || row.verdict === 'regressed' ? row.verdict : '';
}

// =============================================================================
// Rendering
// =============================================================================

/** Redraws both columns. */
function renderAll() {
  renderSidebar();
  renderMain();
}

/** Shows a load failure in place of the report. */
function renderError(message) {
  main.replaceChildren(h('div', { class: 'empty-state error-state' }, h('h2', { text: 'Could not load measurement data' }), h('p', { text: message })));
}

// -----------------------------------------------------------------------------
// Sidebar
// -----------------------------------------------------------------------------

/** The brand, the benchmark list and the table of contents. */
function renderSidebar() {
  const catalog = state.catalog;
  sidebar.replaceChildren(
    h(
      'div',
      { class: 'sidebar-brand' },
      h('img', { class: 'sidebar-logo', src: 'pill_mark.svg', alt: '' }),
      h('span', { class: 'sidebar-wordmark', text: 'PILL' }),
      h('span', { class: 'sidebar-lab', text: 'LAB' }),
    ),
  );
  // The live capture page: a running app's capture stream, or a file as it grows.
  sidebar.appendChild(
    h(
      'div',
      { class: 'sidebar-section' },
      h('div', { class: 'sidebar-section-label', text: 'Live' }),
      h(
        'a',
        { class: 'category-option', href: '/live' },
        h('span', { text: 'Live capture' }),
        h('span', { class: 'count', text: '›' }),
      ),
    ),
  );
  if (!catalog) return;

  // The benchmark list, with each one's stored run count; benchmarks that
  // actually have runs come first so empty ones do not bury them.
  const ordered = [...catalog.benchmarks].sort((first, second) => Number(second.runs.length > 0) - Number(first.runs.length > 0));
  const withRuns = ordered.filter((benchmark) => benchmark.runs.length > 0);
  const withoutRuns = ordered.filter((benchmark) => benchmark.runs.length === 0);
  const picker = h('div', { class: 'category-picker' });
  const addOption = (benchmark) => {
    picker.appendChild(
      h(
        'button',
        {
          type: 'button',
          class: `category-option${benchmark.name === state.benchmark ? ' active' : ''}${benchmark.runs.length ? '' : ' empty'}`,
          'aria-current': benchmark.name === state.benchmark ? 'true' : null,
          onclick: () => {
            if (benchmark.name !== state.benchmark) selectBenchmark(benchmark.name);
          },
        },
        h('span', { text: benchmark.title }),
        h('span', { class: 'count', text: String(benchmark.runs.length) }),
      ),
    );
  };
  for (const benchmark of withRuns) addOption(benchmark);
  if (withoutRuns.length) {
    picker.appendChild(h('div', { class: 'category-divider', text: withoutRuns.length === 1 ? 'No stored runs' : `No stored runs (${withoutRuns.length})` }));
    for (const benchmark of withoutRuns) addOption(benchmark);
  }
  sidebar.appendChild(h('div', { class: 'sidebar-section' }, h('div', { class: 'sidebar-section-label', text: 'Benchmarks' }), picker));

  // The table of contents: one entry per metric, grouped, with a sparkline of
  // its samples and a dot for its verdict.
  const rows = state.measurement ? metricRows() : [];
  if (!rows.length) return;
  const scroll = h('div', { class: 'sidebar-scroll' });
  const filter = h('input', {
    class: 'search-input',
    type: 'search',
    placeholder: 'Filter metrics...',
    value: state.tocFilter,
    oninput: (event) => {
      state.tocFilter = event.target.value;
      applyTocFilter(scroll);
    },
  });
  scroll.appendChild(h('div', { class: 'sidebar-section-label', text: `${rows.length} metrics` }));
  scroll.appendChild(filter);
  for (const [groupName, groupRows] of groupBy(rows)) {
    const group = h('div', { class: 'toc-group' }, h('div', { class: 'toc-group-header', text: groupName }));
    for (const row of groupRows) {
      const item = h(
        'button',
        { type: 'button', class: 'toc-item', 'data-name': `${row.label} ${row.group} ${row.id}`.toLowerCase(), onclick: () => focusMetric(row.id) },
        h('span', { class: `direction-dot ${row.verdict}` }),
        sparkline(row.currentSamples),
        h('span', { text: row.label }),
      );
      group.appendChild(item);
    }
    scroll.appendChild(group);
  }
  sidebar.appendChild(scroll);
  applyTocFilter(scroll);
}

/** Hides the table-of-contents entries (and empty groups) the filter rules out. */
function applyTocFilter(scroll) {
  const needle = state.tocFilter.trim().toLowerCase();
  for (const group of scroll.querySelectorAll('.toc-group')) {
    let visible = 0;
    for (const item of group.querySelectorAll('.toc-item')) {
      const show = !needle || item.dataset.name.includes(needle);
      item.hidden = !show;
      if (show) visible += 1;
    }
    group.hidden = visible === 0;
  }
}

/** `rows` grouped by `group`, keeping the first-seen order. */
function groupBy(rows) {
  const groups = new Map();
  for (const row of rows) {
    const name = row.group || 'Other';
    if (!groups.has(name)) groups.set(name, []);
    groups.get(name).push(row);
  }
  return groups;
}

// -----------------------------------------------------------------------------
// Main column
// -----------------------------------------------------------------------------

/** The report for the current selection, top to bottom. */
function renderMain() {
  hideTooltip();
  const benchmark = selectedBenchmark();
  main.replaceChildren();
  if (!benchmark) {
    main.appendChild(h('div', { class: 'empty-state' }, h('h2', { text: 'No benchmarks found' }), h('p', { text: 'Add a devops/benchmarks/bench_<name>.py script.' })));
    return;
  }
  main.appendChild(h('h1', { text: benchmark.title }));
  main.appendChild(h('p', { class: 'subtitle', text: state.measurement?.label ? `${state.measurement.label} · ${benchmark.description}` : benchmark.description }));
  if (benchmark.runs.length) main.appendChild(renderPickers(benchmark));
  if (state.measurement) main.appendChild(renderEnvironments());
  main.appendChild(renderRunPanel(benchmark));

  if (!benchmark.runs.length || !state.measurement) {
    main.appendChild(
      h(
        'div',
        { class: 'empty-state' },
        h('h2', { text: `No ${benchmark.title} measurements yet` }),
        h('p', { text: 'Run the benchmark with the Run button above, or from a console, and it appears here.' }),
        h('pre', { text: `python devops/benchmarks/pill_lab.py run ${benchmark.name}` }),
      ),
    );
    main.appendChild(renderFooter());
    return;
  }

  const rows = metricRows();
  const headlines = headlineRows(rows);
  if (headlines.length) main.appendChild(renderStatTiles(headlines));
  const banner = renderBanner(rows);
  if (banner) main.appendChild(banner);
  const drift = renderLogTokens();
  if (drift) main.appendChild(drift);
  const overview = renderOverview(headlines);
  if (overview) main.appendChild(overview);
  const breakdowns = renderBreakdowns(rows);
  if (breakdowns) main.appendChild(breakdowns);
  const history = renderHistory(headlines);
  if (history) main.appendChild(history);
  main.appendChild(renderAllMetricsTable(rows));
  main.appendChild(renderTopBar());
  main.appendChild(renderMetricCards(rows));
  main.appendChild(renderFooter());
}

// -----------------------------------------------------------------------------
// Pickers and environments
// -----------------------------------------------------------------------------

/** One picker option's text: time, commit, label, metric count. */
function runOptionText(run) {
  const parts = [formatTimestamp(run.timestamp), `${run.git_commit_short}${run.git_dirty ? '*' : ''}`];
  if (run.label) parts.push(run.label);
  parts.push(`${run.metric_count}m`);
  return parts.join(' · ');
}

/** The Measurement and Compare against selects in their card. */
function renderPickers(benchmark) {
  const runSelect = h('select', {
    class: 'run-select',
    onchange: (event) => {
      state.currentRun = event.target.value;
      if (state.baselineRun === state.currentRun) state.baselineRun = null;
      state.openCards.clear();
      void loadSelection();
    },
  });
  for (const run of benchmark.runs) runSelect.appendChild(h('option', { value: run.run_id, text: runOptionText(run), selected: run.run_id === state.currentRun }));
  const baselineSelect = h('select', {
    class: 'run-select',
    disabled: benchmark.runs.length < 2,
    onchange: (event) => {
      state.baselineRun = event.target.value || null;
      state.openCards.clear();
      void loadSelection();
    },
  });
  baselineSelect.appendChild(h('option', { value: '', text: benchmark.runs.length < 2 ? 'No other measurement to compare against' : 'No baseline', selected: !state.baselineRun }));
  for (const run of benchmark.runs) {
    if (run.run_id === state.currentRun) continue;
    baselineSelect.appendChild(h('option', { value: run.run_id, text: runOptionText(run), selected: run.run_id === state.baselineRun }));
  }
  const rules = state.catalog.rules;
  return h(
    'div',
    { class: 'benchmark-pickers' },
    h(
      'div',
      { class: 'measurement-picker-grid' },
      h('div', { class: 'sidebar-section' }, h('div', { class: 'sidebar-section-label', text: `Measurement (${benchmark.runs.length})` }), runSelect),
      h(
        'div',
        { class: 'sidebar-section' },
        h('div', { class: 'sidebar-section-label', text: 'Compare against' }),
        baselineSelect,
        h('p', {
          class: 'baseline-hint',
          text: `A change counts past ${(rules.noise_threshold * 100).toFixed(0)}% and the unit's absolute floor when the rank test separates the runs (p < ${rules.significance_level}) with at least ${rules.minimum_samples} samples a side; anything smaller is reported as unchanged or noise.`,
        }),
      ),
    ),
  );
}

/** The link / broken-link icon between the two environment panels. */
function linkIcon(same) {
  const namespace = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(namespace, 'svg');
  for (const [key, value] of Object.entries({ width: 16, height: 16, viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor', 'stroke-width': 2, 'stroke-linecap': 'round', 'stroke-linejoin': 'round' })) {
    svg.setAttribute(key, String(value));
  }
  const shapes = [
    ['path', { d: 'M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71' }],
    ['path', { d: 'M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71' }],
  ];
  if (!same) shapes.push(['line', { x1: 21, y1: 21, x2: 3, y2: 3 }]);
  for (const [tag, attributes] of shapes) {
    const shape = document.createElementNS(namespace, tag);
    for (const [key, value] of Object.entries(attributes)) shape.setAttribute(key, String(value));
    svg.appendChild(shape);
  }
  return svg;
}

/** The key/value sections one environment panel shows. */
function environmentSections(document) {
  const git = document.git || {};
  const environment = document.environment || {};
  const command = document.command || {};
  const parameters = document.parameters || {};
  return [
    ['Run', [
      ['run id', document.run_id],
      ['timestamp', formatTimestamp(document.timestamp)],
      ['label', document.label],
      ['took', command.duration_seconds ? `${command.duration_seconds.toFixed(1)} s` : null],
      ['command', (command.argv || []).join(' ')],
    ]],
    ['Git', [
      ['branch', git.branch],
      ['commit', git.available ? `${git.commit_short}${git.dirty ? ` (+${git.dirty_file_count} dirty)` : ''}` : 'unavailable'],
      ['subject', git.subject],
      ['commit date', formatTimestamp(git.commit_date)],
    ]],
    ['Parameters', Object.entries(parameters).map(([name, value]) => [name, typeof value === 'object' ? JSON.stringify(value) : String(value)])],
    ['Machine', [
      ['os', environment.os ? `${environment.os} ${environment.os_version || ''}`.trim() : null],
      ['cpu', environment.cpu],
      ['cores', environment.physical_cores ? `${environment.physical_cores} physical, ${environment.logical_cpus} logical` : environment.logical_cpus],
      ['memory', environment.ram_gb ? `${environment.ram_gb} GB` : null],
      ['power plan', environment.power_plan],
      ['hostname', environment.hostname],
      ['python', environment.python],
    ]],
    ['Toolchain', [
      ['rustc', environment.rustc],
      ['cargo', environment.cargo],
      ['host triple', environment.host_triple],
      ['dotnet', environment.dotnet],
    ]],
  ];
}

/** The two environment panels side by side, with the link icon between them. */
function renderEnvironments() {
  const current = state.measurement;
  const baseline = state.baselineMeasurement;
  const currentSections = environmentSections(current);
  const baselineSections = baseline ? environmentSections(baseline) : null;
  // A row differs when the other side holds another value under the same key.
  const otherValue = (sections, heading, key) => sections?.find(([name]) => name === heading)?.[1].find(([rowKey]) => rowKey === key)?.[1];
  const settingDifferences = [...(state.comparison?.parameter_differences || []), ...(state.comparison?.environment_differences || [])];
  const panel = (document, sections, otherSections, side) => {
    const open = state.openEnvironments.has(side);
    const element = h('div', { class: `info-panel${open ? '' : ' collapsed'}` });
    const environment = document.environment || {};
    const hint = [side === 'current' ? 'run' : 'baseline', formatTimestamp(document.timestamp), environment.rustc ? environment.rustc.split(' (')[0] : null, `schema v${document.schema_version}`].filter(Boolean).join(' · ');
    const toggleEnvironment = () => {
      if (state.openEnvironments.has(side)) state.openEnvironments.delete(side);
      else state.openEnvironments.add(side);
      const collapsed = element.classList.toggle('collapsed');
      header.setAttribute('aria-expanded', collapsed ? 'false' : 'true');
    };
    const header = h(
        'div',
        {
          class: 'info-panel-header',
          role: 'button',
          tabindex: '0',
          'aria-expanded': open ? 'true' : 'false',
          onclick: toggleEnvironment,
          onkeydown: activateOnKey(toggleEnvironment),
        },
        h('span', { class: 'collapse-icon', text: '▾' }),
        h('span', { text: 'environment' }),
        h('span', { class: 'panel-hint', text: hint }),
    );
    element.appendChild(header);
    const body = h('div', { class: 'info-panel-body' });
    for (const [heading, rows] of sections) {
      const visible = rows.filter(([, value]) => value !== null && value !== undefined && value !== '');
      if (!visible.length) continue;
      body.appendChild(h('div', { class: 'kv-heading', text: heading }));
      const grid = h('div', { class: 'kv-grid' });
      for (const [key, value] of visible) {
        const differs = otherSections !== null && heading !== 'Run' && otherValue(otherSections, heading, key) !== value;
        grid.appendChild(h('div', { class: `kv-row${differs ? ' differs' : ''}` }, h('span', { class: 'kv-key', text: key }), h('span', { class: 'kv-value', text: String(value) })));
      }
      body.appendChild(grid);
    }
    if (document.notes?.length) body.appendChild(h('ul', { class: 'note-list' }, ...document.notes.map((note) => h('li', { text: note }))));
    element.appendChild(body);
    return element;
  };
  const grid = h('div', { class: 'environments-grid' }, panel(current, currentSections, baselineSections, 'current'));
  if (baseline) {
    const same = settingDifferences.length === 0;
    grid.appendChild(
      h(
        'div',
        {
          class: `environment-link ${same ? 'same' : 'different'}`,
          title: same ? 'Same settings and machine (commit excluded)' : `Different: ${settingDifferences.map((difference) => difference.name).join(', ')}`,
        },
        linkIcon(same),
      ),
    );
    grid.appendChild(panel(baseline, baselineSections, currentSections, 'baseline'));
  }
  return grid;
}

// -----------------------------------------------------------------------------
// The run panel: start a benchmark and follow its output
// -----------------------------------------------------------------------------

/** The form value of one benchmark option: what the person changed, else its default. */
function optionKey(benchmark, option) {
  return `${benchmark.name}:${option.dest || option.name}`;
}

function optionValue(benchmark, option) {
  const key = optionKey(benchmark, option);
  if (state.runOptions.has(key)) return state.runOptions.get(key);
  if (option.kind === 'flag') return Boolean(option.default);
  if (option.default === null || option.default === undefined) return '';
  return String(option.default);
}

/** Quotes an argument for the server's shlex.split when it needs it. */
function quoteArgument(value) {
  if (!value || /^[A-Za-z0-9_@%+=:,./\\-]+$/.test(value)) return value;
  return `"${value.replace(/(["\\])/g, '\\$1')}"`;
}

/** The command-line arguments the run panel's visible options and extra text describe. */
function buildArguments(benchmark) {
  const parts = [];
  for (const option of benchmark.options || []) {
    const value = optionValue(benchmark, option);
    if (option.kind === 'flag') {
      if (Boolean(value) !== Boolean(option.default)) parts.push(option.name);
      continue;
    }
    const text = String(value ?? '').trim();
    if (!text) continue;
    if (option.kind !== 'multiple' && option.default !== null && option.default !== undefined && String(option.default) === text) continue;
    const values = option.kind === 'multiple' ? text.split(/[\s,]+/).filter(Boolean) : [text];
    for (const entry of values) parts.push(option.name, quoteArgument(entry));
  }
  const extra = (state.lastArguments[benchmark.name] || '').trim();
  if (extra) parts.push(extra);
  return parts.join(' ');
}

function commandPreview(benchmark) {
  const argumentsText = buildArguments(benchmark);
  return `python devops/benchmarks/pill_lab.py run ${benchmark.name}${argumentsText ? ` ${argumentsText}` : ''}`;
}

/** One visible control for an argparse option a benchmark declares. */
function optionControl(benchmark, option, onchange) {
  const value = optionValue(benchmark, option);
  const commit = (next) => {
    state.runOptions.set(optionKey(benchmark, option), next);
    onchange();
  };
  let control;
  if (option.kind === 'flag') {
    control = h('input', { type: 'checkbox', checked: Boolean(value), onchange: (event) => commit(event.target.checked) });
  } else if (option.kind === 'choice' && option.choices?.length) {
    control = h('select', { class: 'run-option-input', onchange: (event) => commit(event.target.value) });
    const choices = [...new Set(option.choices.map(String))];
    if (value && !choices.includes(String(value))) choices.unshift(String(value));
    for (const choice of choices) control.appendChild(h('option', { value: choice, text: choice }));
    control.value = String(value || choices[0] || '');
  } else if (option.kind === 'integer' || option.kind === 'number') {
    control = h('input', {
      class: 'run-option-input',
      type: 'number',
      step: option.kind === 'integer' ? '1' : 'any',
      value: String(value),
      placeholder: option.default === null || option.default === undefined ? '' : String(option.default),
      oninput: (event) => commit(event.target.value),
    });
  } else if (option.kind === 'multiple') {
    control = h('input', {
      class: 'run-option-input',
      type: 'text',
      value: String(value),
      placeholder: option.choices?.length ? option.choices.join(', ') : 'comma or space separated',
      oninput: (event) => commit(event.target.value),
    });
  } else {
    control = h('input', {
      class: 'run-option-input',
      type: 'text',
      value: String(value),
      placeholder: option.default === null || option.default === undefined ? '' : String(option.default),
      oninput: (event) => commit(event.target.value),
    });
  }
  return h(
    'label',
    { class: `run-option${option.kind === 'flag' ? ' run-option-flag' : ''}`, title: option.help || '' },
    h('span', { class: 'run-option-name', text: option.name }),
    control,
  );
}

/** The benchmark's name, state chips, visible options, Run/Stop and the terminal. */
function renderRunPanel(benchmark) {
  const panel = h('div', { class: 'benchmark-run-panel' });
  if (!benchmark.has_script) return panel;
  const job = state.job && state.job.benchmark === benchmark.name ? state.job : null;
  const phase = job ? job.state : 'idle';
  const running = phase === 'running';
  const otherRunning = state.job && state.job.state === 'running' && state.job.benchmark !== benchmark.name;

  const chips = h('div', { class: 'tests-state-chips' }, h('span', { class: `meta-chip state-${phase}` }, h('span', { class: 'meta-key', text: 'state' }), h('span', { text: phase })));
  if (job && job.exit_code !== null && job.exit_code !== undefined) {
    chips.appendChild(h('span', { class: 'meta-chip' }, h('span', { class: 'meta-key', text: 'exit' }), h('span', { text: String(job.exit_code) })));
  }
  if (otherRunning) chips.appendChild(h('span', { class: 'meta-chip state-running', text: `${state.job.benchmark} is running` }));

  const preview = h('code', { class: 'run-command-preview', text: commandPreview(benchmark) });
  const refreshPreview = () => {
    preview.textContent = commandPreview(benchmark);
  };
  const input = h('input', {
    class: 'search-input',
    type: 'text',
    spellcheck: 'false',
    placeholder: `Extra arguments, e.g. --repetitions ${benchmark.default_repetitions ?? 5} --label my-change`,
    value: state.lastArguments[benchmark.name] || '',
    title: `Additional arguments for pill_lab.py run ${benchmark.name}`,
    oninput: (event) => {
      state.lastArguments[benchmark.name] = event.target.value;
      refreshPreview();
    },
  });
  const runButton = h('button', {
    class: `test-run-button ${running ? '' : 'primary'}`,
    type: 'button',
    disabled: running || otherRunning,
    text: running ? 'Running…' : phase === 'idle' ? 'Run' : 'Run again',
    onclick: () => startJob(benchmark),
  });
  input.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && !runButton.disabled) startJob(benchmark);
  });
  const controls = h('div', { class: 'benchmark-run-controls' }, input, running ? h('button', { class: 'test-run-button', type: 'button', text: 'Stop', onclick: stopJob }) : null, runButton);
  panel.appendChild(h('div', { class: 'benchmark-run-head' }, h('div', { class: 'benchmark-run-titles' }, h('span', { class: 'benchmark-run-title', text: benchmark.name }), chips), controls));

  const options = benchmark.options || [];
  if (options.length) {
    panel.appendChild(
      h(
        'div',
        { class: 'run-options-panel' },
        h('div', { class: 'run-options-title', text: 'Options' }),
        h('div', { class: 'run-options' }, ...options.map((option) => optionControl(benchmark, option, refreshPreview))),
        h('div', { class: 'run-command' }, h('span', { class: 'run-command-label', text: 'Command' }), preview),
      ),
    );
  }

  // The terminal: folded until a run starts or a person opens it.
  const open = state.terminalOpen || running;
  const toggleTerminal = () => {
    state.terminalOpen = terminal.classList.contains('collapsed');
    terminal.classList.toggle('collapsed');
  };
  const terminal = h(
    'div',
    { class: `tests-terminal${open ? '' : ' collapsed'}` },
    h(
      'div',
      {
        class: 'tests-terminal-head',
        role: 'button',
        tabindex: '0',
        'aria-expanded': open ? 'true' : 'false',
        onclick: toggleTerminal,
        onkeydown: activateOnKey(toggleTerminal),
      },
      h('span', { class: 'tests-terminal-head-left' }, h('span', { class: 'tests-terminal-toggle', text: '▾' }), h('span', { text: `Terminal — ${benchmark.name}` })),
      h('span', { class: `tests-terminal-dot ${phase}`, text: phase === 'idle' ? 'idle' : running ? 'running' : 'ended' }),
    ),
  );
  const body = h('pre', { class: 'tests-terminal-body', id: 'terminal', text: job ? state.jobOutput : '' });
  terminal.appendChild(body);
  panel.appendChild(terminal);
  queueMicrotask(() => {
    body.scrollTop = body.scrollHeight;
  });
  if (job && job.state !== 'running') {
    panel.appendChild(h('div', { class: `test-outcome ${job.state}` }, h('span', { text: job.state.toUpperCase() }), job.exit_code !== null ? h('span', { class: 'mono', text: `exit code ${job.exit_code}` }) : null));
  }
  return panel;
}

/** Replaces only the run panel, leaving the report's charts and tables alone. */
function redrawRunPanel(benchmark = selectedBenchmark()) {
  if (!benchmark) return;
  const existing = main.querySelector('.benchmark-run-panel');
  if (existing) existing.replaceWith(renderRunPanel(benchmark));
  else renderMain();
}

/** Starts a job for `benchmark` with its visible options and extra arguments, then polls it. */
async function startJob(benchmark) {
  const argumentsText = buildArguments(benchmark);
  try {
    state.job = await api('/api/jobs', { benchmark: benchmark.name, arguments: argumentsText });
  } catch (error) {
    state.job = { benchmark: benchmark.name, state: 'failed', exit_code: null };
    state.jobOutput = `Could not start: ${error.message}\n`;
    redrawRunPanel(benchmark);
    return;
  }
  state.jobOutput = state.job.output || '';
  state.jobOffset = state.job.next_offset || 0;
  state.terminalOpen = true;
  redrawRunPanel(benchmark);
  void pollJob();
}

/** Appends the job's new output until it ends; then refreshes and shows the new run. */
async function pollJob() {
  const job = state.job;
  if (!job || job.state !== 'running') return;
  let snapshot;
  try {
    snapshot = await api(`/api/jobs/${job.id}?offset=${state.jobOffset}`);
  } catch {
    window.setTimeout(pollJob, 1500);
    return;
  }
  state.jobOutput += snapshot.output;
  state.jobOffset = snapshot.next_offset;
  state.job = { ...snapshot, output: '' };
  const terminal = document.getElementById('terminal');
  if (terminal && snapshot.output) {
    const atBottom = terminal.scrollHeight - terminal.scrollTop - terminal.clientHeight < 40;
    terminal.appendChild(document.createTextNode(snapshot.output));
    if (atBottom) terminal.scrollTop = terminal.scrollHeight;
  }
  if (snapshot.state === 'running') {
    window.setTimeout(pollJob, 600);
    return;
  }
  // The run ended: refresh, and on success show the new run against the one
  // that was under test before it.
  const previousCurrent = state.benchmark === snapshot.benchmark ? state.currentRun : null;
  await refreshCatalog();
  if (snapshot.state === 'passed' && state.benchmark === snapshot.benchmark) {
    const newest = selectedBenchmark()?.runs[0]?.run_id || null;
    selectBenchmark(snapshot.benchmark, newest, previousCurrent && previousCurrent !== newest ? previousCurrent : undefined);
  } else if (state.benchmark === snapshot.benchmark) {
    redrawRunPanel();
  }
}

/** Loads a finished job's output into the run panel after a reload. */
async function restoreFinishedJob(summary) {
  state.job = { ...summary };
  state.jobOffset = 0;
  state.jobOutput = '';
  try {
    const snapshot = await api(`/api/jobs/${encodeURIComponent(summary.id)}?offset=0`);
    if (!state.job || state.job.id !== summary.id || state.job.state === 'running') return;
    state.job = { ...snapshot, output: '' };
    state.jobOffset = snapshot.next_offset || 0;
    state.jobOutput = snapshot.output || '';
    if (state.benchmark === snapshot.benchmark) redrawRunPanel();
  } catch {
    // The job has left the server's bounded history; the summary still shows.
  }
}

/** Asks the server to stop the running job. */
async function stopJob() {
  if (!state.job) return;
  try {
    await api(`/api/jobs/${state.job.id}/stop`, {});
  } catch (error) {
    state.jobOutput += `\nCould not stop: ${error.message}\n`;
  }
}

// -----------------------------------------------------------------------------
// Headline tiles, banner, overview chart
// -----------------------------------------------------------------------------

/** One stat tile per headline metric, railed by its verdict. */
function renderStatTiles(headlines) {
  const row = h('div', { class: 'stat-row' });
  for (const metric of headlines) {
    const comparing = Boolean(state.comparison) && metric.relative_change !== null && metric.relative_change !== undefined;
    row.appendChild(
      h(
        'button',
        { type: 'button', class: `stat-tile ${railClass(metric)}`, onclick: () => focusMetric(metric.id), title: metric.description },
        h('div', { class: 'stat-label', text: metric.label }),
        h('div', { class: 'stat-value', text: formatValue(metric.current?.median, metric.unit) }),
        comparing
          ? h('div', { class: `stat-delta change-${metric.verdict}`, text: `${formatRatioPercent(metric.relative_change)} · ${shortVerdict(metric)}` })
          : h('div', { class: 'stat-delta change-single', text: `median of ${metric.current?.count ?? 0} sample(s)` }),
      ),
    );
  }
  return row;
}

/**
 * The log-token verdict: the lines this benchmark reads, and any that have gone.
 *
 * A missing token is drift, not a small thing - the phase it marks silently
 * folds into the one before it - so it is reported whether or not the run is
 * being compared.
 */
function renderLogTokens() {
  const report = state.measurement?.attachments?.log_tokens;
  if (!report || !report.declared) return null;
  const missing = report.missing || [];
  if (!missing.length) {
    return h(
      'p',
      { class: 'log-tokens ok' },
      h('span', { class: 'log-tokens-mark', text: '✓' }),
      `${report.declared} of ${report.declared} log tokens matched: every line this benchmark reads is still there.`,
    );
  }
  return h(
    'div',
    { class: 'banner drift-banner' },
    h('strong', { text: `Log drift: ${missing.length} of ${report.declared} log tokens did not appear, so the phases they mark may not measure what they say.` }),
    h(
      'ul',
      {},
      ...missing.map((token) =>
        h(
          'li',
          {},
          h('span', { class: 'log-token-label', text: token.label }),
          token.launches_missing ? h('span', { class: 'log-token-where', text: ` (${token.launches_missing} of ${report.launches} launches)` }) : null,
          h('code', { class: 'log-token-pattern', text: token.pattern }),
          token.description ? h('span', { class: 'log-token-description', text: token.description }) : null,
        ),
      ),
    ),
  );
}

/** The amber banner listing regressions (or the green one listing improvements). */
function renderBanner(rows) {
  if (!state.comparison) return null;
  const regressed = rows.filter((row) => row.verdict === 'regressed');
  const improved = rows.filter((row) => row.verdict === 'improved');
  const list = (items) =>
    h(
      'ul',
      {},
      ...items.slice(0, 5).map((row) => h('li', { text: `${row.label}: ${shortVerdict(row)}` })),
      items.length > 5 ? h('li', { text: `... and ${items.length - 5} more` }) : null,
    );
  if (regressed.length) {
    return h('div', { class: 'banner' }, h('strong', { text: `${regressed.length} metric${regressed.length === 1 ? '' : 's'} regressed against the selected baseline:` }), list(regressed));
  }
  if (improved.length) {
    return h('div', { class: 'banner improved-banner' }, h('strong', { text: `${improved.length} metric${improved.length === 1 ? '' : 's'} improved against the selected baseline:` }), list(improved));
  }
  return null;
}

/** The headline metrics of one unit as bars: this run in blue, the baseline in grey. */
function renderOverview(headlines) {
  if (!headlines.length) return null;
  const unit = headlines[0].unit;
  const sameUnit = headlines.filter((row) => row.unit === unit);
  const lowerIsBetter = sameUnit.every((row) => row.better === 'lower');
  const chart = barChart({
    categories: sameUnit.map((row) => ({ label: row.label, current: row.current?.median ?? null, baseline: row.baseline?.median ?? null })),
    format: (value) => formatValue(value, unit),
    axisTitle: `Median (${unitLabel(unit)})`,
  });
  return h(
    'div',
    { class: 'section' },
    h('h2', { text: 'Headline metrics' }),
    h('p', { class: 'section-hint', text: `Median of each headline metric${state.comparison ? ', this run against the baseline' : ''}${lowerIsBetter ? '; lower is better' : ''}.` }),
    h('div', { class: 'chart-block' }, chart),
  );
}

// -----------------------------------------------------------------------------
// Breakdowns: consecutive phases as phase bars
// -----------------------------------------------------------------------------

// The reload phases keep the colour they always had; other phases take the
// extra slots in order, and anything past them folds into the rest colour.
const NAMED_PHASE_COLORS = { build: '--phase-build', stage: '--phase-stage', load: '--phase-load', init: '--phase-init', migrate: '--phase-migrate', rest: '--phase-rest' };
const EXTRA_PHASE_COLORS = ['--phase-build', '--phase-stage', '--phase-load', '--phase-init', '--phase-migrate', '--phase-extra-1', '--phase-extra-2', '--phase-extra-3'];

/** The colour of each phase of a breakdown, in order. */
function phaseColors(identifiers) {
  const usesNamedPhases = identifiers.some((identifier) => identifier.split('.').pop() in NAMED_PHASE_COLORS && identifier.split('.').pop() !== 'rest');
  let extraIndex = usesNamedPhases ? 5 : 0;
  return identifiers.map((identifier) => {
    const last = identifier.split('.').pop();
    if (usesNamedPhases && NAMED_PHASE_COLORS[last]) return cssColor(NAMED_PHASE_COLORS[last]);
    const name = EXTRA_PHASE_COLORS[extraIndex];
    extraIndex += 1;
    return name ? cssColor(name) : cssColor('--phase-rest');
  });
}

/** The labels' shared `Prefix: `, dropped inside a card that names it already. */
function sharedPrefix(labels) {
  if (labels.length < 2) return '';
  const colon = labels[0].indexOf(': ');
  if (colon < 0) return '';
  const prefix = labels[0].slice(0, colon + 2);
  return labels.every((label) => label.startsWith(prefix)) ? prefix : '';
}

/** One phase bar: a segment per phase, sized by its share of `total`. */
function phaseBar(phases, colors, total, side, format) {
  const bar = h('div', { class: `phase-bar ${side}` });
  phases.forEach((phase, index) => {
    const value = side === 'baseline' ? phase.baseline : phase.current;
    if (!Number.isFinite(value) || value <= 0) return;
    const share = (value / total) * 100;
    const segment = h('div', { class: 'phase-segment', title: `${phase.label}: ${format(value)} (${share.toFixed(1)}%)` });
    segment.style.width = `${share}%`;
    segment.style.background = colors[index];
    bar.appendChild(segment);
  });
  return bar;
}

/** One case card per breakdown: its total, phase bars, legend and table. */
function renderBreakdowns(rows) {
  // A tree breakdown's phases are already the metric tree; it gets no card.
  const breakdowns = (state.measurement?.breakdowns || []).filter((breakdown) => !breakdown.tree);
  if (!breakdowns.length) return null;
  const byId = new Map(rows.map((row) => [row.id, row]));
  const section = h(
    'div',
    { class: 'section' },
    h('h2', { text: 'Breakdowns' }),
    h('p', { class: 'section-hint', text: 'Consecutive phases, each the median over the repetitions. The top bar is this run, the thin one the baseline.' }),
  );
  for (const breakdown of breakdowns) {
    const phaseRows = breakdown.metric_ids.map((identifier) => byId.get(identifier)).filter(Boolean);
    if (!phaseRows.length) continue;
    const unit = phaseRows[0].unit;
    const format = (value) => formatValue(value, unit);
    const prefix = sharedPrefix(phaseRows.map((row) => row.label));
    const phases = phaseRows.map((row) => ({ row, label: row.label.slice(prefix.length), current: row.current?.median ?? null, baseline: row.baseline?.median ?? null }));
    const colors = phaseColors(phaseRows.map((row) => row.id));
    const total = breakdown.total_metric_id ? byId.get(breakdown.total_metric_id) : null;
    const currentTotal = total?.current?.median ?? phases.reduce((sum, phase) => sum + (phase.current || 0), 0);
    const baselineTotal = total?.baseline?.median ?? phases.reduce((sum, phase) => sum + (phase.baseline || 0), 0);
    const scale = Math.max(currentTotal, baselineTotal, 1e-9);

    const card = h('div', { class: `case-card ${total ? railClass(total) : ''}` });
    card.appendChild(
      h(
        'div',
        { class: 'case-card-header' },
        h('h3', { text: breakdown.label }),
        h('span', { class: 'case-session', text: `${phases.length} phases` }),
        h('span', { class: 'case-headline', text: format(currentTotal) }),
        total && state.comparison && total.relative_change !== null ? h('span', { class: `case-delta change-${total.verdict}`, text: `${formatRatioPercent(total.relative_change)} · ${shortVerdict(total)}` }) : null,
      ),
    );
    if (breakdown.description) card.appendChild(h('p', { class: 'case-description', text: breakdown.description }));
    card.appendChild(h('div', { class: 'phase-row' }, h('span', { class: 'phase-row-label', text: 'this run' }), phaseBar(phases, colors, scale, 'current', format)));
    if (state.comparison) card.appendChild(h('div', { class: 'phase-row' }, h('span', { class: 'phase-row-label', text: 'baseline' }), phaseBar(phases, colors, scale, 'baseline', format)));

    const legend = h('div', { class: 'phase-legend' });
    phases.forEach((phase, index) => {
      if (!Number.isFinite(phase.current)) return;
      const swatch = h('span', { class: 'legend-swatch' });
      swatch.style.background = colors[index];
      legend.appendChild(h('span', { class: 'legend-entry' }, swatch, h('span', { text: `${phase.label} ${format(phase.current)} · ${((phase.current / Math.max(currentTotal, 1e-9)) * 100).toFixed(1)}%` })));
    });
    card.appendChild(legend);

    const comparing = Boolean(state.comparison);
    const table = h(
      'table',
      { class: 'data-table' },
      tableHead(['Phase', { text: 'This run', class: 'numeric' }, { text: 'Share', class: 'numeric' }, ...(comparing ? [{ text: 'Baseline', class: 'numeric' }, { text: 'Δ Baseline', class: 'numeric' }, 'Verdict'] : [])]),
    );
    const body = h('tbody');
    phases.forEach((phase, index) => {
      const swatch = h('span', { class: 'legend-swatch' });
      swatch.style.background = colors[index];
      swatch.style.display = 'inline-block';
      swatch.style.width = '8px';
      swatch.style.height = '8px';
      swatch.style.borderRadius = '2px';
      body.appendChild(
        tableRow([
          { node: h('span', { class: 'metric-link', onclick: () => focusMetric(phase.row.id) }, swatch, phase.label) },
          { text: format(phase.current), class: 'numeric' },
          { text: Number.isFinite(phase.current) ? `${((phase.current / Math.max(currentTotal, 1e-9)) * 100).toFixed(1)}%` : '-', class: 'numeric' },
          ...(comparing
            ? [
                { text: format(phase.baseline), class: 'numeric' },
                { text: formatRatioPercent(phase.row.relative_change), class: `numeric change-${phase.row.verdict}` },
                { node: verdictTag(phase.row) || '' },
              ]
            : []),
        ]),
      );
    });
    table.appendChild(body);
    card.appendChild(h('div', { class: 'table-scroll' }, table));
    section.appendChild(card);
  }
  return section;
}

// -----------------------------------------------------------------------------
// History, the all-metrics table, the metric cards
// -----------------------------------------------------------------------------

/** One trend chart per headline metric across every stored run. */
function renderHistory(headlines) {
  if ((state.trend?.run_ids || []).length < 2) return null;
  const byId = new Map(state.trend.metrics.map((metric) => [metric.id, metric]));
  const charts = headlines.map((row) => byId.get(row.id)).filter(Boolean);
  if (!charts.length) return null;
  return h(
    'div',
    { class: 'section' },
    h('h2', { text: 'History' }),
    h('p', { class: 'section-hint', text: 'Median and 95% interval of every stored run. Click a point to make it the measurement; shift-click to make it the baseline.' }),
    h(
      'div',
      { class: 'chart-grid' },
      ...charts.map((metric) =>
        h(
          'div',
          { class: 'chart-block' },
          h('h4', { text: metric.label }),
          trendChart({ points: metric.points, format: (value) => formatValue(value, metric.unit), currentRunId: state.currentRun, baselineRunId: state.baselineRun, onSelectRun: selectRunFromTrend, compact: true }),
        ),
      ),
    ),
  );
}

/** A trend point click: the measurement (or with shift, the baseline). */
function selectRunFromTrend(runId, asBaseline) {
  if (asBaseline) {
    if (runId === state.currentRun) return;
    state.baselineRun = runId;
  } else {
    state.currentRun = runId;
    if (state.baselineRun === runId) state.baselineRun = null;
  }
  state.openCards.clear();
  void loadSelection();
}

/** Switches the "All metrics" layout, remembers it, and redraws. */
function setMetricView(view) {
  if (state.metricView === view) return;
  state.metricView = view;
  try {
    window.localStorage.setItem(METRIC_VIEW_STORAGE_KEY, view);
  } catch {
    // Storage can be unavailable (a private window); the choice lasts the visit.
  }
  renderMain();
}

/** One half of the tree/list switch. */
function metricViewButton(label, view) {
  return h('button', {
    type: 'button',
    class: state.metricView === view ? 'active' : '',
    text: label,
    'aria-pressed': state.metricView === view ? 'true' : 'false',
    onclick: () => setMetricView(view),
  });
}

/** The table of every metric, in the order the benchmark declared them. */
function renderAllMetricsTable(rows) {
  const comparing = Boolean(state.comparison);
  const treeMode = state.metricView === 'tree';
  const tree = treeMode ? metricTree(rows) : null;
  const ordered = treeMode
    ? flattenTree(tree)
    : rows.map((row) => ({ id: row.id, depth: 0, row, section: null, children: [], treePath: [row.id] }));
  // Rows a folded node hides, which the footer mentions separately from any a
  // `--top` cut off.
  const hiddenByCollapse = treeMode ? countTreeNodes(tree) - ordered.length : 0;
  // Every cell after the metric's name: this run, [baseline, change, p,
  // verdict] or the interval, spread and n.
  const trailingCells = comparing ? 7 : 4;
  // A fixed layout gives every column the width named here, so a row coming or
  // going cannot re-flow the ones beside it: folding a group whose longest name
  // was in it must not slide the numbers sideways. The Metric column takes
  // whatever is left, and the table keeps a floor so the fixed columns still
  // fit side by side (it scrolls sideways in a narrow window).
  const columnWidths = comparing
    ? ['48px', 'auto', '92px', '92px', '88px', '60px', '150px', '70px', '48px']
    : ['48px', 'auto', '100px', '180px', '70px', '48px'];
  const table = h(
    'table',
    { class: 'data-table metrics-table', style: `min-width: ${comparing ? 980 : 720}px` },
    h('colgroup', {}, ...columnWidths.map((width) => h('col', { style: `width: ${width}` }))),
    tableHead([
      { text: '#', class: 'rank' },
      'Metric',
      { text: 'This run', class: 'numeric' },
      ...(comparing ? [{ text: 'Baseline', class: 'numeric' }, { text: 'Δ Baseline', class: 'numeric' }, { text: 'p', class: 'numeric' }, 'Verdict'] : [{ text: '95% interval', class: 'numeric' }]),
      { text: 'Spread', class: 'numeric' },
      { text: 'N', class: 'numeric' },
    ]),
  );
  const body = h('tbody');
  let ordinal = 0;
  for (const node of ordered) {
    // A row's background folds it when it has phases under it, and is inert
    // otherwise: the name is the row's link, so the space beside it never
    // navigates. The label button opens the metric's card in both modes.
    const foldable = treeMode && node.children.length > 0;
    const leadingClick = foldable ? () => treeRowClick(node) : undefined;
    const leadingTitle = foldable ? (state.collapsedTreeNodes.has(node.id) ? 'Expand' : 'Collapse') : undefined;
    const rowClass = foldable ? 'lead-row foldable-row' : 'lead-row';
    if (node.section) {
      body.appendChild(
        tableRow(
          [
            { text: '', class: 'rank', onclick: leadingClick, title: leadingTitle },
            {
              node: h('span', { class: 'metric-section' }, treeMode ? treeChevron(node) : null, h('span', { text: `${node.section}:` })),
              onclick: leadingClick,
              title: leadingTitle,
            },
            ...Array.from({ length: trailingCells }, () => ''),
          ],
          { class: rowClass, 'data-tree-path': node.treePath.join('|'), 'data-depth': String(node.depth) },
        ),
      );
      continue;
    }
    const row = node.row;
    // A tree numbers its roots only, so the numbers stay stable while a group
    // is folded; a flat list numbers every row.
    const isRoot = !treeMode || node.depth === 0;
    if (isRoot) ordinal += 1;
    const summary = row.currentSummary || {};
    const rank = isRoot ? String(ordinal) : '';
    body.appendChild(
      tableRow(
        [
          { text: rank, class: 'rank', onclick: leadingClick, title: leadingTitle },
          {
            node: h(
              'span',
              { class: 'metric-cell' },
              treeMode ? treeChevron(node) : null,
              h(
                'button',
                {
                  type: 'button',
                  class: 'metric-link',
                  title: `Open ${row.label}`,
                  onclick: (event) => {
                    // The label is its own button; the rest of the strip folds.
                    event.stopPropagation();
                    focusMetric(row.id);
                  },
                },
                h('span', { class: `direction-dot ${row.verdict}` }),
                row.label,
                !treeMode || node.depth === 0 ? h('span', { class: 'param-badge', text: row.group }) : null,
              ),
            ),
            onclick: leadingClick,
            title: leadingTitle,
          },
          { text: formatValue(row.current?.median, row.unit), class: 'numeric' },
          ...(comparing
            ? [
                { text: formatValue(row.baseline?.median, row.unit), class: 'numeric' },
                { text: formatRatioPercent(row.relative_change), class: `numeric change-${row.verdict}` },
                { text: row.p_value !== null && row.p_value !== undefined ? row.p_value.toFixed(3) : '-', class: 'numeric' },
                { node: verdictTag(row) || '' },
              ]
            : [{ text: summary.confidence_low !== undefined ? `${formatValue(summary.confidence_low, row.unit)} – ${formatValue(summary.confidence_high, row.unit)}` : '-', class: 'numeric' }]),
          { text: summary.relative_spread !== undefined ? `${(summary.relative_spread * 100).toFixed(1)}%` : '-', class: 'numeric' },
          { text: String(summary.count ?? row.currentSamples.length), class: 'numeric' },
        ],
        { class: rowClass, 'data-tree-path': node.treePath.join('|'), 'data-depth': String(node.depth) },
      ),
    );
  }
  table.appendChild(body);
  // Each cell's content gets its own wrapper: a row's height is what its
  // tallest cell holds, so folding animates those wrappers' height to zero and
  // the row closes smoothly instead of vanishing.
  for (const row of body.querySelectorAll('tr')) {
    for (const cell of row.children) {
      const clip = h('div', { class: 'cell-clip' });
      while (cell.firstChild) clip.appendChild(cell.firstChild);
      cell.appendChild(clip);
    }
  }
  const footer = treeMode ? renderTreeFooter(tree, hiddenByCollapse) : null;
  return h(
    'div',
    { class: 'section' },
    h(
      'div',
      { class: 'section-heading' },
      h('h2', { text: 'All metrics' }),
      h(
        'div',
        { class: 'view-toggle', role: 'group', 'aria-label': 'All metrics layout' },
        metricViewButton('Tree', 'tree'),
        metricViewButton('List', 'list'),
      ),
    ),
    h('p', {
      class: 'section-hint',
      text: treeMode
        ? 'The run as a sequence: each total, its phases under it in the order they ran, and a phase’s own breakdown under the phase. A chevron (or the space beside it) folds a row’s phases away; a name is a button that opens its card.'
        : 'Every metric of this run, in the order the benchmark records them. Click a name to jump to its card.',
    }),
    h('div', { class: 'table-scroll' }, table),
    footer,
  );
}

/** Every node of the tree, folded or not. */
function countTreeNodes(nodes) {
  let total = 0;
  for (const node of nodes) total += 1 + countTreeNodes(node.children);
  return total;
}

/** The tree's own Collapse all / Expand all, and how many rows a fold hides. */
function renderTreeFooter(tree, hiddenByCollapse) {
  const foldable = [];
  const walk = (node) => {
    if (node.children.length) foldable.push(node.id);
    node.children.forEach(walk);
  };
  tree.forEach(walk);
  if (!foldable.length) return null;
  const allFolded = topLevelsFolded(tree);
  return h(
    'div',
    { class: 'tree-footer' },
    h('button', {
      type: 'button',
      text: allFolded ? 'Expand all rows' : 'Collapse all rows',
      title: allFolded ? 'Open every group again' : 'Close every top-level group, leaving what is inside them as it was',
      onclick: () => setAllTreeCollapsed(!allFolded),
    }),
    hiddenByCollapse > 0 ? h('span', { class: 'tree-footer-count', text: `${hiddenByCollapse} row(s) folded away` }) : null,
  );
}

/** Collapse all / Expand all, the metric filter and the moved-only switch. */
function renderTopBar() {
  const rows = metricRows();
  const filter = h('input', {
    class: 'search-input',
    type: 'search',
    placeholder: 'Filter metric cards...',
    value: state.metricFilter,
    oninput: (event) => {
      state.metricFilter = event.target.value;
      applyCardFilter();
    },
  });
  return h(
    'div',
    { class: 'top-bar' },
    h('button', {
      type: 'button',
      text: 'Collapse all',
      onclick: () => {
        state.openCards.clear();
        writeHash();
        renderMain();
      },
    }),
    h('button', {
      type: 'button',
      text: 'Expand all',
      onclick: () => {
        for (const row of rows) state.openCards.add(row.id);
        writeHash();
        renderMain();
      },
    }),
    state.comparison
      ? h(
          'label',
          {},
          h('input', {
            type: 'checkbox',
            checked: state.changedOnly,
            onchange: (event) => {
              state.changedOnly = event.target.checked;
              applyCardFilter();
            },
          }),
          'only metrics that moved',
        )
      : null,
    filter,
  );
}

/** Hides the cards (and empty groups) the filter and the moved-only switch rule out. */
function applyCardFilter() {
  const needle = state.metricFilter.trim().toLowerCase();
  for (const group of main.querySelectorAll('.benchmark-group')) {
    let visible = 0;
    for (const card of group.querySelectorAll('.benchmark')) {
      const matches = !needle || card.dataset.name.includes(needle);
      const moved = !state.changedOnly || CHANGED_VERDICTS.has(card.dataset.verdict);
      card.hidden = !(matches && moved);
      if (!card.hidden) visible += 1;
    }
    group.hidden = visible === 0;
  }
}

/** One group per metric group, one collapsible card per metric. */
function renderMetricCards(rows) {
  const container = h('div', { class: 'metric-cards' });
  for (const [groupName, groupRows] of groupBy(rows)) {
    const group = h(
      'div',
      { class: 'benchmark-group' },
      h('h2', { text: groupName }),
      h('p', { class: 'group-hint', text: `${groupRows.length} metric${groupRows.length === 1 ? '' : 's'}` }),
      h('hr'),
    );
    for (const row of groupRows) group.appendChild(metricCard(row));
    container.appendChild(group);
  }
  queueMicrotask(applyCardFilter);
  return container;
}

/** One metric's card: header with median and change; body with charts and statistics. */
function metricCard(row) {
  const open = state.openCards.has(row.id);
  const card = h('div', {
    class: `benchmark ${railClass(row)}${open ? '' : ' collapsed'}`,
    id: `metric-${row.id}`,
    'data-name': `${row.label} ${row.group} ${row.id}`.toLowerCase(),
    'data-verdict': row.verdict,
  });
  const comparing = Boolean(state.comparison) && row.relative_change !== null && row.relative_change !== undefined;
  const toggleCard = () => {
    if (state.openCards.has(row.id)) state.openCards.delete(row.id);
    else state.openCards.add(row.id);
    writeHash();
    const replacement = metricCard(row);
    card.replaceWith(replacement);
  };
  card.appendChild(
    h(
      'div',
      {
        class: 'benchmark-header',
        role: 'button',
        tabindex: '0',
        'aria-expanded': open ? 'true' : 'false',
        onclick: toggleCard,
        onkeydown: activateOnKey(toggleCard),
      },
      h('span', { class: 'collapse-icon', text: '▾' }),
      h('h3', {}, row.label, row.better === null ? h('span', { class: 'param-badge', text: 'reported only' }) : null),
      h('span', { class: 'header-metric', text: formatValue(row.current?.median, row.unit) }),
      comparing ? h('span', { class: `header-delta change-${row.verdict}`, text: formatRatioPercent(row.relative_change) }) : null,
      state.comparison ? verdictTag(row) : null,
    ),
  );
  if (open) card.appendChild(metricCardBody(row));
  return card;
}

/** The card's body: the description, the chart with its toolbar and the statistics table. */
function metricCardBody(row) {
  const format = (value) => formatValue(value, row.unit);
  const trendMetric = state.trend?.metrics.find((metric) => metric.id === row.id);
  const modes = [['samples', 'Samples'], ['distribution', 'Distribution']];
  if (trendMetric && trendMetric.points.length > 1) modes.push(['history', 'History']);
  const mode = modes.some(([key]) => key === state.chartModes.get(row.id)) ? state.chartModes.get(row.id) : 'samples';

  const chartHost = h('div');
  const drawChart = (selected) => {
    let chart;
    if (selected === 'distribution') {
      chart = histogramChart({ current: row.currentSamples, format, unitLabel: unitLabel(row.unit), valueTitle: valueAxisTitle(row.unit) });
    } else if (selected === 'history') {
      chart = trendChart({ points: trendMetric.points, format, currentRunId: state.currentRun, baselineRunId: state.baselineRun, onSelectRun: selectRunFromTrend });
    } else {
      const summary = row.currentSummary || {};
      chart = samplesChart({
        current: row.currentSamples,
        baseline: row.baselineSamples,
        interval: summary.confidence_low !== undefined ? [summary.confidence_low, summary.confidence_high] : null,
        median: summary.median,
        format,
        unitLabel: unitLabel(row.unit),
        valueTitle: valueAxisTitle(row.unit),
      });
    }
    chartHost.replaceChildren(chart);
  };
  const toolbar = h('div', { class: 'chart-toolbar' });
  for (const [key, label] of modes) {
    const button = h('button', {
      type: 'button',
      class: key === mode ? 'active' : '',
      text: label,
      onclick: () => {
        state.chartModes.set(row.id, key);
        for (const other of toolbar.querySelectorAll('button')) other.classList.toggle('active', other === button);
        drawChart(key);
      },
    });
    toolbar.appendChild(button);
  }
  drawChart(mode);

  const body = h('div', { class: 'benchmark-body' });
  if (row.description) body.appendChild(h('p', { class: 'metric-description', text: row.description }));
  body.appendChild(h('div', { class: 'benchmark-grid' }, h('div', { class: 'chart-container' }, toolbar, chartHost), statisticsTable(row)));
  body.appendChild(h('p', { class: 'metric-id mono', text: `metric id: ${row.id}` }));
  return body;
}

/** The statistics beside a card's chart: this run's estimates, then the change. */
function statisticsTable(row) {
  const format = (value) => formatValue(value, row.unit);
  const summary = row.currentSummary || {};
  const container = h('div', { class: 'stats-table' }, h('h4', { text: 'Statistics' }));
  const statistics = h(
    'table',
    {},
    tableHead(['', { text: 'Lower', class: 'ci-bound' }, 'Estimate', { text: 'Upper', class: 'ci-bound' }]),
    h(
      'tbody',
      {},
      tableRow(['Median', { text: format(summary.confidence_low), class: 'ci-bound' }, format(summary.median), { text: format(summary.confidence_high), class: 'ci-bound' }]),
      tableRow(['Mean', '', format(summary.mean), '']),
      tableRow(['Std dev', '', format(summary.standard_deviation), '']),
      tableRow(['Quartiles', '', `${format(summary.quartile_low)} – ${format(summary.quartile_high)}`, '']),
      tableRow(['Min / max', '', `${format(summary.minimum)} / ${format(summary.maximum)}`, '']),
      tableRow(['Spread', '', summary.relative_spread !== undefined ? `${(summary.relative_spread * 100).toFixed(1)}%` : '-', '']),
      tableRow(['Samples', '', String(summary.count ?? row.currentSamples.length), '']),
    ),
  );
  container.appendChild(statistics);
  if (state.comparison) {
    container.appendChild(h('h4', { class: 'spaced', text: 'Δ vs selected baseline' }));
    const interval = row.relative_change_interval;
    const baselineSummary = row.baselineSummary || {};
    container.appendChild(
      h(
        'table',
        {},
        tableHead(['', { text: 'Lower', class: 'ci-bound' }, 'Estimate', { text: 'Upper', class: 'ci-bound' }]),
        h(
          'tbody',
          {},
          tableRow([
            'Change',
            { text: interval ? formatRatioPercent(interval[0]) : '-', class: 'ci-bound' },
            { text: formatRatioPercent(row.relative_change), class: `change-${row.verdict}` },
            { text: interval ? formatRatioPercent(interval[1]) : '-', class: 'ci-bound' },
          ]),
          tableRow(['Baseline median', { text: format(baselineSummary.confidence_low), class: 'ci-bound' }, format(row.baseline?.median), { text: format(baselineSummary.confidence_high), class: 'ci-bound' }]),
          tableRow(['p-value', '', row.p_value !== null && row.p_value !== undefined ? row.p_value.toFixed(4) : '-', '']),
          tableRow(['Verdict', '', { node: verdictTag(row) || h('span', { text: '-' }) }, '']),
        ),
      ),
    );
    if (row.verdict_text) container.appendChild(h('p', { class: 'baseline-hint', text: row.verdict_text }));
  }
  return container;
}

/** Opens a metric's card and scrolls to it (a tile, table, phase or sidebar click). */
function focusMetric(identifier) {
  const row = metricRows().find((candidate) => candidate.id === identifier);
  if (!row) return;
  state.openCards.add(identifier);
  state.metricFilter = '';
  state.changedOnly = false;
  writeHash();
  renderMain();
  const card = document.getElementById(`metric-${identifier}`);
  if (card) {
    card.classList.add('focus');
    card.scrollIntoView({ behavior: 'smooth', block: 'start' });
  }
}

/** The footer: the comparison rules, the store and anything unreadable. */
function renderFooter() {
  const catalog = state.catalog;
  const footer = h(
    'div',
    { id: 'footer' },
    'Pill Lab · measurements in ',
    h('code', { text: catalog.measurements_root }),
    ' · comparisons by ',
    h('code', { text: 'benchmark_framework/comparison.py' }),
  );
  if (catalog.problems.length) {
    footer.appendChild(
      h('div', { class: 'banner', style: 'margin: 12px 0 0; text-align: left' }, h('strong', { text: `${catalog.problems.length} file(s) could not be read:` }), h('ul', {}, ...catalog.problems.map((problem) => h('li', { text: `${problem.file}: ${problem.reason}` })))),
    );
  }
  return footer;
}

// =============================================================================
// Live reload
// =============================================================================

const LIVE_RELOAD_INTERVAL_MILLISECONDS = 1000;
// Where the scroll position waits across a reload, for this tab only.
const SCROLL_STORAGE_KEY = 'pill-lab-scroll';
let knownViewerVersions = null;

/** Reloads the page, or only its stylesheet, when a viewer file changed on disk. */
async function checkViewerVersion() {
  if (document.hidden) return;
  let files;
  try {
    ({ files } = await api('/api/viewer-version'));
  } catch {
    // A stopped or restarting server: try again on the next tick.
    return;
  }
  if (!knownViewerVersions) {
    knownViewerVersions = files;
    return;
  }
  const changed = Object.keys(files).filter((name) => files[name] !== knownViewerVersions[name]);
  knownViewerVersions = files;
  if (!changed.length) return;
  if (changed.every((name) => name === 'styles.css')) {
    swapStylesheet(files['styles.css']);
    return;
  }
  try {
    sessionStorage.setItem(SCROLL_STORAGE_KEY, String(window.scrollY));
  } catch {
    // Storage can be unavailable (a private window); the reload still happens.
  }
  window.location.reload();
}

/** Loads the new stylesheet beside the old one, then drops the old and redraws. */
function swapStylesheet(version) {
  const current = document.querySelector('link[rel="stylesheet"][href^="styles.css"]');
  const replacement = h('link', { rel: 'stylesheet', href: `styles.css?v=${version}` });
  // The charts read their colours from CSS when they draw, so they redraw
  // once the new sheet applies; swapping only after the load avoids a flash
  // of an unstyled page.
  replacement.addEventListener('load', () => {
    current?.remove();
    if (state.catalog && (state.measurement || !state.currentRun)) renderAll();
  });
  document.head.appendChild(replacement);
}

/** Puts the scroll position a live reload saved back, once the report is drawn. */
function restoreScrollAfterReload() {
  let saved = null;
  try {
    saved = sessionStorage.getItem(SCROLL_STORAGE_KEY);
    sessionStorage.removeItem(SCROLL_STORAGE_KEY);
  } catch {
    return;
  }
  if (saved !== null) window.scrollTo({ top: Number(saved) || 0, behavior: 'instant' });
}

// =============================================================================
// Start-up
// =============================================================================

/** Loads the catalog, restores the hashed selection, and resumes a running job. */
async function start() {
  try {
    const saved = window.localStorage.getItem(METRIC_VIEW_STORAGE_KEY);
    if (saved === 'tree' || saved === 'list') state.metricView = saved;
  } catch {
    // Storage can be unavailable (a private window); the default stands.
  }
  renderSidebar();
  try {
    await refreshCatalog();
  } catch (error) {
    renderError(`The Pill Lab server did not answer: ${error.message}. Start it with python devops/benchmarks/pill_lab.py serve`);
    return;
  }
  if (state.catalog.running_job) {
    state.job = state.catalog.running_job;
    state.jobOffset = 0;
    state.jobOutput = '';
    void pollJob();
  }
  const fromHash = readHash();
  const known = state.catalog.benchmarks.map((benchmark) => benchmark.name);
  const firstWithRuns = state.catalog.benchmarks.find((benchmark) => benchmark.runs.length)?.name;
  const name = known.includes(fromHash.benchmark) ? fromHash.benchmark : firstWithRuns || known[0];
  if (!name) {
    renderMain();
    return;
  }
  if (!state.catalog.running_job) {
    const recent = state.catalog.recent_jobs || [];
    const latest = recent.find((job) => job.benchmark === name) || recent[0];
    if (latest) void restoreFinishedJob(latest);
  }
  state.pendingOpenMetric = fromHash.open;
  selectBenchmark(name, fromHash.run, fromHash.base === null ? undefined : fromHash.base);
}

window.addEventListener('hashchange', () => {
  const fromHash = readHash();
  if (fromHash.benchmark && fromHash.benchmark !== state.benchmark) {
    if (state.catalog?.benchmarks.some((benchmark) => benchmark.name === fromHash.benchmark)) {
      selectBenchmark(fromHash.benchmark, fromHash.run, fromHash.base === null ? undefined : fromHash.base);
    }
    return;
  }
  if (fromHash.benchmark !== state.benchmark) return;
  const runs = selectedBenchmark()?.runs || [];
  const knownRun = (identifier) => Boolean(identifier) && runs.some((entry) => entry.run_id === identifier);
  const nextRun = knownRun(fromHash.run) ? fromHash.run : state.currentRun;
  const nextBase = knownRun(fromHash.base) && fromHash.base !== nextRun ? fromHash.base : null;
  if (nextRun !== state.currentRun || nextBase !== state.baselineRun) {
    state.currentRun = nextRun;
    state.baselineRun = nextBase;
    state.openCards.clear();
    void loadSelection();
    return;
  }
  if (fromHash.open && metricRows().some((row) => row.id === fromHash.open)) {
    focusMetric(fromHash.open);
  } else if (!fromHash.open && state.openCards.size === 1) {
    state.openCards.clear();
    renderMain();
  }
});

// The colours are read from CSS once the stylesheet is in; a check here keeps
// a missing stylesheet from drawing invisible charts silently.
if (!cssColor('--series-this-run')) console.warn('Pill Lab: styles.css did not load; charts will have no colour.');

void start();
void checkViewerVersion();
window.setInterval(checkViewerVersion, LIVE_RELOAD_INTERVAL_MILLISECONDS);
