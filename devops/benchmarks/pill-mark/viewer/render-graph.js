// The render graph view shared by the live capture page and its pop-out tab.
//
// The pure helpers build a view model and a node-link layout from one schema-1
// graph document. Both the structure document (captured: false) and the full
// detail document (captured: true) use the same view; the captured fields are
// added only when the document carries them.

export const LIVE_SNAPSHOT_BANNER =
  'Snapshot from the live page; it does not follow the stream.';

const SVG_NAMESPACE = 'http://www.w3.org/2000/svg';
const NODE_WIDTH = 148;
const NODE_HEIGHT = 44;
const COLUMN_WIDTH = 188;
const ROW_HEIGHT = 68;
const LAYOUT_PADDING = 18;
const LAYOUT_ROWS = 4;

function isObject(value) {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function text(value, fallback = '') {
  return typeof value === 'string' ? value : value === null || value === undefined ? fallback : String(value);
}

function numberText(value, fallback = '—') {
  return Number.isFinite(value) ? String(Math.round(value * 1000) / 1000) : fallback;
}

function stringList(value) {
  return Array.isArray(value) ? value.filter((entry) => typeof entry === 'string') : [];
}

function compactJson(value) {
  if (value === null || value === undefined) return '—';
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

function graphSurface(document, surface) {
  if (!isObject(document) || !Array.isArray(document.surfaces)) return null;
  return document.surfaces.find((entry) => isObject(entry) && entry.surface_id === surface) || null;
}

function normalizeNode(node, index) {
  const state = node?.state === 'ran' ? 'ran' : 'dropped';
  return {
    name: text(node?.name, `node ${index}`),
    kind: text(node?.kind),
    order: Number.isFinite(node?.order) ? node.order : index,
    oncePerFrame: Boolean(node?.once_per_frame),
    reads: stringList(node?.reads),
    writes: stringList(node?.writes),
    state,
    executionOrder: Number.isFinite(node?.execution_order) ? node.execution_order : null,
    reason: typeof node?.reason === 'string' ? node.reason : null,
  };
}

function normalizeResource(resource, index) {
  return {
    name: text(resource?.name, `resource ${index}`),
    kind: text(resource?.kind),
    format: text(resource?.format),
    width: Number(resource?.width) || 0,
    height: Number(resource?.height) || 0,
    bytes: Number(resource?.bytes) || 0,
    bytesPerPixel: Number(resource?.bytes_per_pixel) || 0,
    external: Boolean(resource?.external),
    previousFrame: Boolean(resource?.previous_frame),
    producer: typeof resource?.producer === 'string' ? resource.producer : null,
    writers: stringList(resource?.writers),
    readers: stringList(resource?.readers),
    firstUse: Number.isFinite(resource?.first_use) ? resource.first_use : null,
    lastUse: Number.isFinite(resource?.last_use) ? resource.last_use : null,
    alias: typeof resource?.alias === 'string' ? resource.alias : null,
    allocation: resource?.allocation ?? null,
    thisFrame: resource?.this_frame ?? null,
    history: resource?.history ?? null,
  };
}

function normalizeEdge(edge) {
  return {
    from: text(edge?.from),
    to: text(edge?.to),
    resource: text(edge?.resource),
    kind: text(edge?.kind),
  };
}

function normalizePass(pass, index) {
  return {
    node: text(pass?.node, `pass ${index}`),
    kind: text(pass?.kind),
    executionOrder: Number.isFinite(pass?.execution_order) ? pass.execution_order : index,
    chainPass: pass?.chain_pass ?? null,
    shader: pass?.shader ?? null,
    pipeline: pass?.pipeline ?? null,
    attachments: pass?.attachments ?? null,
    bindings: pass?.bindings ?? null,
    work: pass?.work ?? null,
    cost: pass?.cost ?? null,
  };
}

function normalizeFrameContext(frameContext) {
  if (!isObject(frameContext)) return null;
  return {
    raw: frameContext,
    frameSequence: frameContext.frame_sequence ?? null,
    surfaceKind: text(frameContext.surface_kind),
    size: Array.isArray(frameContext.size) ? frameContext.size : null,
    camera: isObject(frameContext.camera) ? frameContext.camera : null,
    roleToggles: isObject(frameContext.role_toggles) ? frameContext.role_toggles : null,
    providerGate: isObject(frameContext.provider_gate) ? frameContext.provider_gate : null,
    rayTracing: isObject(frameContext.ray_tracing) ? frameContext.ray_tracing : null,
    gbufferDebugView: frameContext.gbuffer_debug_view ?? null,
    resolution: isObject(frameContext.resolution) ? frameContext.resolution : null,
    timingsFrameSequence: frameContext.timings_frame_sequence ?? null,
  };
}

/** A render graph view model for the empty case, when a capture has no graph. */
export function emptyRenderGraphViewModel(message) {
  return {
    hasGraph: false,
    message:
      message ||
      'This capture has no render graph records. The renderer emits a render graph when a render graph channel is captured.',
    surface: null,
    frame: null,
    summary: '',
    surfaceDocument: null,
    captured: false,
    frameContext: null,
    timingsFrameSequence: null,
    nodes: [],
    resources: [],
    edges: [],
    passes: [],
    layout: { width: 0, height: 0, nodes: [], edges: [] },
    structureOnlyNote: null,
    gpuCostNote: null,
    timingNote: '',
  };
}

/** Builds the view model for one graph version's schema-1 document. */
export function buildRenderGraphViewModel(document, surface, frame, summary = '', options = {}) {
  const surfaceDocument = graphSurface(document, surface);
  if (!surfaceDocument) {
    return emptyRenderGraphViewModel(
      `This graph record does not carry surface ${surface}.`,
    );
  }
  const nodes = (Array.isArray(surfaceDocument.nodes) ? surfaceDocument.nodes : [])
    .filter(isObject)
    .map(normalizeNode);
  const resources = (Array.isArray(surfaceDocument.resources) ? surfaceDocument.resources : [])
    .filter(isObject)
    .map(normalizeResource);
  const edges = (Array.isArray(surfaceDocument.edges) ? surfaceDocument.edges : [])
    .filter(isObject)
    .map(normalizeEdge)
    .filter((edge) => edge.from && edge.to);
  const captured = Boolean(surfaceDocument.captured);
  const passes = captured
    ? (Array.isArray(surfaceDocument.passes) ? surfaceDocument.passes : [])
        .filter(isObject)
        .map(normalizePass)
        .sort((left, right) => left.executionOrder - right.executionOrder)
    : [];
  const frameContext = captured ? normalizeFrameContext(surfaceDocument.frame_context) : null;
  const timingsFrameSequence = isObject(document?.timings)
    ? (document.timings.frame_sequence ?? null)
    : null;
  const gpuTimingPresent = passes.some((pass) => Number.isFinite(pass.cost?.gpu_ms));
  const gpuCostNote =
    captured && passes.length && !gpuTimingPresent
      ? 'Pass GPU times are empty because GPU timing runs only while gpu_pass_times is captured or Tracy is connected.'
      : null;
  const timingNote =
    timingsFrameSequence === null || timingsFrameSequence === undefined
      ? `change frame ${frame} · timings.frame_sequence none`
      : `change frame ${frame} · timings.frame_sequence ${timingsFrameSequence}`;
  const layout = layoutRenderGraph({ nodes, edges });
  const stats = {
    nodeCount: nodes.length,
    droppedCount: nodes.filter((node) => node.state === 'dropped').length,
    bytesPerPixel: Number(surfaceDocument.bytes_per_pixel) || 0,
    budgetBytesPerPixel: Number(surfaceDocument.budget_bytes_per_pixel) || 0,
    withinBudget: Boolean(surfaceDocument.within_budget),
    passCount: passes.length,
  };
  return {
    hasGraph: true,
    message: null,
    surface,
    frame,
    summary: summary || '',
    surfaceDocument,
    captured,
    frameContext,
    timingsFrameSequence,
    nodes,
    resources,
    edges,
    passes,
    stats,
    layout,
    structureOnlyNote: captured
      ? null
      : 'Per-pass detail was not captured for this version; showing the structure document only.',
    gpuCostNote,
    timingNote,
    snapshotBanner: options.snapshotBanner || null,
  };
}

/** One-line label for a version picker option. */
export function graphVersionLabel(version) {
  return `#${version.frame} · ${version.summary}`;
}

/** The node-link layout for one surface's nodes and resource-labelled edges. */
export function layoutRenderGraph({ nodes = [], edges = [] } = {}) {
  const ran = nodes
    .filter((node) => node.state === 'ran')
    .sort(
      (left, right) =>
        (left.executionOrder ?? Number.MAX_SAFE_INTEGER) -
          (right.executionOrder ?? Number.MAX_SAFE_INTEGER) || left.order - right.order,
    );
  const dropped = nodes
    .filter((node) => node.state !== 'ran')
    .sort((left, right) => left.order - right.order);
  const ordered = [...ran, ...dropped];
  const positionByName = new Map();
  const laidOutNodes = ordered.map((node, index) => {
    const column = Math.floor(index / LAYOUT_ROWS);
    const row = index % LAYOUT_ROWS;
    const x = LAYOUT_PADDING + column * COLUMN_WIDTH;
    const y = LAYOUT_PADDING + row * ROW_HEIGHT;
    const laidOut = {
      name: node.name,
      kind: node.kind,
      state: node.state,
      reason: node.reason,
      executionOrder: node.executionOrder,
      x,
      y,
      width: NODE_WIDTH,
      height: NODE_HEIGHT,
    };
    positionByName.set(node.name, laidOut);
    return laidOut;
  });
  const laidOutEdges = [];
  for (const edge of edges) {
    const from = positionByName.get(edge.from);
    const to = positionByName.get(edge.to);
    if (!from || !to) continue;
    const fromPoint = { x: from.x + from.width, y: from.y + from.height / 2 };
    const toPoint = { x: to.x, y: to.y + to.height / 2 };
    laidOutEdges.push({
      ...edge,
      fromPoint,
      toPoint,
      label: edge.resource || edge.kind || '',
    });
  }
  const columns = Math.max(1, Math.ceil(ordered.length / LAYOUT_ROWS));
  const rows = Math.min(LAYOUT_ROWS, Math.max(1, ordered.length));
  return {
    width: LAYOUT_PADDING * 2 + (columns - 1) * COLUMN_WIDTH + NODE_WIDTH,
    height: LAYOUT_PADDING * 2 + (rows - 1) * ROW_HEIGHT + NODE_HEIGHT,
    nodes: laidOutNodes,
    edges: laidOutEdges,
  };
}

/** The pop-out URL for a graph in a loaded file, reloadable from its query. */
export function loadedFilePopoutUrl(file, surface, frame) {
  const query = new URLSearchParams({
    file: String(file || ''),
    n: String(frame),
    surface: String(surface),
  });
  return `render-graph.html?${query.toString()}`;
}

/** The pop-out URL for a live snapshot; it waits for a postMessage document. */
export function livePopoutUrl() {
  return 'render-graph.html?live=1';
}

function element(tag, className, content) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (content !== undefined && content !== null) node.textContent = String(content);
  return node;
}

function kvRow(key, value) {
  const row = element('div', 'render-graph-kv-row');
  row.append(element('span', 'render-graph-kv-key', key), element('span', 'render-graph-kv-value', value));
  return row;
}

function detailList(title, rows) {
  const section = element('section', 'render-graph-section');
  section.append(element('h3', null, title));
  const grid = element('div', 'render-graph-kv-grid');
  for (const [key, value] of rows) grid.append(kvRow(key, value));
  section.append(grid);
  return section;
}

function renderDependencyGraph(model) {
  const section = element('section', 'render-graph-section');
  section.append(element('h3', null, 'Dependency graph'));
  const svg = document.createElementNS(SVG_NAMESPACE, 'svg');
  svg.setAttribute('class', 'render-graph-svg');
  svg.setAttribute('viewBox', `0 0 ${Math.max(1, model.layout.width)} ${Math.max(1, model.layout.height)}`);
  svg.setAttribute('width', String(Math.max(1, model.layout.width)));
  svg.setAttribute('height', String(Math.max(1, model.layout.height)));
  for (const edge of model.layout.edges) {
    const line = document.createElementNS(SVG_NAMESPACE, 'line');
    line.setAttribute('x1', String(edge.fromPoint.x));
    line.setAttribute('y1', String(edge.fromPoint.y));
    line.setAttribute('x2', String(edge.toPoint.x));
    line.setAttribute('y2', String(edge.toPoint.y));
    line.setAttribute('class', 'render-graph-edge');
    const title = document.createElementNS(SVG_NAMESPACE, 'title');
    title.textContent = `${edge.from} → ${edge.to} (${edge.label})`;
    line.append(title);
    svg.append(line);
    if (edge.label) {
      const label = document.createElementNS(SVG_NAMESPACE, 'text');
      label.setAttribute('x', String((edge.fromPoint.x + edge.toPoint.x) / 2));
      label.setAttribute('y', String((edge.fromPoint.y + edge.toPoint.y) / 2 - 4));
      label.setAttribute('class', 'render-graph-edge-label');
      label.textContent = edge.label;
      svg.append(label);
    }
  }
  for (const node of model.layout.nodes) {
    const group = document.createElementNS(SVG_NAMESPACE, 'g');
    group.setAttribute('class', `render-graph-node ${node.state}`);
    const box = document.createElementNS(SVG_NAMESPACE, 'rect');
    box.setAttribute('x', String(node.x));
    box.setAttribute('y', String(node.y));
    box.setAttribute('width', String(node.width));
    box.setAttribute('height', String(node.height));
    box.setAttribute('rx', '5');
    group.append(box);
    const name = document.createElementNS(SVG_NAMESPACE, 'text');
    name.setAttribute('x', String(node.x + 8));
    name.setAttribute('y', String(node.y + 17));
    name.setAttribute('class', 'render-graph-node-name');
    name.textContent = node.name.length > 22 ? `${node.name.slice(0, 21)}…` : node.name;
    group.append(name);
    const state = document.createElementNS(SVG_NAMESPACE, 'text');
    state.setAttribute('x', String(node.x + 8));
    state.setAttribute('y', String(node.y + 33));
    state.setAttribute('class', 'render-graph-node-state');
    state.textContent = node.state === 'ran' ? `ran #${node.executionOrder ?? '?'}` : 'dropped';
    group.append(state);
    const title = document.createElementNS(SVG_NAMESPACE, 'title');
    title.textContent = node.reason ? `${node.name}: ${node.state} (${node.reason})` : `${node.name}: ${node.state}`;
    group.append(title);
    svg.append(group);
  }
  section.append(svg);
  return section;
}

function renderPassCards(model) {
  const section = element('section', 'render-graph-section');
  section.append(element('h3', null, `Pass cards (${model.passes.length})`));
  if (!model.passes.length) {
    section.append(element('p', 'render-graph-note', 'No passes were captured.'));
    return section;
  }
  const list = element('div', 'render-graph-passes');
  for (const pass of model.passes) {
    const card = element('article', 'render-graph-pass-card');
    const heading = element('h4', null, `${pass.executionOrder}. ${pass.node}`);
    card.append(heading);
    if (pass.kind) card.append(element('p', 'render-graph-pass-kind', pass.kind));
    const rows = [];
    if (pass.chainPass) rows.push(['chain pass', compactJson(pass.chainPass)]);
    if (pass.shader) rows.push(['shader', compactJson(pass.shader)]);
    if (pass.pipeline) rows.push(['pipeline', compactJson(pass.pipeline)]);
    if (pass.attachments) rows.push(['attachments', compactJson(pass.attachments)]);
    if (pass.bindings) rows.push(['bindings', compactJson(pass.bindings)]);
    if (pass.work) rows.push(['work', compactJson(pass.work)]);
    if (pass.cost) rows.push(['cost', compactJson(pass.cost)]);
    const grid = element('div', 'render-graph-kv-grid');
    for (const [key, value] of rows) grid.append(kvRow(key, value));
    card.append(grid);
    list.append(card);
  }
  section.append(list);
  return section;
}

function renderNodeTable(model) {
  const section = element('section', 'render-graph-section');
  section.append(element('h3', null, `Nodes (${model.nodes.length})`));
  const table = element('table', 'render-graph-table');
  const head = element('thead');
  const headRow = element('tr');
  for (const heading of ['Node', 'Kind', 'State', 'Order', 'Execution', 'Reason', 'Reads / writes']) {
    headRow.append(element('th', null, heading));
  }
  head.append(headRow);
  table.append(head);
  const body = element('tbody');
  for (const node of model.nodes) {
    const row = element('tr');
    row.append(
      element('td', null, node.name),
      element('td', null, node.kind || '—'),
      element('td', null, node.state),
      element('td', null, node.order),
      element('td', null, node.state === 'ran' ? node.executionOrder ?? '—' : '—'),
      element('td', null, node.reason || '—'),
      element('td', null, [...node.reads, ...node.writes].join(', ') || '—'),
    );
    body.append(row);
  }
  table.append(body);
  section.append(table);
  return section;
}

function renderResourceTable(model) {
  const section = element('section', 'render-graph-section');
  section.append(element('h3', null, `Resources (${model.resources.length})`));
  const table = element('table', 'render-graph-table');
  const head = element('thead');
  const headRow = element('tr');
  for (const heading of ['Name', 'Kind / format', 'Size', 'Bytes', 'Bytes/pixel', 'Producer', 'Readers', 'Writers', 'Capture']) {
    headRow.append(element('th', null, heading));
  }
  head.append(headRow);
  table.append(head);
  const body = element('tbody');
  for (const resource of model.resources) {
    const captureParts = [];
    if (resource.allocation) captureParts.push(`allocation ${compactJson(resource.allocation)}`);
    if (resource.thisFrame) captureParts.push(`this frame ${compactJson(resource.thisFrame)}`);
    if (resource.history) captureParts.push(`history ${compactJson(resource.history)}`);
    const row = element('tr');
    row.append(
      element('td', null, resource.name),
      element('td', null, [resource.kind, resource.format].filter(Boolean).join(' · ') || '—'),
      element('td', null, resource.width && resource.height ? `${resource.width}×${resource.height}` : '—'),
      element('td', null, numberText(resource.bytes)),
      element('td', null, numberText(resource.bytesPerPixel)),
      element('td', null, resource.producer || '—'),
      element('td', null, resource.readers.join(', ') || '—'),
      element('td', null, resource.writers.join(', ') || '—'),
      element('td', null, captureParts.join('; ') || '—'),
    );
    body.append(row);
  }
  table.append(body);
  section.append(table);
  return section;
}

/** Renders a graph view model into a container element. */
export function renderRenderGraphInto(container, model) {
  container.replaceChildren();
  if (!model?.hasGraph) {
    container.append(element('p', 'render-graph-empty', model?.message || ''));
    return;
  }
  if (model.snapshotBanner) {
    container.append(element('p', 'render-graph-snapshot', model.snapshotBanner));
  }
  const header = element('header', 'render-graph-header');
  header.append(
    element('h2', null, `Surface ${model.surface} · change frame ${model.frame}`),
    element('p', 'render-graph-summary', model.summary || ''),
    element('p', 'render-graph-timing', model.timingNote),
  );
  if (model.stats) {
    const within = model.stats.withinBudget ? 'within budget' : 'over budget';
    header.append(
      element(
        'p',
        'render-graph-stats',
        `${model.stats.nodeCount} nodes · ${model.stats.droppedCount} dropped · ${model.stats.bytesPerPixel} bytes per pixel / ${model.stats.budgetBytesPerPixel} budget (${within}) · ${model.stats.passCount} passes`,
      ),
    );
  }
  container.append(header);
  if (model.structureOnlyNote) {
    container.append(element('p', 'render-graph-note', model.structureOnlyNote));
  }
  if (model.gpuCostNote) {
    container.append(element('p', 'render-graph-note', model.gpuCostNote));
  }
  if (model.frameContext) {
    const context = model.frameContext;
    const roles = context.roleToggles
      ? Object.entries(context.roleToggles)
          .filter(([, value]) => value)
          .map(([name]) => name)
          .join(', ') || 'none'
      : '—';
    const rows = [
      ['frame sequence', context.frameSequence ?? '—'],
      ['surface kind', context.surfaceKind || '—'],
      ['size', context.size ? context.size.join('×') : '—'],
      [
        'camera',
        context.camera
          ? `${(context.camera.position || []).map((value) => numberText(value)).join(', ')} · ${text(context.camera.projection, '—')} · near ${numberText(context.camera.near)} far ${numberText(context.camera.far)}`
          : '—',
      ],
      ['roles', roles],
      [
        'provider gate',
        context.providerGate
          ? `${text(context.providerGate.answer, '—')}${context.providerGate.reason ? ` · ${context.providerGate.reason}` : ''}`
          : '—',
      ],
      [
        'ray tracing',
        context.rayTracing
          ? `${context.rayTracing.on ? 'on' : 'off'}${context.rayTracing.reason ? ` · ${context.rayTracing.reason}` : ''}`
          : '—',
      ],
      ['G-buffer debug view', context.gbufferDebugView || '—'],
      [
        'resolution',
        context.resolution
          ? `${context.resolution.cache_hit ? 'cache hit' : 'rebuilt'}${
              Array.isArray(context.resolution.changed_fields) && context.resolution.changed_fields.length
                ? ` · ${context.resolution.changed_fields.join(', ')}`
                : ''
            }`
          : '—',
      ],
      ['GPU timing frame', context.timingsFrameSequence ?? '—'],
    ];
    container.append(detailList('Frame context', rows));
  }
  container.append(renderDependencyGraph(model));
  if (model.captured) container.append(renderPassCards(model));
  container.append(renderNodeTable(model));
  container.append(renderResourceTable(model));
}
