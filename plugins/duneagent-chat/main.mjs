// Winc's native page renderer handles layout, text input and theme. This adapter
// speaks Winc's framed plugin protocol and the existing duneagent WebSocket RPC;
// it does not spawn an agent or duplicate the ACP/Pi implementation.
import { readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join, resolve, isAbsolute } from 'node:path';
import { randomUUID } from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { stableId, pretty, toolUpdate, compactUsage, reviewFromEditor, reviewText, skillContext } from './format.mjs';
import { validatedImage, inspectAttachment, appendReference, formatPath, removeReference, attachImage, makePrompt, imageBlocks, fromStoredImage, assetKey } from './attachments.mjs';

const AGENTS = ['agy', 'pi'];
const AGENT_NAMES = ['Antigravity', 'Pi'];
const TIMEOUT = 30_000;
const MAX_FRAME = 4 * 1024 * 1024;
const PAGE = 'chat';

export async function daemonUrl() {
  const dir = process.env.DUNEAGENT_HOME?.trim() || join(homedir(), '.config', 'duneagent');
  let state;
  try {
    state = JSON.parse(await readFile(join(resolve(dir), 'daemon.json'), 'utf8'));
  } catch {
    throw new Error('Dune daemon is not running. Run duneagent daemon start, then Retry.');
  }
  // Never forward the local daemon token to an arbitrary remote host.
  const host = ({ '0.0.0.0': '127.0.0.1', 'localhost': '127.0.0.1', '::': '::1' })[state.host] ?? state.host;
  if (!['127.0.0.1', 'localhost', '::1'].includes(host) ||
      !Number.isInteger(state.port) || state.port < 1 || state.port > 65535 ||
      typeof state.token !== 'string' || !state.token) {
    throw new Error('Invalid local duneagent state. Restart the daemon.');
  }
  return new URL(`ws://${host === '::1' ? '[::1]' : host}:${state.port}/ws?token=${encodeURIComponent(state.token)}`);
}

