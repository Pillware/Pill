// The run panel and job client for the PillMark report page.

import { activateOnKey, api, h } from './dom.js';
import { main, selectedBenchmark, state } from './store.js';

let app = {};

export function connectRunPanel(callbacks) {
  app = callbacks;
}

/** The form value of one benchmark option: what the person changed, else its default. */
export function optionKey(benchmark, option) {
  return `${benchmark.name}:${option.dest || option.name}`;
}

export function optionValue(benchmark, option) {
  const key = optionKey(benchmark, option);
  if (state.runOptions.has(key)) return state.runOptions.get(key);
  if (option.kind === 'flag') return Boolean(option.default);
  if (option.default === null || option.default === undefined) return '';
  return String(option.default);
}

/** Quotes an argument for the server's shlex.split when it needs it. */
export function quoteArgument(value) {
  if (!value || /^[A-Za-z0-9_@%+=:,./\\-]+$/.test(value)) return value;
  return `"${value.replace(/(["\\])/g, '\\$1')}"`;
}

/** The command-line arguments the run panel's visible options and extra text describe. */
export function buildArguments(benchmark) {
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

export function commandPreview(benchmark) {
  const argumentsText = buildArguments(benchmark);
  return `python devops/benchmarks/pill-mark.py run ${benchmark.name}${argumentsText ? ` ${argumentsText}` : ''}`;
}

/** One visible control for an argparse option a benchmark declares. */
export function optionControl(benchmark, option, onchange) {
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
export function renderRunPanel(benchmark) {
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
    title: `Additional arguments for pill-mark.py run ${benchmark.name}`,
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
export function redrawRunPanel(benchmark = selectedBenchmark()) {
  if (!benchmark) return;
  const existing = main.querySelector('.benchmark-run-panel');
  if (existing) existing.replaceWith(renderRunPanel(benchmark));
  else app.renderMain();
}

/** Starts a job for `benchmark` with its visible options and extra arguments, then polls it. */
export async function startJob(benchmark) {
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
export async function pollJob() {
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
  await app.refreshCatalog();
  if (snapshot.state === 'passed' && state.benchmark === snapshot.benchmark) {
    const newest = selectedBenchmark()?.runs[0]?.run_id || null;
    app.selectBenchmark(snapshot.benchmark, newest, previousCurrent && previousCurrent !== newest ? previousCurrent : undefined);
  } else if (state.benchmark === snapshot.benchmark) {
    redrawRunPanel();
  }
}

/** Loads a finished job's output into the run panel after a reload. */
export async function restoreFinishedJob(summary) {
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
export async function stopJob() {
  if (!state.job) return;
  try {
    await api(`/api/jobs/${state.job.id}/stop`, {});
  } catch (error) {
    state.jobOutput += `\nCould not stop: ${error.message}\n`;
  }
}


