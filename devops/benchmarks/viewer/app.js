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
//   `benchmark_framework/comparison.py` computes for the CLI too. This module
//   is the page's coordinator: state, hash, loading, live reload and startup.
//   The report itself lives in the native ES modules beside it: format.js,
//   dom.js, store.js, tree.js, run-panel.js and report-sections.js.
//
//   Live reload: the page polls `/api/viewer-version` once a second while it
//   is visible. A change to `styles.css` alone swaps the stylesheet in place;
//   any other viewer file reloads the page, which keeps its selection (the
//   hash) and its scroll position.
//
// --- SCRIPT ---

import { cssColor, setTooltipHost } from './charts.js';
import { api, h } from './dom.js';
import { METRIC_VIEW_STORAGE_KEY, main, selectedBenchmark, state } from './store.js';
import { connectReportSections, focusMetric, metricRows, renderAll, renderError, renderMain, renderSidebar } from './report-sections.js';
import { connectRunPanel, pollJob, restoreFinishedJob } from './run-panel.js';
import { setTreeRedraw } from './tree.js';

setTooltipHost(document.getElementById('tooltip'));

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

setTreeRedraw(renderMain);
connectRunPanel({ renderMain, refreshCatalog, selectBenchmark });
connectReportSections({ writeHash, loadSelection, selectBenchmark });

void start();
void checkViewerVersion();
window.setInterval(checkViewerVersion, LIVE_RELOAD_INTERVAL_MILLISECONDS);
