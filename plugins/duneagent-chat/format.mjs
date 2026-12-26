// Stable native control identifiers and bounded presentation of protocol data.
import { createHash } from 'node:crypto';
import { isAbsolute, relative, resolve, sep } from 'node:path';
export const cap = (s, n = 24000) => String(s ?? '').slice(0, n);
export const stableId = (...parts) => createHash('sha256').update(parts.map(String).join('\0')).digest('hex').slice(0, 20);
export function pretty(value, max = 120_000) {
  if (value === undefined || value === null) return '';
  if (typeof value === 'string') return cap(value, max);
  try { return cap(JSON.stringify(value, null, 2), max); }
  catch { return '[unavailable]'; }
}
export function toolUpdate(previous, payload) {
  const merged = { ...(previous ?? {}), ...payload };
  const tool = {
    toolCallId: cap(merged.toolCallId, 300),
    title: cap(merged.title || 'Tool', 500),
    status: cap(merged.status, 100),
    kind: cap(merged.kind, 100),
    rawInput: merged.rawInput == null ? undefined : pretty(merged.rawInput),
    rawOutput: merged.rawOutput == null ? undefined : pretty(merged.rawOutput),
    locations: Array.isArray(merged.locations) ? merged.locations.slice(0, 20).map(l => ({
      path: cap(l.path, 4096), line: Number.isInteger(l.line) && l.line > 0 ? l.line : null,
    })) : [],
  };
  if (merged.diff) tool.diff = {
    path: cap(merged.diff.path, 4096),
    oldText: cap(merged.diff.oldText, 250_000),
    newText: cap(merged.diff.newText, 250_000),
  };
  return tool;
}
export function compactUsage(usage) {
  if (!usage) return [];
  const number = n => Number.isFinite(n) ? n.toLocaleString('en-US') : '–';
  const lines = [];
  if (Number.isFinite(usage.contextWindow) && usage.contextWindow > 0 && Number.isFinite(usage.usedTokens)) {
    lines.push(`Context: ${number(usage.usedTokens)} / ${number(usage.contextWindow)} (${Math.round(usage.usedTokens / usage.contextWindow * 100)}%)`);
  }
  lines.push(`In ${number(usage.inputTokens)} · Out ${number(usage.outputTokens)} · Cache ${number(usage.cacheReadTokens)}`);
  const extra = [];
  if (Number.isFinite(usage.lastCacheHitPercent)) extra.push(`Cache hit ${Math.round(usage.lastCacheHitPercent)}%`);
  if (Number.isFinite(usage.tokensPerSecond)) extra.push(`${usage.tokensPerSecond.toFixed(1)} t/s`);
  if (Number.isFinite(usage.lastTurnDurationMs)) extra.push(`${(usage.lastTurnDurationMs / 1000).toFixed(1)}s`);
  if (Number.isFinite(usage.costUsd)) extra.push(`$${usage.costUsd.toFixed(4)}`);
  if (extra.length) lines.push(extra.join(' · '));
  if (usage.lastCacheDrop) lines.push(`Cache drop: ${number(usage.lastCacheDrop.prevHitPercent)}% → ${number(usage.lastCacheDrop.hitPercent)}%`);
  return lines;
}
export const MAX_REVIEWS = 50;
export function projectPath(cwd, path) {
  if (typeof path !== 'string' || !path || !cwd) throw Error('Review requires a project file.');
  const full = resolve(cwd, path), rel = relative(cwd, full);
  if (!rel || rel === '..' || rel.startsWith('..' + sep) || isAbsolute(rel)) throw Error('Review requires a file inside this project.');
  return full;
}
export function reviewFromEditor(editor, comment) {
  if (!editor || typeof editor.path !== 'string' || !isAbsolute(editor.path) || editor.remote) throw Error('Select a local editor file first.');
  const pos = editor.selections?.[0];
  if (!pos?.start || !pos?.end) throw Error('No editor selection available.');
  const text = typeof editor.text === 'string' ? editor.text : '';
  const start = Math.max(1, pos.start.line || 1);
  // A selection ending at column 1 of the next line does not include that line.
  const end = Math.max(start, (pos.end.line || start) - (pos.end.column === 1 && pos.end.line > start ? 1 : 0));
  const snippet = text.split(/\r?\n/).slice(start - 1, Math.min(end, start + 99)).join('\n');
  const anchor = Number.isSafeInteger(editor.document) && Number.isSafeInteger(editor.revision) ? {
    document: editor.document, revision: editor.revision, sideRevision: 0, side: 'editor', line: start,
  } : null;
  return { id: stableId(editor.path, start, end, comment), path: editor.path, startLine: start, endLine: end, codeSnippet: cap(snippet, 10000), comment: cap(comment, 2000), anchor };
}
export function reviewFromLine(cwd, event, diffs) {
  const { document, revision, sideRevision, side, line } = event;
  if (![document, revision, sideRevision, line].every(Number.isSafeInteger) || line < 1 || !['editor', 'before', 'after'].includes(side)) throw Error('Invalid review location.');
  const diff = side !== 'editor' ? diffs.get(document) : null;
  const path = projectPath(cwd, event.path || diff?.path);
  return {
    id: stableId(path, document, revision, side, sideRevision, line),
    path, startLine: line, endLine: line, codeSnippet: cap(event.codeSnippet, 10000), comment: '',
    anchor: { document, revision, sideRevision, side, line },
  };
}
export const reviewLocation = item => item.path + ':' + item.startLine + (item.endLine !== item.startLine ? '-' + item.endLine : '') + (item.anchor?.side === 'before' ? ' (before / original line)' : item.anchor?.side === 'after' ? ' (after / modified line)' : '');
export const reviewText = items => items.length ? 'Review comments:\n' + items.map(x => {
  // Preserve source snapshots even if the working file changes. Make the fence
  // longer than any backtick run inside the snippet.
  const fence = '`'.repeat(Math.max(3, ...Array.from(x.codeSnippet.matchAll(/`+/g), m => m[0].length + 1)));
  return `- ${reviewLocation(x)}\n  ${x.comment}\n${fence}\n${x.codeSnippet}\n${fence}`;
}).join('\n\n') : '';
export const skillContext = (text, commands) => {
  const tokens = new Set((text.match(/(?:^|\s)\/[\w.-]+/g) ?? []).map(t => t.trim().slice(1)));
  return (commands ?? []).filter(s => s.kind === 'skill' && s.filePath && tokens.has(s.name.replace(/^\//, ''))).map(s => ({ name: s.name, filePath: s.filePath }));
};