export class DaemonClient {
  constructor({ url = daemonUrl, Socket = globalThis.WebSocket, onEvent = () => {}, onClose = () => {} } = {}) {
    this.url = url;
    this.Socket = Socket;
    this.onEvent = onEvent;
    this.onClose = onClose;
    this.ws = null;
    this.pending = new Map();
    this.generation = 0;
  }
  async connect() {
    this.close();
    const generation = this.generation;
    const url = await this.url();
    if (generation !== this.generation) throw new Error('Connection superseded.');
    if (typeof this.Socket !== 'function') throw new Error('Node.js 22 or newer is required.');
    const ws = new this.Socket(url);
    this.ws = ws;
    await new Promise((resolveOpen, reject) => {
      const timer = setTimeout(() => { reject(new Error('Dune connection timed out.')); ws.close(); }, TIMEOUT);
      const finish = (err) => {
        clearTimeout(timer);
        if (err) reject(err); else resolveOpen();
      };
      ws.addEventListener('open', () => finish(), { once: true });
      ws.addEventListener('error', () => finish(new Error('Cannot connect to local duneagent.')), { once: true });
      ws.addEventListener('close', () => finish(new Error('Dune connection closed.')), { once: true });
    });
    if (generation !== this.generation || this.ws !== ws) {
      ws.close();
      throw new Error('Connection superseded.');
    }
    ws.addEventListener('message', ({ data }) => {
      if (this.ws !== ws || typeof data !== 'string') return;
      let message;
      try { message = JSON.parse(data); } catch { return; }
      if (message.type === 'res') {
        const pending = this.pending.get(message.id);
        if (!pending) return;
        this.pending.delete(message.id);
        clearTimeout(pending.timer);
        if (message.ok) pending.resolve(message.data);
        else pending.reject(new Error(String(message.error ?? 'Dune RPC failed.')));
      } else if (message.type === 'event') this.onEvent(message);
    });
    ws.addEventListener('close', () => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.rejectPending();
      this.onClose();
    });
    // Never log WebSocket errors: their URL may contain an authentication token.
    ws.addEventListener('error', () => {});
  }
  send(message) {
    if (!this.ws || this.ws.readyState !== 1) throw new Error('Dune is disconnected.');
    this.ws.send(JSON.stringify(message));
  }
  rpc(method, params) {
    const id = randomUUID();
    return new Promise((resolveRpc, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method} timed out.`));
      }, TIMEOUT);
      this.pending.set(id, { resolve: resolveRpc, reject, timer });
      try { this.send({ type: 'req', id, method, params }); }
      catch (error) { clearTimeout(timer); this.pending.delete(id); reject(error); }
    });
  }
  rejectPending() {
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(new Error('Dune connection closed.'));
    }
    this.pending.clear();
  }
  close() {
    ++this.generation;
    const ws = this.ws;
    this.ws = null;
    this.rejectPending();
    if (ws && ws.readyState < 2) ws.close();
  }
}

const copyTurns = (turns = []) => turns.map(t => ({ ...t, toolCalls: [...(t.toolCalls ?? [])] }));
const cap = (s, n = 24_000) => String(s ?? '').slice(-n);
const excerpt = (s, n = 24_000) => { const text = String(s ?? ''); return text.length > n ? text.slice(0, n) + '\n… (preview truncated)' : text; };

export class Chat {
  constructor(sendPage, makeClient = options => new DaemonClient(options), hostRequest = async () => { throw Error('Winc request unavailable.'); }, page = PAGE, openEditor = null) {
    this.sendPage = sendPage;
    this.makeClient = makeClient;
    this.hostRequest = hostRequest;
    this.page = page;
    this.openEditor = openEditor;
    this.images = [];
    this.assets = new Set();
    this.nextAssets = new Map();
    this.assetBytes = 0;
    this.attachmentQueue = Promise.resolve();
    this.attaching = 0;
    this.scope = 0;
    this.expandedImages = new Set();
    this.expanded = new Set();
    this.actions = new Map();
    this.sessionConfig = null;
    this.usage = null;
    this.quota = null;
    this.keepalivePaused = false;
    this.keepaliveStatus = null;
    this.slashCommands = [];
    this.reviewComments = [];
    this.historyRefs = [];
    this.queue = [];
    this.queuePaused = false;
    this.queueTimer = null;
    this.backendState = 'disconnected';
    this.approvals = [];
    this.approvalLoaded = false;
    this.slashQuery = '';
    this.tab = null;
    this.cwd = null;
    this.agent = null;
    this.workspaceKey = null;
    this.sessions = [];
    this.sessionId = null;
    this.turns = [];
    this.draft = '';
    this.status = 'disconnected';
    this.error = '';
    this.busy = false;
    this.sending = false;
    this.loading = false;
    this.client = null;
    this.panelId = randomUUID();
    this.epoch = 0;
    this.renderTimer = null;
    this.inputVersion = 0;
  }
  emit(method, data) {
    if (this.tab !== null) this.sendPage(method, { page: this.page, tab: this.tab, ...data });
  }
  resetConnection() {
    ++this.epoch;
    this.client?.close();
    this.client = null;
    this.workspaceKey = null;
    this.status = 'disconnected';
    this.loading = this.busy = this.sending = false;
    clearTimeout(this.renderTimer);
    this.renderTimer = null;
    clearTimeout(this.queueTimer);
    this.queueTimer = null;
    if (this.queue.length) this.queuePaused = true;
  }
  workspace(place) {
    const path = typeof place?.path === 'string' && isAbsolute(place.path) && !place.remote ? place.path : null;
    if (path === this.cwd) return;
    this.resetConnection();
    this.cwd = path;
    this.sessionId = null;
    this.sessions = [];
    this.turns = [];
    this.draft = '';
    this.images = [];
    this.expandedImages.clear();
    this.expanded.clear();
    this.sessionConfig = this.usage = this.quota = this.keepaliveStatus = null; this.approvals = []; this.approvalLoaded = false;
    this.slashCommands = []; this.reviewComments = []; this.historyRefs = []; this.queue = []; this.queuePaused = false; this.approvals = []; this.approvalLoaded = false; this.slashQuery = '';
    this.attaching = 0;
    this.attachmentQueue = Promise.resolve();
    ++this.scope;
    ++this.inputVersion;
    this.error = '';
    if (this.tab !== null) {
      this.render();
      if (path) void this.connect();
    }
  }
  subscribe() {
    this.client.send({ type: 'subscribe', clientPanelId: this.panelId, cwd: this.cwd, agentId: this.agent, sessionId: this.sessionId, unreadCount: 0 });
  }
  async connect(agent = this.agent, resume = this.sessionId) {
    if (!this.cwd || this.tab === null) { this.render(); return; }
    this.resetConnection();
    const generation = this.epoch;
    this.status = 'connecting'; this.error = ''; this.loading = true;
    this.render();
    const client = this.makeClient({
      onEvent: msg => { if (this.epoch === generation) this.event(msg); },
      onClose: () => {
        if (this.epoch !== generation) return;
        this.status = 'disconnected'; this.loading = this.busy = this.sending = false;
        if (this.queue.length) this.queuePaused = true;
        this.error = 'Connection closed. Retry to resume; prompts are never automatically resent.';
        this.render();
      },
    });
    this.client = client;
    try {
      await client.connect();
      const data = await client.rpc('workspace/init', { cwd: this.cwd, ...(agent ? { agentId: agent } : {}) });
      if (this.epoch !== generation) return;
      this.workspaceKey = data.workspaceKey;
      this.agent = AGENTS.includes(data.agentId) ? data.agentId : 'agy';
      this.sessions = Array.isArray(data.sessions) ? data.sessions : [];
      this.backendState = data.connectionState || 'disconnected';
      this.sessionConfig = data.sessionConfig ?? null;
      this.slashCommands = data.slashCommands ?? [];
      this.keepalivePaused = Boolean(data.keepalivePaused);
      this.usage = this.quota = this.keepaliveStatus = null;
      if (data.connectionError) this.error = cap(data.connectionError, 500);
      this.sessionId = null;
      this.turns = [];
      this.status = 'connected'; this.loading = false;
      this.subscribe();
      if (resume) await this.load(resume);
    } catch (err) {
      if (this.epoch !== generation) return;
      client.close(); this.client = null; this.status = 'disconnected'; this.loading = false;
      this.error = cap(err.message, 500);
    }
    this.render();
  }
  async request(method, params = {}) {
    if (this.status !== 'connected' || !this.client) throw new Error('Connect to Dune first.');
    return this.client.rpc(method, { cwd: this.cwd, agentId: this.agent, ...params });
  }
  async load(id) {
    if (!id || this.loading || this.busy || this.sending) return;
    const generation = this.epoch;
    this.loading = true; this.error = ''; this.render();
    try {
      const data = await this.request('sessions/load', { sessionId: id });
      if (generation !== this.epoch) return;
      if (!data.session) throw new Error('Session is unavailable.');
      this.sessionId = data.session.id; this.turns = copyTurns(data.session.turns);
      this.sessionConfig = data.sessionConfig ?? null;
      this.usage = data.usage ?? null;
      this.keepaliveStatus = data.keepaliveStatus ?? null;
      this.slashCommands = data.slashCommands ?? this.slashCommands;
      this.busy = this.turns.some(t => t.isStreaming);
      this.subscribe();
    } catch (err) {
      if (generation === this.epoch) this.error = cap(err.message, 500);
    } finally {
      if (generation === this.epoch) { this.loading = false; this.render(); }
    }
  }
  async create() {
    const generation = this.epoch;
    const data = await this.request('sessions/create');
    if (generation !== this.epoch) throw Error('Session creation superseded.');
    this.sessionConfig = data.sessionConfig ?? this.sessionConfig;
    this.slashCommands = data.slashCommands ?? this.slashCommands;
    this.usage = this.keepaliveStatus = null;
    return data.session;
  }
  async newSession() {
    if (this.loading || this.busy || this.sending) return;
    const generation = this.epoch;
    this.loading = true; this.error = ''; this.render();
    try {
      const session = await this.create();
      if (generation !== this.epoch) return;
      this.useSession(session);
    } catch (err) { if (generation === this.epoch) this.error = cap(err.message, 500); }
    finally { if (generation === this.epoch) { this.loading = false; this.render(); } }
  }
  useSession(session) {
    if (!session?.id) throw new Error('Dune returned an invalid session.');
    this.sessions = [session, ...this.sessions.filter(s => s.id !== session.id)];
    this.sessionId = session.id; this.turns = copyTurns(session.turns);
    if (this.queue.length) this.queuePaused = true;
    this.subscribe();
  }
  setDraft(text) {
    this.draft = text;
    this.emit('winc/setInput', { id: `prompt-${this.inputVersion}`, value: text });
  }
  retainImages() {
    this.images = this.images.filter(i => this.draft.includes(i.token));
  }
  addImage(image) {
    const item = attachImage(this.images, this.draft, image);
    this.images.push(item);
    this.setDraft(appendReference(this.draft, item.token));
    this.render();
  }
  enqueuePaths(paths, scope = this.scope) {
    if (scope !== this.scope || !Array.isArray(paths) || !this.cwd || this.tab === null) return Promise.resolve();
    const local = [...new Set(paths)].slice(0, 32);
    this.attaching++;
    this.render();
    const queue = this.attachmentQueue.then(async () => {
      for (const path of local) {
        if (scope !== this.scope) return;
        try {
          const item = await inspectAttachment(path);
          if (scope !== this.scope) return;
          if (item.image) this.addImage(item.image);
          else this.setDraft(appendReference(this.draft, formatPath(item.path)));
        } catch (err) { if (scope === this.scope) this.error = cap(err.message, 500); }
      }
    }).finally(() => {
      if (scope === this.scope) { this.attaching--; this.render(); }
    });
    this.attachmentQueue = queue;
    return queue;
  }
  async chooseAttachments() {
    const scope = this.scope;
    try {
      const response = await this.hostRequest('winc/chooseFile', { title: 'Attach files or images', multiple: true });
      if (scope === this.scope) await this.enqueuePaths(response?.paths ?? []);
    } catch (err) {
      if (scope === this.scope) { this.error = cap(err.message, 500); this.render(); }
    }
  }
  removeImage(token) {
    this.images = this.images.filter(i => i.token !== token);
    this.expandedImages.clear();
    this.setDraft(removeReference(this.draft, token));
    this.render();
  }
  imageNode(image, width = 132) {
    const key = stableId(this.panelId, assetKey(image));
    if (!this.nextAssets.has(key)) {
      if (this.nextAssets.size >= 24 || this.assetBytes + image.size > 24_000_000) return { type: 'text', text: image.name || image.token || 'Image attachment (preview limit)', muted: true };
      this.assetBytes += image.size;
      this.nextAssets.set(key, image);
    }
    return { type: 'image', key, width, alt: image.name || image.token || 'Attachment' };
  }
  imageRows(images, editable = false, context = 'draft') {
    return images.slice(0, 8).flatMap(image => {
      const key = stableId(context, image.token, assetKey(image));
      return [{
        type: 'box', direction: 'row', gap: 8, children: [
          this.imageNode(image, this.expandedImages.has(key) ? 300 : (editable ? 88 : 128)),
          { type: 'box', gap: 4, children: [
            { type: 'text', text: cap(image.token || image.name || 'Image', 80), role: 'metadata' },
            { type: 'box', direction: 'row', gap: 4, children: [
              { type: 'button', id: `image-view:${key}`, text: this.expandedImages.has(key) ? 'Shrink' : 'Preview', icon: 'winc:preview', compact: true, quiet: true, tooltip: this.expandedImages.has(key) ? 'Shrink' : 'Preview' },
              ...(editable ? [{ type: 'button', id: `image-remove:${image.token}`, text: 'Remove', icon: 'winc:delete', compact: true, quiet: true, tooltip: 'Remove attachment' }] : []),
            ] },
          ] },
        ],
      }];
    });
  }
  async send(value = this.draft) {
    if (this.loading || this.sending || this.status !== 'connected') return;
    if (this.busy) { this.queuePrompt(value); return; }
    if (!String(value).trim() && !this.attaching) return;
    // Disable the composer for this submission while already-requested file
    // reads settle, so a dropped image can never accidentally be omitted.
    if (value !== this.draft) this.draft = String(value);
    const generation = this.epoch;
    this.expanded.delete('approvals');
    this.busy = this.sending = true; this.error = ''; this.render();
    try {
      await this.attachmentQueue;
      if (generation !== this.epoch) return;
      const prompt = this.draft.trim();
      if (!prompt) { this.busy = false; this.sending = false; this.render(); return; }
      const attached = imageBlocks(prompt, this.images);
      const prepared = this.preparePrompt(prompt, attached);
      if (!this.sessionId) {
        const session = await this.create();
        if (generation !== this.epoch) return;
        this.useSession(session);
      }
      const sent = await this.request('prompt/send', { sessionId: this.sessionId, ...prepared });
      if (generation !== this.epoch) return;
      if (!sent?.ok) throw new Error('Dune did not accept the prompt.');
      // The daemon broadcasts userTurnAppended before acknowledging the send.
      // Clear only this submission, not a draft typed while the request was pending.
      if (this.draft.trim() === prompt) { this.draft = ''; this.images = []; this.expandedImages.clear(); ++this.inputVersion; }
      this.reviewComments = []; this.historyRefs = [];
    } catch (err) {
      if (generation !== this.epoch) return;
      this.error = cap(err.message, 500); this.busy = false;
    } finally { if (generation === this.epoch) this.sending = false; }
    this.render();
  }
  async cancel() {
    if (!this.busy || !this.sessionId || this.loading) return;
    const generation = this.epoch;
    if (this.queue.length) this.queuePaused = true;
    try { await this.request('prompt/cancel', { sessionId: this.sessionId }); }
    catch (err) { if (generation === this.epoch) { this.error = cap(err.message, 500); this.render(); } }
  }
  event(msg) {
    if (msg.workspaceKey !== this.workspaceKey || msg.agentId !== this.agent) return;
    const { type, payload = {} } = msg.event ?? {};
    if (type === 'daemon/sessionsUpdated' && Array.isArray(payload.sessions)) {
      this.sessions = payload.sessions;
      const session = this.sessions.find(s => s.id === this.sessionId);
      if (session) {
        this.turns = copyTurns(session.turns);
        this.busy = this.sending || this.turns.some(t => t.isStreaming);
      }
      if (!this.busy && !this.sending && this.queue.length && !this.queuePaused) {
        clearTimeout(this.queueTimer); this.queueTimer = setTimeout(() => void this.sendQueued(), 150);
      }
      this.render(); return;
    }
    if (type === 'acp/connectionState') {
      this.backendState = payload.state || 'disconnected';
      if (payload.error) this.error = cap(payload.error, 500);
      this.render(); return;
    }
    if (type === 'acp/availableCommands') {
      this.slashCommands = payload.items ?? []; this.render(); return;
    }
    if (type === 'acp/sessionConfig' && (!payload.sessionId || payload.sessionId === this.sessionId)) {
      this.sessionConfig = payload.config ?? null; this.render(); return;
    }
    if (type === 'daemon/quotaUpdated') {
      const quotas = Object.values(payload.quotas ?? {});
      this.quota = quotas.find(q => q.groupName === this.quota?.groupName) ?? quotas[0] ?? this.quota;
      this.render(); return;
    }
    if (payload.sessionId !== this.sessionId || !this.sessionId) return;
    if (type === 'acp/usageUpdate') { this.usage = payload.usage; this.scheduleRender(); return; }
    if (type === 'daemon/keepaliveStatus') { this.keepaliveStatus = payload.status; this.render(); return; }
    if (type === 'daemon/keepaliveCapped') { this.error = 'Keep-alive reached its limit.'; this.render(); return; }

    if (type === 'daemon/userTurnAppended') {
      // This broadcast carries only display text, not the image bytes or the
      // sender's panel ID. A queued prompt or another view can reuse the same
      // image token as our current draft. Never guess its thumbnail from local
      // attachments; use the daemon's authoritative persisted turn instead.
      this.turns.push({ id: randomUUID(), role: 'user', text: payload.prompt, createdAt: payload.timestamp,
        imagesPending: /\[#image\d+\]/.test(payload.prompt ?? '') });
      this.busy = true;
    } else if (type === 'acp/agentMessageChunk' || type === 'acp/agentThoughtChunk' || type === 'acp/toolCall') {
      let turn = this.turns.at(-1);
      if (!turn || turn.role !== 'assistant' || !turn.isStreaming) {
        turn = { id: randomUUID(), role: 'assistant', text: '', thought: '', toolCalls: [], isStreaming: true };
        this.turns.push(turn);
      }
      if (type === 'acp/agentMessageChunk') turn.text = cap(turn.text + payload.text, 250_000);
      if (type === 'acp/agentThoughtChunk') turn.thought = cap(turn.thought + payload.text, 100_000);
      if (type === 'acp/toolCall') {
        const tools = turn.toolCalls ??= [];
        const index = tools.findIndex(t => t.toolCallId === payload.toolCallId);
        const tool = toolUpdate(index >= 0 ? tools[index] : null, payload);
        if (index >= 0) tools[index] = tool; else tools.push(tool);
      }
      this.busy = true;
    } else if (type === 'acp/turnFinished' || type === 'acp/error') {
      this.busy = false;
      const turn = this.turns.at(-1);
      if (turn?.role === 'assistant') turn.isStreaming = false;
      if (type === 'acp/error') { this.error = cap(payload.message, 500); this.queuePaused = true; }
      else if (this.queue.length && !this.queuePaused) this.queueTimer = setTimeout(() => void this.sendQueued(), 150);
      this.render(); return;
    } else return;
    this.scheduleRender();
  }
  scheduleRender() {
    if (this.renderTimer !== null) return;
    this.renderTimer = setTimeout(() => { this.renderTimer = null; this.render(); }, 50);
  }
  preparePrompt(prompt, attached) {
    const review = reviewText(this.reviewComments);
    const displayPrompt = [review, prompt].filter(Boolean).join('\n\n');
    const skillRefs = this.agent === 'agy' ? skillContext(prompt, this.slashCommands) : [];
    const instructions = skillRefs.length ? 'Referenced skills (read the SKILL.md file and follow its instructions):\n' + skillRefs.map(s => `- ${s.name}: ${s.filePath}`).join('\n') : '';
    const full = [displayPrompt, instructions].filter(Boolean).join('\n\n');
    return { prompt: makePrompt(prompt, attached, full), displayPrompt,
      ...(skillRefs.length ? { skillRefs } : {}),
      ...(this.historyRefs.length ? { historyRefs: this.historyRefs.slice() } : {}) };
  }
  async setOption(kind, value) {
    if (!value || this.loading || this.busy || this.sending) return;
    const generation = this.epoch;
    this.loading = true; this.error = ''; this.render();
    try {
      if (!this.sessionId) this.useSession(await this.create());
      if (generation !== this.epoch) return;
      const configId = kind === 'model' ? this.sessionConfig?.modelConfigId : this.sessionConfig?.effortConfigId;
      if (!configId) throw Error('The agent did not advertise this configuration option.');
      const data = await this.request('config/setOption', { sessionId: this.sessionId, configId, value });
      if (generation === this.epoch) { this.sessionConfig = data.sessionConfig ?? this.sessionConfig; this.quota = null; }
    } catch (err) { if (generation === this.epoch) this.error = cap(err.message, 500); }
    finally { if (generation === this.epoch) { this.loading = false; this.render(); } }
  }
  async refreshQuota() {
    const generation = this.epoch;
    try {
      const data = await this.client.rpc('quota/get', { cwd: this.cwd, ...(this.sessionConfig?.modelId ? { modelId: this.sessionConfig.modelId } : {}), force: true });
      if (generation === this.epoch) this.quota = data.quota;
    } catch (err) { if (generation === this.epoch) this.error = cap(err.message, 500); }
    this.render();
  }
  async toggleKeepalive() {
    const generation = this.epoch;
    try {
      const data = await this.client.rpc('keepalive/togglePause', { cwd: this.cwd, paused: !this.keepalivePaused });
      if (generation === this.epoch) this.keepalivePaused = Boolean(data.paused);
    } catch (err) { if (generation === this.epoch) this.error = cap(err.message, 500); }
    this.render();
  }
  async syncSessions() {
    if (this.busy || this.loading || this.sending) return;
    const generation = this.epoch; this.loading = true; this.render();
    try {
      const result = await this.request('sessions/sync');
      if (generation === this.epoch) this.sessions = result.sessions ?? this.sessions;
    } catch (err) { if (generation === this.epoch) this.error = cap(err.message, 500); }
    finally { if (generation === this.epoch) { this.loading = false; this.render(); } }
  }
  async pickHistory(reference = false) {
    if (this.busy || this.loading || this.sending) return;
    const generation = this.epoch;
    try {
      const { sessions = [] } = await this.client.rpc('sessions/listAll', { cwd: this.cwd });
      if (generation !== this.epoch) return;
      const options = sessions.slice(0, 150);
      if (!options.length) { this.error = 'No historical sessions.'; this.render(); return; }
      const chosen = await this.hostRequest('winc/showPick', { title: reference ? 'Reference history' : 'Open session history', items: options.map(s => ({ label: cap(s.title || s.sessionId, 130), detail: `${s.agentId} · ${s.turnCount ?? 0} turns` })) });
      if (generation !== this.epoch || !Number.isInteger(chosen?.index)) return;
      const session = options[chosen.index];
      if (!session || !AGENTS.includes(session.agentId)) return;
      if (reference) {
        if (!this.historyRefs.some(x => x.sessionId === session.sessionId && x.agentId === session.agentId)) this.historyRefs.push({ sessionId: session.sessionId, agentId: session.agentId, title: session.title || session.sessionId });
        this.render();
      } else if (session.agentId === this.agent) await this.load(session.sessionId);
      else await this.connect(session.agentId, session.sessionId);
    } catch (err) { if (generation === this.epoch) { this.error = cap(err.message, 500); this.render(); } }
  }
  async deleteSession() {
    if (!this.sessionId || this.busy || this.loading || this.sending) return;
    const generation = this.epoch, sessionId = this.sessionId;
    try {
      const confirm = await this.hostRequest('winc/showPick', { title: 'Delete this session? This cannot be undone.', items: [{ label: 'Cancel' }, { label: 'Delete session' }], selected: 0 });
      if (generation !== this.epoch || this.sessionId !== sessionId || confirm?.index !== 1) return;
      const response = await this.request('sessions/delete', { sessionId });
      if (generation !== this.epoch) return;
      this.sessions = response.sessions ?? this.sessions.filter(s => s.id !== sessionId);
      this.sessionId = null; this.turns = []; this.usage = this.keepaliveStatus = null; this.subscribe(); this.render();
    } catch (err) { if (generation === this.epoch) { this.error = cap(err.message, 500); this.render(); } }
  }
  async pickSlash() {
    const generation = this.epoch;
    try {
      const commands = (await this.request('slashCommands/get')).commands ?? this.slashCommands;
      if (generation !== this.epoch) return;
      this.slashCommands = commands;
      if (!commands.length) { this.error = 'No slash commands advertised.'; this.render(); return; }
      const options = commands.slice(0, 150);
      const chosen = await this.hostRequest('winc/showPick', { title: 'Commands and skills', items: options.map(s => ({ label: '/' + String(s.name || '').replace(/^\//, ''), detail: cap(s.description, 300) })) });
      if (generation !== this.epoch || !Number.isInteger(chosen?.index)) return;
      const item = options[chosen.index];
      if (item) this.setDraft(appendReference(this.draft, item.insertText || '/' + item.name.replace(/^\//, '')));
      this.render();
    } catch (err) { if (generation === this.epoch) { this.error = cap(err.message, 500); this.render(); } }
  }
  slashSuggestions() {
    const match = /(?:^|\s)\/([\w.-]*)$/.exec(this.draft);
    if (!match) return [];
    const query = match[1].toLowerCase();
    return this.slashCommands.filter(s => String(s.name || '').replace(/^\//, '').toLowerCase().startsWith(query)).slice(0, 5);
  }
  insertSlash(item) {
    const inserted = item.insertText || '/' + item.name.replace(/^\//, '');
    this.setDraft(this.draft.replace(/(^|\s)\/[\w.-]*$/, (_, gap) => gap + inserted + ' '));
    this.render();
  }
  projectApproval(item) {
    const normal = value => {
      if (typeof value !== 'string') return null;
      const result = value.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
      return process.platform === 'win32' ? result.toLowerCase() : result;
    };
    return item?.kind === 'project_session_dispatch' && normal(item.payload?.workspaceCwd) === normal(this.cwd);
  }
  async refreshApprovals() {
    const scope = this.scope, generation = this.epoch;
    try {
      // This is the daemon's personal-agent project dispatch queue, not ACP's
      // session/request_permission (which the daemon handles internally).
      const result = await this.client.rpc('personalAgent/get', {});
      if (scope !== this.scope || generation !== this.epoch) return;
      this.approvals = (result.approvals ?? []).filter(i => this.projectApproval(i));
      this.approvalLoaded = true; this.expanded.add('approvals'); this.render();
    } catch (err) { if (scope === this.scope) { this.error = cap(err.message, 500); this.render(); } }
  }
  async decideApproval(item, decision) {
    const scope = this.scope, generation = this.epoch;
    if (!this.projectApproval(item) || item.status !== 'pending') return;
    if (decision === 'approve' && String(item.payload?.prompt ?? '').length > 50000) { this.error = 'Approval is too large to review safely here; use Dune dashboard.'; this.render(); return; }
    try {
      const confirm = await this.hostRequest('winc/showPick', {
        title: `${decision === 'approve' ? 'Approve' : 'Reject'} project dispatch: ${cap(item.title, 80)}`,
        items: [{ label: 'Cancel' }, { label: decision === 'approve' ? 'Approve and dispatch' : 'Reject', detail: cap(item.summary || item.payload?.prompt, 300) }],
      });
      if (scope !== this.scope || generation !== this.epoch || confirm?.index !== 1) return;
      // Never force a conflicting dispatch or approve an unrelated workspace.
      const result = await this.client.rpc('personalAgent/approvals/decide', { id: item.id, decision, force: false });
      if (scope !== this.scope || generation !== this.epoch) return;
      if (result.conflictWarning) this.error = cap(result.conflictWarning, 500);
      const updated = result.approval;
      if (updated?.id === item.id) this.approvals = this.approvals.map(i => i.id === item.id ? updated : i);
      this.render();
    } catch (err) { if (scope === this.scope) { this.error = cap(err.message, 500); this.render(); } }
  }
  async addReview() {
    const generation = this.epoch;
    try {
      // Only request editor contents in response to this explicit user action.
      const editor = await this.hostRequest('winc/getEditor', { text: true });
      if (generation !== this.epoch) return;
      const result = await this.hostRequest('winc/showInput', { title: 'Review comment for selected code', placeholder: 'Describe the change you want' });
      if (generation !== this.epoch || !result?.value?.trim()) return;
      this.reviewComments.push(reviewFromEditor(editor, result.value));
      this.render();
    } catch (err) { if (generation === this.epoch) { this.error = cap(err.message, 500); this.render(); } }
  }
  queuePrompt(value = this.draft) {
    if (!this.sessionId || this.attaching || this.sending || this.status !== 'connected') return;
    const text = String(value).trim();
    if (!text || this.queue.length >= 10) return;
    this.queue.push({ id: randomUUID(), sessionId: this.sessionId, agent: this.agent, workspace: this.cwd, payload: this.preparePrompt(text, imageBlocks(text, this.images)) });
    this.draft = ''; this.images = []; this.reviewComments = []; this.historyRefs = []; ++this.inputVersion;
    this.render();
  }
  async sendQueued() {
    if (this.busy || this.sending || this.loading || this.status !== 'connected') return;
    const first = this.queue[0];
    if (!first || first.sessionId !== this.sessionId || first.agent !== this.agent || first.workspace !== this.cwd) {
      if (first) { this.queuePaused = true; this.error = 'Queued prompts belong to another session. Switch back or remove them.'; this.render(); }
      return;
    }
    const generation = this.epoch;
    this.busy = this.sending = true; this.queuePaused = false; this.render();
    try {
      const sent = await this.request('prompt/send', { sessionId: first.sessionId, ...first.payload });
      if (generation === this.epoch) {
        if (!sent?.ok) throw new Error('Dune did not accept the queued prompt.');
        this.queue = this.queue.filter(q => q.id !== first.id);
      }
    } catch (err) {
      if (generation === this.epoch) {
        // The daemon may have accepted the request before disconnecting; do not retry automatically.
        this.error = cap(err.message, 500); this.queuePaused = true; this.busy = false;
      }
    } finally { if (generation === this.epoch) { this.sending = false; this.render(); } }
  }
  action(id, fn) { this.actions.set(id, fn); return id; }
  toggle(id) { if (this.expanded.has(id)) this.expanded.delete(id); else this.expanded.add(id); this.render(); }
  async showDiff(tool) {
    try { await this.hostRequest('winc/showDiff', { title: tool.diff?.path || tool.title || 'Agent change', left: { title: 'Before', text: tool.diff?.oldText ?? '' }, right: { title: 'After', text: tool.diff?.newText ?? '' } }); }
    catch (err) { this.error = cap(err.message, 500); this.render(); }
  }
  visibleSessions() {
    const sessions = this.sessions.slice(0, 100);
    if (this.sessionId && !sessions.some(s => s.id === this.sessionId)) {
      const current = this.sessions.find(s => s.id === this.sessionId);
      if (current) sessions.push(current);
    }
    return sessions;
  }
  // Native quick-pick menus keep secondary actions out of the conversation.
  async pickAction(title, items, selectedIndex = 0) {
    const generation = this.epoch, sessionId = this.sessionId;
    try {
      if (!items.length) return;
      const selected = await this.hostRequest('winc/showPick', { title, selected: Math.max(0, selectedIndex), items: items.map(({ label, detail }) => ({ label, ...(detail ? { detail } : {}) })) });
      if (generation !== this.epoch || sessionId !== this.sessionId || !Number.isInteger(selected?.index)) return;
      await items[selected.index]?.action?.();
    } catch (err) {
      if (generation === this.epoch) { this.error = cap(err.message, 500); this.render(); }
    }
  }
  async pickSession() {
    if (this.busy || this.sending || this.loading) return;
    const sessions = this.visibleSessions();
    await this.pickAction('Chat sessions', [
      { label: '+ New chat', action: () => this.newSession() },
      ...sessions.map(s => ({ label: s.title || s.id, detail: s.id === this.sessionId ? 'Current session' : 'Open session', action: () => this.load(s.id) })),
      { label: 'Search all sessions…', action: () => this.pickHistory() },
    ], sessions.findIndex(s => s.id === this.sessionId) + 1);
  }
  async pickModel() {
    if (this.busy || this.sending || this.loading) return;
    const config = this.sessionConfig ?? {};
    const items = [
      ...AGENTS.map((agent, i) => ({ label: AGENT_NAMES[i], detail: agent === this.agent ? 'Agent · current' : 'Switch agent', action: () => agent === this.agent ? undefined : this.connect(agent, null) })),
      ...(config.availableModels ?? []).map(m => ({ label: m.name || m.value, detail: m.value === config.modelId ? 'Model · current' : 'Model', action: () => this.setOption('model', m.value) })),
      ...(config.availableEfforts ?? []).map(e => ({ label: e.name || e.value, detail: e.value === config.effortId ? 'Reasoning · current' : 'Reasoning', action: () => this.setOption('effort', e.value) })),
    ];
    await this.pickAction('Agent, model and reasoning', items, items.findIndex(item => item.detail === 'Model · current'));
  }
  async pickMore() {
    const idle = !this.busy && !this.sending && !this.loading;
    await this.pickAction('Chat actions', [
      ...(this.page === PAGE && this.openEditor ? [{ label: 'Open in editor tab', action: () => this.openEditor({ agent: this.agent, sessionId: this.sessionId }) }] : []),
      ...(idle ? [
        { label: 'Search session history', action: () => this.pickHistory() },
        { label: 'Sync sessions', action: () => this.syncSessions() },
        { label: 'Commands and skills', action: () => this.pickSlash() },
        { label: 'Review selected editor code', action: () => this.addReview() },
        { label: 'Reference another session', action: () => this.pickHistory(true) },
      ] : []),
      { label: 'Usage, quota and keep-alive', action: () => this.pickUsage() },
      { label: 'Project approvals', action: () => this.refreshApprovals() },
      ...(idle ? [{ label: 'Reconnect', action: () => this.connect() },
        ...(this.sessionId ? [{ label: 'Delete current session…', action: () => this.deleteSession() }] : [])] : []),
    ]);
  }
  async pickUsage() {
    const lines = compactUsage(this.usage);
    const quotas = (this.quota?.windows ?? []).map(q => ({ label: q.label, detail: `${q.usedPercent}% used${q.resetsAt ? ' · ' + q.resetsAt : ''}` }));
    await this.pickAction('Usage and quota', [
      ...(lines.length ? lines : ['No usage reported yet']).map(label => ({ label })),
      ...quotas,
      ...(this.quota?.error ? [{ label: this.quota.error }] : []),
      { label: 'Refresh quota', action: async () => { const generation = this.epoch; await this.refreshQuota(); if (generation === this.epoch) await this.pickUsage(); } },
      { label: this.keepalivePaused ? 'Resume keep-alive' : 'Pause keep-alive', detail: this.keepaliveStatus ? `${this.keepaliveStatus.count ?? 0} pings · ${this.keepaliveStatus.enabled ? 'enabled' : 'off'}` : '', action: () => this.toggleKeepalive() },
    ]);
  }
  async pickQueue() {
    if (this.sending) return;
    await this.pickAction('Queued prompts', [
      ...(this.queuePaused && !this.busy ? [{ label: 'Send next queued prompt', action: () => this.sendQueued() }] : []),
      ...this.queue.map(q => ({ label: excerpt(q.payload.displayPrompt, 130), detail: 'Remove from queue', action: () => { if (!this.sending) { this.queue = this.queue.filter(x => x.id !== q.id); this.render(); } } })),
    ]);
  }
  nodes() {
    this.actions.clear();
    const button = (id, text, primary = false, disabled = false) => ({ type: 'button', id, text, primary, disabled });
    const txt = (text, muted = false) => ({ type: 'text', text, muted, ...(muted ? { role: 'metadata' } : {}) });
    const reading = source => ({ type: 'markdown', role: 'reading', source });
    const row = children => ({ type: 'box', direction: 'row', gap: 6, children });
    const bind = (id, label, fn, disabled = false) => button(this.action(id, fn), label, false, disabled);
    const disclosure = (id, label, fn) => ({ ...bind(id, label, fn), quiet: true, tooltip: label });
    const icon = (id, name, tooltip, primary = false, disabled = false) => ({ ...button(id, tooltip, primary, disabled), icon: 'winc:' + name, compact: true, quiet: !primary, tooltip });
    const picker = (id, label, tooltip, disabled = false) => ({ ...button(id, label, false, disabled), fill: true, quiet: true, tooltip });
    const nodes = [];
    if (!this.cwd) { nodes.push({ type: 'heading', text: 'Dune Chat' }, txt('Open a local project folder to chat.', true)); return nodes; }
    if (this.status !== 'connected') {
      nodes.push({ type: 'heading', text: 'Dune Chat' }, txt(this.status === 'connecting' ? 'Connecting to duneagent…' : 'Dune disconnected.', true));
      if (this.error) nodes.push(txt(this.error));
      nodes.push(button('retry', 'Retry', true, this.loading));
      return nodes;
    }
    const locked = this.busy || this.loading || this.sending;
    const model = this.sessionConfig ?? {};
    const current = this.sessions.find(s => s.id === this.sessionId);
    const title = current?.title || (this.sessionId ? 'Chat' : 'New chat');
    const short = (value, n) => String(value ?? '').length > n ? String(value).slice(0, n - 1) + '…' : String(value ?? '');
    const usageText = this.usage?.contextWindow > 0 ? `Context ${Math.round(this.usage.usedTokens / this.usage.contextWindow * 100)}%` : '';
    // One unobtrusive header row. No always-open settings or session controls.
    nodes.push(row([
      picker('session-menu', '▾ ' + short(title, 240), title + ' · Switch session', locked),
      icon('new', 'add', 'New chat', false, locked),
      icon('history', 'history', 'Session history', false, locked),
      icon('more', 'settings', 'Chat actions' + (usageText ? ' · ' + usageText : '')),
    ]));
    const transcript = [];
    if (this.approvalLoaded && this.expanded.has('approvals')) {
      transcript.push(row([bind('hide-approvals', '‹ Back to chat', () => this.toggle('approvals')), button('approvals', 'Refresh')]));
      if (!this.approvals.length) transcript.push(txt('No dispatch approvals for this workspace.', true));
      for (const item of this.approvals.slice(0, 30)) {
        transcript.push({ type: 'box', style: 'card', children: [
          txt(`${item.status} · ${item.title}`), txt(cap(item.summary, 1000), true),
          ...(item.payload?.prompt ? [{ type: 'markdown', source: excerpt(item.payload.prompt, 50000) }] : []),
          ...(item.status === 'pending' ? [row([
            bind(`approve:${stableId(item.id)}`, 'Approve…', () => void this.decideApproval(item, 'approve')),
            bind(`reject:${stableId(item.id)}`, 'Reject…', () => void this.decideApproval(item, 'reject')),
          ])] : []),
        ] });
      }
    } else {
      if (!this.turns.length) transcript.push({ type: 'box', align: 'center', gap: 10, children: [{ type: 'heading', text: 'How can I help?' }, txt('Ask about this project, or drop a file or image.', true)] });
      let remainingText = 420_000;
      const bounded = (value, limit = 24000) => {
        const result = excerpt(value, Math.max(0, Math.min(limit, remainingText)));
        remainingText = Math.max(0, remainingText - result.length);
        return result;
      };
      for (const turn of this.turns.slice(-24)) {
        const turnKey = stableId(turn.id, turn.createdAt, turn.role);
        const message = [txt(turn.role === 'user' ? 'You' : AGENT_NAMES[AGENTS.indexOf(this.agent)] ?? 'Agent', true)];
        const thoughtId = `thought:${turnKey}`, toolsId = `tools:${turnKey}`;
        if (turn.thought && turn.toolCalls?.length && !this.expanded.has(thoughtId) && !this.expanded.has(toolsId)) {
          const running = turn.toolCalls.some(t => t.status === 'in_progress' || t.status === 'pending');
          message.push(row([
            disclosure(thoughtId, '▸ Thinking', () => this.toggle(thoughtId)),
            disclosure(toolsId, `▸ ${running ? 'Running' : 'Used'} ${turn.toolCalls.length} tool${turn.toolCalls.length === 1 ? '' : 's'}`, () => this.toggle(toolsId)),
          ]));
        } else {
          if (turn.thought) {
            const id = thoughtId;
            message.push(disclosure(id, this.expanded.has(id) ? '▾ Thinking' : '▸ Thinking', () => this.toggle(id)));
            if (this.expanded.has(id)) message.push({ type: 'markdown', source: bounded(turn.thought, 32000) });
          }
          if (turn.toolCalls?.length) {
            const group = toolsId;
            const running = turn.toolCalls.some(t => t.status === 'in_progress' || t.status === 'pending');
            message.push(disclosure(group, `${this.expanded.has(group) ? '▾' : '▸'} ${running ? 'Running' : 'Used'} ${turn.toolCalls.length} tool${turn.toolCalls.length === 1 ? '' : 's'}`, () => this.toggle(group)));
            if (this.expanded.has(group)) {
              for (const tool of turn.toolCalls.slice(-20)) {
                const id = `tool:${stableId(turnKey, tool.toolCallId)}`;
                message.push(disclosure(id, `${this.expanded.has(id) ? '▾' : '▸'} ${cap(tool.title || 'Tool', 160)} · ${tool.status || 'unknown'}`, () => this.toggle(id)));
                if (!this.expanded.has(id)) continue;
                const raw = `raw:${id}`;
                message.push(disclosure(raw, this.expanded.has(raw) ? 'Structured view' : 'Raw JSON', () => this.toggle(raw)));
                if (this.expanded.has(raw)) message.push({ type: 'code', language: 'json', text: bounded(pretty(tool), 40000) });
                else {
                  if (tool.rawInput !== undefined) message.push(txt('Input', true), { type: 'code', language: 'json', text: bounded(pretty(tool.rawInput), 18000) });
                  if (tool.rawOutput !== undefined) message.push(txt('Output', true), { type: 'code', language: 'text', text: bounded(pretty(tool.rawOutput), 36000) });
                  if (tool.diff) message.push(bind(`diff:${id}`, 'Open native diff · ' + cap(tool.diff.path || '', 90), () => void this.showDiff(tool)));
                  for (const [i, location] of (tool.locations ?? []).slice(0, 10).entries()) {
                    if (!isAbsolute(location.path)) continue;
                    message.push(bind(`loc:${id}:${i}`, 'Open ' + cap(location.path, 80) + (location.line ? ':' + location.line : ''), () => this.sendPage('winc/openFile', { path: location.path, ...(location.line ? { line: location.line } : {}) })));
                  }
                }
              }
            }
          }
        }
        if (turn.text) {
          const id = `message:${turnKey}`;
          message.push(reading(bounded(turn.text, this.expanded.has(id) ? 100000 : 24000)));
          if (turn.text.length > 24000) message.push(bind(id, this.expanded.has(id) ? 'Collapse long message' : 'Expand long message', () => this.toggle(id)));
        }
        const stored = (turn.images ?? []).map(fromStoredImage).filter(Boolean);
        if (stored.length) message.push(...this.imageRows(stored, false, turnKey));
        else if (turn.imagesPending) message.push(txt('Attachment preview pending session sync.', true));
        if (turn.error) message.push(txt(cap(turn.error, 500)));
        if (turn.stopReason && turn.stopReason !== 'end_turn') message.push(txt(`Stopped: ${turn.stopReason}`, true));
        transcript.push({ type: 'box', gap: 6, ...(turn.role === 'user' ? { style: 'card' } : {}), children: message });
      }
      if (this.busy) transcript.push(txt('Working…', true));
    }
    nodes.push({ type: 'box', id: 'transcript', grow: true, anchor: 'end', gap: 16, drop: true, ...(!this.turns.length && !this.busy && !this.expanded.has('approvals') ? { align: 'center' } : {}), children: transcript });
    if (this.error) nodes.push({ type: 'box', maxHeight: 60, children: [txt(this.error)] });
    if (this.queue.length) nodes.push(row([
      button('queue-menu', `${this.queue.length} queued${this.queuePaused ? ' · paused' : ''} ▾`, false, this.sending),
      ...(this.queuePaused && !this.busy ? [button('send-queued', 'Resume')] : []),
    ]));
    const context = [];
    for (const review of this.reviewComments) context.push(row([
      txt(short(`Review ${review.path.split(/[\\/]/).at(-1)}:${review.startLine}`, 38), true),
      bind(`remove-review:${review.id}`, '×', () => { this.reviewComments = this.reviewComments.filter(x => x.id !== review.id); this.render(); }),
    ]));
    for (const ref of this.historyRefs) context.push(row([
      txt(short('Ref: ' + ref.title, 38), true),
      bind(`remove-ref:${stableId(ref.sessionId, ref.agentId)}`, '×', () => { this.historyRefs = this.historyRefs.filter(x => x.sessionId !== ref.sessionId || x.agentId !== ref.agentId); this.render(); }),
    ]));
    if (context.length) nodes.push({ type: 'box', maxHeight: 80, gap: 4, children: context });
    const suggestions = !this.sending ? this.slashSuggestions() : [];
    if (suggestions.length) nodes.push({ type: 'box', maxHeight: 92, gap: 4, children: suggestions.map(item => bind(`slash-suggest:${stableId(item.name)}`, '/' + item.name.replace(/^\//, '') + (item.kind === 'skill' ? ' · Skill' : ''), () => this.insertSlash(item))) });
    const agentName = AGENT_NAMES[AGENTS.indexOf(this.agent)] || 'Agent';
    const modelName = model.availableModels?.find(m => m.value === model.modelId)?.name || model.modelName || model.modelId || 'Model';
    const effortName = model.availableEfforts?.find(e => e.value === model.effortId)?.name || model.effortId || '';
    const modelLabel = (this.agent === 'agy' ? 'AGY' : agentName) + ' · ' + short(modelName, 160) + (effortName ? ' · ' + short(effortName, 60) : '');
    nodes.push({ type: 'box', id: 'attachment-drop', drop: true, style: 'card', gap: 6, children: [
      ...(this.images.length ? [{ type: 'box', id: 'attachment-tray', maxHeight: 110, children: this.imageRows(this.images, true) }] : []),
      { type: 'input', id: `prompt-${this.inputVersion}`, multiline: true, images: true, files: true, submit: 'enter', placeholder: 'Ask anything…', value: this.draft, disabled: this.sending },
      row([
        icon('attach', 'add', 'Attach files or images', false, this.sending),
        picker('model-menu', '▾ ' + modelLabel, agentName + ' · ' + modelName + (effortName ? ' · ' + effortName : '') + ' · Choose agent, model or reasoning', locked),
        ...(this.busy ? [icon('stop', 'stop', 'Stop generation', true, !this.sessionId), icon('send', 'send', 'Queue prompt', false, this.loading || this.sending)] : [icon('send', 'send', 'Send prompt', true, this.loading || this.sending)]),
      ]),
      ...(this.attaching ? [txt('Preparing attachments…', true)] : []),
    ] });
    return nodes;
  }
  render() {
    clearTimeout(this.renderTimer); this.renderTimer = null;
    this.nextAssets = new Map(); this.assetBytes = 0;
    const nodes = this.nodes();
    // Send binary image payload once and refer to native page assets by key.
    for (const [key, image] of this.nextAssets) {
      if (!this.assets.has(key)) this.sendPage('winc/putImage', { key, mime: image.mimeType, data: image.data });
    }
    this.emit('winc/render', { nodes, width: 'normal', inlineHeader: this.page === PAGE });
    for (const key of this.assets) if (!this.nextAssets.has(key)) this.sendPage('winc/putImage', { key, data: null });
    this.assets = new Set(this.nextAssets.keys());
  }
  handle(method, params = {}) {
    if (method === 'winc/initialize') { this.workspace(params.workspace); return; }
    if (method === 'winc/workspaceChanged') { this.workspace(params); return; }
    if (method === 'winc/pageOpened' && params.page === this.page) {
      this.tab = params.tab; this.render();
      if (this.cwd && this.status === 'disconnected') void this.connect();
      return;
    }
    if (method === 'winc/exit' || (method === 'winc/pageClosed' && params.tab === this.tab)) {
      if (this.client && this.status === 'connected') {
        try { this.client.send({ type: 'unsubscribe', clientPanelId: this.panelId }); } catch {}
      }
      for (const key of this.assets) this.sendPage('winc/putImage', { key, data: null });
      this.assets.clear(); this.images = []; ++this.scope;
      this.tab = null; this.resetConnection(); return;
    }
    if (params.page !== this.page || params.tab !== this.tab || this.tab === null) return;
    if ((method === 'winc/input' || method === 'winc/submit') && params.id === `prompt-${this.inputVersion}`) {
      this.draft = String(params.value ?? '');
      const count = this.images.length;
      this.retainImages();
      if (method === 'winc/submit') void this.send(this.draft);
      else {
        const query = this.slashSuggestions().map(s => s.name).join(' ');
        if (count !== this.images.length || query !== this.slashQuery) { this.slashQuery = query; this.render(); }
      }
    }
    if (method === 'winc/paste' && params.id === `prompt-${this.inputVersion}` && !this.sending) {
      try { this.addImage(validatedImage(params.data, params.mime)); }
      catch (err) { this.error = cap(err.message, 500); this.render(); }
    }
    if (method === 'winc/drop' && [`prompt-${this.inputVersion}`, 'attachment-drop', 'transcript'].includes(params.id) && !this.sending) void this.enqueuePaths(params.paths);
    if (method === 'winc/change' && !this.loading && !this.busy && !this.sending) {
      const index = Array.isArray(params.value) ? params.value[0] : params.value;
      if (params.id === 'agent' && AGENTS[index] && AGENTS[index] !== this.agent) void this.connect(AGENTS[index], null);
      if (params.id === 'model' && Number.isInteger(index)) {
        const option = this.sessionConfig?.availableModels?.[index]; if (option) void this.setOption('model', option.value);
      }
      if (params.id === 'effort' && Number.isInteger(index)) {
        const option = this.sessionConfig?.availableEfforts?.[index]; if (option) void this.setOption('effort', option.value);
      }
      if (params.id === 'session' && Number.isInteger(index) && index > 0) {
        const session = this.visibleSessions()[index - 1];
        if (session) void this.load(session.id);
      }
    }
    if (method === 'winc/click') {
      const action = this.actions.get(params.id);
      if (action) { action(); return; }
      if (params.id === 'session-menu') void this.pickSession();
      else if (params.id === 'model-menu') void this.pickModel();
      else if (params.id === 'more') void this.pickMore();
      else if (params.id === 'queue-menu') void this.pickQueue();
      else if (params.id === 'retry' && !this.loading && !this.busy && !this.sending) void this.connect();
      else if (params.id === 'new') void this.newSession();
      else if (params.id === 'send') void this.send();
      else if (params.id === 'stop') void this.cancel();
      else if (params.id === 'attach' && !this.sending) void this.chooseAttachments();
      else if (params.id === 'history') void this.pickHistory(false);
      else if (params.id === 'history-ref') void this.pickHistory(true);
      else if (params.id === 'sync') void this.syncSessions();
      else if (params.id === 'delete-session') void this.deleteSession();
      else if (params.id === 'slash') void this.pickSlash();
      else if (params.id === 'review') void this.addReview();
      else if (params.id === 'quota') void this.refreshQuota();
      else if (params.id === 'approvals') void this.refreshApprovals();
      else if (params.id === 'editor-tab' && this.openEditor) this.openEditor({ agent: this.agent, sessionId: this.sessionId });
      else if (params.id === 'keepalive') void this.toggleKeepalive();
      else if (params.id === 'send-queued') void this.sendQueued();
      else if (typeof params.id === 'string' && params.id.startsWith('image-remove:') && !this.sending) this.removeImage(params.id.slice(13));
      else if (typeof params.id === 'string' && params.id.startsWith('image-view:')) {
        const key = params.id.slice(11);
        if (this.expandedImages.has(key)) this.expandedImages.delete(key); else this.expandedImages.add(key);
        this.render();
      }
    }
  }
}

// Winc uses Content-Length framed JSON-RPC over stdio (not newline framing).
export function frame(message) {
  const body = Buffer.from(JSON.stringify(message));
  return Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`), body]);
}
export function parser(onMessage) {
  let buffer = Buffer.alloc(0);
  return chunk => {
    buffer = Buffer.concat([buffer, chunk]);
    while (buffer.length) {
      const offset = buffer.indexOf('\r\n\r\n');
      if (offset < 0) {
        if (buffer.length > 8192) throw new Error('Invalid Winc frame header.');
        return;
      }
      const length = Number(/(?:^|\r\n)Content-Length:\s*(\d+)/i.exec(buffer.subarray(0, offset).toString())?.[1]);
      if (!Number.isInteger(length) || length < 0 || length > MAX_FRAME) throw new Error('Invalid Winc frame length.');
      const end = offset + 4 + length;
      if (buffer.length < end) return;
      const message = JSON.parse(buffer.subarray(offset + 4, end));
      buffer = buffer.subarray(end);
      onMessage(message);
    }
  };
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const write = message => process.stdout.write(frame({ jsonrpc: '2.0', ...message }));
  const pendingHost = new Map();
  const hostRequest = (method, params) => new Promise((resolveHost, reject) => {
    const id = randomUUID();
    const timer = setTimeout(() => { pendingHost.delete(id); reject(Error('Winc request timed out.')); }, 120_000);
    pendingHost.set(id, { resolve: resolveHost, reject, timer });
    write({ id, method, params });
  });
  const chats = new Map();
  let workspace = null;
  let pendingEditor = null;
  const send = (method, params) => write({ method, params });
  const openEditor = selection => {
    const current = [...chats.values()].find(chat => chat.page === 'chat-tab');
    if (current && selection.agent && !current.busy && !current.loading) {
      if (current.agent !== selection.agent) void current.connect(selection.agent, selection.sessionId);
      else if (selection.sessionId && current.sessionId !== selection.sessionId) void current.load(selection.sessionId);
    } else if (!current) pendingEditor = selection;
    send('winc/openPage', { page: 'chat-tab' });
  };
  const read = parser(message => {
    const { method, params = {}, id, error, result } = message;
    if (!method && pendingHost.has(id)) {
      const pending = pendingHost.get(id);
      pendingHost.delete(id);
      clearTimeout(pending.timer);
      if (error) pending.reject(Error(error.message || 'Winc request failed.'));
      else pending.resolve(result);
      return;
    }
    if (method === 'winc/initialize' || method === 'winc/workspaceChanged') {
      workspace = method === 'winc/initialize' ? params.workspace : params;
      pendingEditor = null;
      for (const chat of chats.values()) chat.workspace(workspace);
      return;
    }
    if (method === 'winc/pageOpened' && [PAGE, 'chat-tab'].includes(params.page)) {
      if (!chats.has(params.tab)) {
        const chat = new Chat(send, undefined, hostRequest, params.page, openEditor);
        chat.workspace(workspace);
        if (params.page === 'chat-tab' && pendingEditor) {
          chat.agent = pendingEditor.agent; chat.sessionId = pendingEditor.sessionId; pendingEditor = null;
        }
        chats.set(params.tab, chat);
      }
      chats.get(params.tab).handle(method, params);
      return;
    }
    if (method === 'winc/exit') {
      for (const chat of chats.values()) chat.handle(method, params);
      process.exit(0);
    }
    const chat = chats.get(params.tab);
    if (chat) {
      chat.handle(method, params);
      if (method === 'winc/pageClosed') chats.delete(params.tab);
    }
  });
  process.stdin.on('data', read);
  process.stdin.on('end', () => { for (const chat of chats.values()) chat.resetConnection(); process.exit(0); });
}
