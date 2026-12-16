// Shared page state and DOM roots for the PillMark report modules.

export const sidebar = document.getElementById('sidebar');
export const main = document.getElementById('main');

// Where the chosen "All metrics" layout waits for the next visit, for this browser.
export const METRIC_VIEW_STORAGE_KEY = 'pill-mark-metric-view';

export const state = {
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
  // The tree's folded nodes, by the id the server's tree gives them.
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
export function selectedBenchmark() {
  return state.catalog?.benchmarks.find((benchmark) => benchmark.name === state.benchmark) || null;
}


