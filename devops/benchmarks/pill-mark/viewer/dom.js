// DOM, table and HTTP helpers for the PillMark report page.

/**
 * Creates an element. `properties` sets attributes (and `class`, `text`,
 * `on<event>` handlers); string children become text nodes, never HTML.
 */
export function h(tag, properties = {}, ...children) {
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
export function activateOnKey(handler) {
  return (event) => {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    handler(event);
  };
}

/** GETs or POSTs JSON; throws the server's error message. */
export async function api(path, body) {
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
export function tableHead(cells) {
  return h('thead', {}, h('tr', {}, ...cells.map((cell) => (typeof cell === 'string' ? h('th', { text: cell }) : h('th', { class: cell.class, text: cell.text })))));
}

/** A table row; a cell is text, a node, or `{ text | node, class, onclick, title }`. */
export function tableRow(cells, properties = {}) {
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


