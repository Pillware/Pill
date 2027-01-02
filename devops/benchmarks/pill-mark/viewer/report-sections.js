// Report sections: sidebar, pickers, environments, metrics table and metric cards.

import { barChart, cssColor, hideTooltip, histogramChart, samplesChart, sparkline, trendChart } from './charts.js';
import { activateOnKey, h, tableHead, tableRow } from './dom.js';
import { CHANGED_VERDICTS, VERDICT_WORDS, formatRatioPercent, formatTimestamp, formatValue, shortVerdict, unitLabel, valueAxisTitle } from './format.js';
import { renderRunPanel } from './run-panel.js';
import { main, selectedBenchmark, sidebar, state } from './store.js';
import { setAllTreeCollapsed, topLevelsFolded, treeChevron, treeNodes, treeRowClick, visibleTreeNodes } from './tree.js';

let actions = {};

export function connectReportSections(callbacks) {
  actions = callbacks;
}

// =============================================================================
// Metric rows: the comparison's rows, or the run's own metrics alone
// =============================================================================

/** One row per metric with both sides' samples and summaries attached. */
export function metricRows() {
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



/** The headline metrics: the Totals group, or else the first group's judged metrics. */
export function headlineRows(rows) {
  let chosen = rows.filter((row) => row.group === 'Totals' && row.better !== null);
  if (!chosen.length) {
    const firstGroup = rows[0]?.group;
    chosen = rows.filter((row) => row.group === firstGroup && row.better !== null);
  }
  return chosen.slice(0, 6);
}

/** A verdict tag: the word, tinted by the verdict. */
export function verdictTag(row) {
  const word = VERDICT_WORDS[row.verdict];
  if (!word) return null;
  return h('span', { class: `verdict-tag ${row.verdict}`, title: row.verdict_text || '' }, word);
}

/** The verdict's colour class for a card or a tile's rail. */
export function railClass(row) {
  return row.verdict === 'improved' || row.verdict === 'regressed' ? row.verdict : '';
}

// =============================================================================
// Rendering
// =============================================================================



/** Redraws both columns. */
export function renderAll() {
  renderSidebar();
  renderMain();
}

/** Shows a load failure in place of the report. */
export function renderError(message) {
  main.replaceChildren(h('div', { class: 'empty-state error-state' }, h('h2', { text: 'Could not load measurement data' }), h('p', { text: message })));
}



// -----------------------------------------------------------------------------
// Sidebar
// -----------------------------------------------------------------------------

/** The brand, the benchmark list and the table of contents. */
export function renderSidebar() {
  const catalog = state.catalog;
  sidebar.replaceChildren(
    h(
      'div',
      { class: 'sidebar-brand' },
      h('img', { class: 'sidebar-logo', src: 'pill-mark.svg', alt: '' }),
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
            if (benchmark.name !== state.benchmark) actions.selectBenchmark(benchmark.name);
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
export function applyTocFilter(scroll) {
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
export function groupBy(rows) {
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
export function renderMain() {
  hideTooltip();
  const benchmark = selectedBenchmark();
  main.replaceChildren();
  if (!benchmark) {
    main.appendChild(h('div', { class: 'empty-state' }, h('h2', { text: 'No benchmarks found' }), h('p', { text: 'Add a devops/benchmarks/scenarios/<name>.py script.' })));
    return;
  }
  main.appendChild(h('h1', { text: benchmark.title }));
  main.appendChild(h('p', { class: 'subtitle', text: state.measurement?.label ? `${state.measurement.label} · ${benchmark.description}` : benchmark.description }));
  if (benchmark.runs.length) main.appendChild(renderPickers(benchmark));
  if (state.measurement) main.appendChild(renderEnvironments());
  const captureLink = renderCaptureLink(benchmark);
  if (captureLink) main.appendChild(captureLink);
  main.appendChild(renderRunPanel(benchmark));

  if (!benchmark.runs.length || !state.measurement) {
    main.appendChild(
      h(
        'div',
        { class: 'empty-state' },
        h('h2', { text: `No ${benchmark.title} measurements yet` }),
        h('p', { text: 'Run the benchmark with the Run button above, or from a console, and it appears here.' }),
        h('pre', { text: `python devops/benchmarks/pill-mark.py run ${benchmark.name}` }),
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
export function runOptionText(run) {
  const parts = [formatTimestamp(run.timestamp), `${run.git_commit_short}${run.git_dirty ? '*' : ''}`];
  if (run.label) parts.push(run.label);
  parts.push(`${run.metric_count}m`);
  return parts.join(' · ');
}

/** The Measurement and Compare against selects in their card. */
export function renderPickers(benchmark) {
  const runSelect = h('select', {
    class: 'run-select',
    onchange: (event) => {
      state.currentRun = event.target.value;
      if (state.baselineRun === state.currentRun) state.baselineRun = null;
      state.openCards.clear();
      void actions.loadSelection();
    },
  });
  for (const run of benchmark.runs) runSelect.appendChild(h('option', { value: run.run_id, text: runOptionText(run), selected: run.run_id === state.currentRun }));
  const baselineSelect = h('select', {
    class: 'run-select',
    disabled: benchmark.runs.length < 2,
    onchange: (event) => {
      state.baselineRun = event.target.value || null;
      state.openCards.clear();
      void actions.loadSelection();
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

/** The capture files a measurement lists, empty when it has no capture attachment. */
export function captureFilesOf(document) {
  const capture = document?.attachments?.capture;
  if (!capture || typeof capture !== 'object' || Array.isArray(capture)) return [];
  return Array.isArray(capture.files)
    ? capture.files.filter((file) => typeof file === 'string' && file)
    : [];
}

/** The live-page link that opens a stored run's capture, when the run has one. */
export function captureLiveHref(document, benchmarkName) {
  if (!captureFilesOf(document).length || !benchmarkName || !document?.run_id) return null;
  const query = new URLSearchParams({ benchmark: benchmarkName, run: document.run_id });
  return `/live?${query.toString()}`;
}

/** The stored-run capture link, or null when the run has no capture files. */
function renderCaptureLink(benchmark) {
  const href = captureLiveHref(state.measurement, benchmark.name);
  if (!href) return null;
  return h(
    'p',
    { class: 'capture-link' },
    h('a', { href }, 'Open this run’s capture in the live view →'),
  );
}

/** The link / broken-link icon between the two environment panels. */
export function linkIcon(same) {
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
export function environmentSections(document) {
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
export function renderEnvironments() {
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



/** One stat tile per headline metric, railed by its verdict. */
export function renderStatTiles(headlines) {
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
export function renderLogTokens() {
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
export function renderBanner(rows) {
  if (!state.comparison) return null;
  const counts = state.comparison.counts || {};
  const regressed = rows.filter((row) => row.verdict === 'regressed');
  const improved = rows.filter((row) => row.verdict === 'improved');
  const list = (items) =>
    h(
      'ul',
      {},
      ...items.slice(0, 5).map((row) => h('li', { text: `${row.label}: ${shortVerdict(row)}` })),
      items.length > 5 ? h('li', { text: `... and ${items.length - 5} more` }) : null,
    );
  if (counts.regressed) {
    return h('div', { class: 'banner' }, h('strong', { text: `${counts.regressed} metric${counts.regressed === 1 ? '' : 's'} regressed against the selected baseline:` }), list(regressed));
  }
  if (counts.improved) {
    return h('div', { class: 'banner improved-banner' }, h('strong', { text: `${counts.improved} metric${counts.improved === 1 ? '' : 's'} improved against the selected baseline:` }), list(improved));
  }
  return null;
}

/** The headline metrics of one unit as bars: this run in blue, the baseline in grey. */
export function renderOverview(headlines) {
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
export const NAMED_PHASE_COLORS = { build: '--phase-build', stage: '--phase-stage', load: '--phase-load', init: '--phase-init', migrate: '--phase-migrate', rest: '--phase-rest' };
export const EXTRA_PHASE_COLORS = ['--phase-build', '--phase-stage', '--phase-load', '--phase-init', '--phase-migrate', '--phase-extra-1', '--phase-extra-2', '--phase-extra-3'];

/** The colour of each phase of a breakdown, in order. */
export function phaseColors(identifiers) {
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
export function sharedPrefix(labels) {
  if (labels.length < 2) return '';
  const colon = labels[0].indexOf(': ');
  if (colon < 0) return '';
  const prefix = labels[0].slice(0, colon + 2);
  return labels.every((label) => label.startsWith(prefix)) ? prefix : '';
}

/** One phase bar: a segment per phase, sized by its share of `total`. */
export function phaseBar(phases, colors, total, side, format) {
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
export function renderBreakdowns(rows) {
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
export function renderHistory(headlines) {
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
export function selectRunFromTrend(runId, asBaseline) {
  if (asBaseline) {
    if (runId === state.currentRun) return;
    state.baselineRun = runId;
  } else {
    state.currentRun = runId;
    if (state.baselineRun === runId) state.baselineRun = null;
  }
  state.openCards.clear();
  void actions.loadSelection();
}

/** Switches the "All metrics" layout, remembers it, and redraws. */
export function setMetricView(view) {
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
export function metricViewButton(label, view) {
  return h('button', {
    type: 'button',
    class: state.metricView === view ? 'active' : '',
    text: label,
    'aria-pressed': state.metricView === view ? 'true' : 'false',
    onclick: () => setMetricView(view),
  });
}

/** The table of every metric, in the order the benchmark declared them. */
export function renderAllMetricsTable(rows) {
  const comparing = Boolean(state.comparison);
  const treeMode = state.metricView === 'tree';
  const tree = treeMode ? treeNodes(rows) : null;
  const ordered = treeMode
    ? visibleTreeNodes(tree)
    : rows.map((row) => ({ id: row.id, depth: 0, row, section: null, treePath: [row.id], hasChildren: false }));
  // Rows a folded node hides, which the footer mentions separately from any a
  // `--top` cut off.
  const hiddenByCollapse = treeMode ? tree.length - ordered.length : 0;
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
    const foldable = treeMode && node.hasChildren;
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

/** The tree's own Collapse all / Expand all, and how many rows a fold hides. */
export function renderTreeFooter(tree, hiddenByCollapse) {
  if (!tree.some((node) => node.hasChildren)) return null;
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
export function renderTopBar() {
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
        actions.writeHash();
        renderMain();
      },
    }),
    h('button', {
      type: 'button',
      text: 'Expand all',
      onclick: () => {
        for (const row of rows) state.openCards.add(row.id);
        actions.writeHash();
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
export function applyCardFilter() {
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
export function renderMetricCards(rows) {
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
export function metricCard(row) {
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
    actions.writeHash();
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
export function metricCardBody(row) {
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
export function statisticsTable(row) {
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
export function focusMetric(identifier) {
  const row = metricRows().find((candidate) => candidate.id === identifier);
  if (!row) return;
  state.openCards.add(identifier);
  state.metricFilter = '';
  state.changedOnly = false;
  actions.writeHash();
  renderMain();
  const card = document.getElementById(`metric-${identifier}`);
  if (card) {
    card.classList.add('focus');
    card.scrollIntoView({ behavior: 'smooth', block: 'start' });
  }
}

/** The footer: the comparison rules, the store and anything unreadable. */
export function renderFooter() {
  const catalog = state.catalog;
  const footer = h(
    'div',
    { id: 'footer' },
    'PillMark · measurements in ',
    h('code', { text: catalog.measurements_root }),
    ' · comparisons by ',
    h('code', { text: 'pill-mark/core/comparison.py' }),
  );
  if (catalog.problems.length) {
    footer.appendChild(
      h('div', { class: 'banner', style: 'margin: 12px 0 0; text-align: left' }, h('strong', { text: `${catalog.problems.length} file(s) could not be read:` }), h('ul', {}, ...catalog.problems.map((problem) => h('li', { text: `${problem.file}: ${problem.reason}` })))),
    );
  }
  return footer;
}


