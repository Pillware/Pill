// Tree preparation and fold animation for the Pill Lab report page.

import { h } from './dom.js';
import { main, state } from './store.js';

let redrawMain = () => {};

export function setTreeRedraw(callback) {
  redrawMain = callback;
}

/**
 * The server's preordered run tree, with each node's `treePath` and whether
 * rows sit under it. Folding keeps the same node ids across redraws.
 */
export function treeNodes(rows) {
  const byId = new Map(rows.map((row) => [row.id, row]));
  const ordered = state.measurement?.tree || [];
  const nodes = [];
  const ancestors = [];
  for (const [index, entry] of ordered.entries()) {
    ancestors.length = entry.depth;
    const treePath = [...ancestors, entry.id];
    const hasChildren = index + 1 < ordered.length && ordered[index + 1].depth > entry.depth;
    nodes.push({
      id: entry.id,
      depth: entry.depth,
      row: entry.kind === 'metric' ? byId.get(entry.metric_id) : null,
      section: entry.kind === 'section' ? entry.label : null,
      treePath,
      hasChildren,
    });
    ancestors.push(entry.id);
  }
  return nodes;
}

/** The tree's nodes in display order, leaving out what a folded node hides. */
export function visibleTreeNodes(nodes) {
  return nodes.filter(
    (node) => !node.treePath.slice(0, -1).some((identifier) => state.collapsedTreeNodes.has(identifier)),
  );
}

/** How long a row takes to close or open, and how the group's rows follow each other. */
export const TREE_FOLD_ROW_MILLISECONDS = 150;
// The gap between the first and last row of a closing group, so a big group
// does not take longer than a small one.
export const TREE_FOLD_STAGGER_CAP = 90;
// Each row's text fades over its last milliseconds, once its box is mostly gone.
export const TREE_FOLD_FADE_MILLISECONDS = 60;
export const TREE_OPEN_MILLISECONDS = 200;
// An unfolded group comes in one row after another, up to this gap.
export const TREE_OPEN_STAGGER_MILLISECONDS = 12;
export const TREE_OPEN_STAGGER_CAP = 140;
// A user who asked for less motion gets none.
export function prefersReducedMotion() {
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/** The rendered rows of a node's phases, which a fold hides and an unfold reveals. */
export function treeRowsUnder(identifier) {
  return [...main.querySelectorAll('.section tr[data-tree-path]')].filter((row) => {
    const path = (row.dataset.treePath || '').split('|');
    return path.length > 1 && path.slice(0, -1).includes(identifier);
  });
}

/** Each cell's content wrapper, whose height is what makes a row tall. */
export function cellClips(row) {
  return [...row.children]
    .map((cell) => cell.firstElementChild)
    .filter((element) => element && element.classList.contains('cell-clip'));
}

/** Clears the inline styles an animation left, so the next render starts clean. */
export function clearClipStyles(clips) {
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
export function closeRowsAnimated(rows, done) {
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
export function openRowsAnimated(rows) {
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
export function nestedTreeRows() {
  return [...main.querySelectorAll('.section tr[data-tree-path]')].filter((row) => (row.dataset.treePath || '').split('|').length > 1);
}

/**
 * The ids of the top-level groups, which is all "collapse all" folds.
 *
 * Folding every nested group as well would throw away what the reader had
 * opened inside: reopening a top-level group must bring its contents back the
 * way they were, so the bulk fold only closes the rows that stand on their own.
 */
export function topLevelIdentifiers() {
  return [...main.querySelectorAll('.section tr[data-tree-path]')]
    .filter((row) => row.querySelector('.tree-chevron') && (row.dataset.treePath || '').split('|').length === 1)
    .map((row) => row.dataset.treePath);
}

/** Whether every top-level group of `tree` is already folded. */
export function topLevelsFolded(tree) {
  const tops = tree.filter((node) => node.hasChildren).map((node) => node.id);
  return tops.length > 0 && tops.every((identifier) => state.collapsedTreeNodes.has(identifier));
}

/** Folds the top-level groups, or opens everything, with the same animation a single row gets. */
export function setAllTreeCollapsed(collapsed) {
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
        redrawMain();
      });
      return;
    }
  }
  state.collapsedTreeNodes = collapsed ? new Set([...state.collapsedTreeNodes, ...tops]) : new Set();
  redrawMain();
  if (!collapsed && !prefersReducedMotion()) openRowsAnimated(nestedTreeRows());
}

/** A pending fold is settled before a new one starts, so the table is never measured mid-movement. */
export function settlePendingFold() {
  if (state.treeFoldTimer === null) return false;
  window.clearTimeout(state.treeFoldTimer);
  state.treeFoldTimer = null;
  redrawMain();
  return true;
}

/**
 * Folds or unfolds one node of the "All metrics" tree.
 *
 * A fold shrinks the rows it hides and then redraws; an unfold redraws and
 * grows the revealed rows back. Both are instant when the person asked for
 * reduced motion.
 */
export function setTreeCollapsed(identifier, collapsed) {
  settlePendingFold();
  if (prefersReducedMotion()) {
    if (collapsed) state.collapsedTreeNodes.add(identifier);
    else state.collapsedTreeNodes.delete(identifier);
    redrawMain();
    return;
  }
  if (!collapsed) {
    state.collapsedTreeNodes.delete(identifier);
    redrawMain();
    openRowsAnimated(treeRowsUnder(identifier));
    return;
  }
  const rows = treeRowsUnder(identifier);
  if (!rows.length) {
    state.collapsedTreeNodes.add(identifier);
    redrawMain();
    return;
  }
  state.treeFoldTimer = closeRowsAnimated(rows, () => {
    state.treeFoldTimer = null;
    state.collapsedTreeNodes.add(identifier);
    redrawMain();
  });
}

/** What a click on a tree row's background does: fold the row, or nothing at all.

Only a row with phases under it answers: a row's name is its link to the
metric's card, so a click beside the name must not navigate anywhere.
*/
export function treeRowClick(node) {
  if (node.hasChildren) setTreeCollapsed(node.id, !state.collapsedTreeNodes.has(node.id));
}

/**
 * A tree row's fold icon, on a row that has phases under it.
 *
 * It is a mark, not a control: the row's whole left side is the target, so a
 * leaf gets the same width of empty space and every name lines up.
 */
export function treeChevron(node) {
  const depthPad = node.depth * 1.2;
  if (!node.hasChildren) return h('span', { class: 'tree-chevron-gap', style: `margin-left: ${depthPad}em` });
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


