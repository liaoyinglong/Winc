// Winc's native page renderer handles layout, text input and theme. This adapter
// speaks Winc's framed plugin protocol and the existing duneagent WebSocket RPC;
// it does not spawn an agent or duplicate the ACP/Pi implementation.
import { readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join, resolve, isAbsolute } from 'node:path';
import { randomUUID } from 'node:crypto';
import { pathToFileURL } from 'node:url';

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

export class Chat {
  constructor(sendPage, makeClient = options => new DaemonClient(options)) {
    this.sendPage = sendPage;
    this.makeClient = makeClient;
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
    if (this.tab !== null) this.sendPage(method, { page: PAGE, tab: this.tab, ...data });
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
      this.sessionId = null;
      this.turns = [];
      this.status = 'connected'; this.loading = false;
      this.subscribe();
      if (resume && this.sessions.some(s => s.id === resume)) await this.load(resume);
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
      this.busy = this.turns.some(t => t.isStreaming);
      this.subscribe();
    } catch (err) {
      if (generation === this.epoch) this.error = cap(err.message, 500);
    } finally {
      if (generation === this.epoch) { this.loading = false; this.render(); }
    }
  }
  async create() {
    const data = await this.request('sessions/create');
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
    this.subscribe();
  }
  async send(value = this.draft) {
    const prompt = String(value).trim();
    if (!prompt || this.loading || this.busy || this.sending || this.status !== 'connected') return;
    const generation = this.epoch;
    this.busy = this.sending = true; this.error = ''; this.render();
    try {
      if (!this.sessionId) {
        const session = await this.create();
        if (generation !== this.epoch) return;
        this.useSession(session);
      }
      const sent = await this.request('prompt/send', { sessionId: this.sessionId, prompt, displayPrompt: prompt });
      if (generation !== this.epoch) return;
      if (!sent?.ok) throw new Error('Dune did not accept the prompt.');
      // The daemon broadcasts userTurnAppended before acknowledging the send.
      // Clear only this submission, not a draft typed while the request was pending.
      if (this.draft.trim() === prompt) { this.draft = ''; ++this.inputVersion; }
    } catch (err) {
      if (generation !== this.epoch) return;
      this.error = cap(err.message, 500); this.busy = false;
    } finally { if (generation === this.epoch) this.sending = false; }
    this.render();
  }
  async cancel() {
    if (!this.busy || !this.sessionId || this.loading) return;
    const generation = this.epoch;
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
      this.render(); return;
    }
    if (payload.sessionId !== this.sessionId || !this.sessionId) return;
    if (type === 'daemon/userTurnAppended') {
      this.turns.push({ id: randomUUID(), role: 'user', text: payload.prompt, createdAt: payload.timestamp });
      this.busy = true;
    } else if (type === 'acp/agentMessageChunk' || type === 'acp/agentThoughtChunk' || type === 'acp/toolCall') {
      let turn = this.turns.at(-1);
      if (!turn || turn.role !== 'assistant' || !turn.isStreaming) {
        turn = { id: randomUUID(), role: 'assistant', text: '', thought: '', toolCalls: [], isStreaming: true };
        this.turns.push(turn);
      }
      if (type === 'acp/agentMessageChunk') turn.text = cap(turn.text + payload.text);
      if (type === 'acp/agentThoughtChunk') turn.thought = cap(turn.thought + payload.text);
      if (type === 'acp/toolCall') {
        turn.toolCalls = (turn.toolCalls ?? []).filter(t => t.toolCallId !== payload.toolCallId);
        turn.toolCalls.push({ toolCallId: payload.toolCallId, title: cap(payload.title, 500), status: cap(payload.status, 100) });
      }
      this.busy = true;
    } else if (type === 'acp/turnFinished' || type === 'acp/error') {
      this.busy = false;
      const turn = this.turns.at(-1);
      if (turn?.role === 'assistant') turn.isStreaming = false;
      if (type === 'acp/error') this.error = cap(payload.message, 500);
      this.render(); return;
    } else return;
    this.scheduleRender();
  }
  scheduleRender() {
    if (this.renderTimer !== null) return;
    this.renderTimer = setTimeout(() => { this.renderTimer = null; this.render(); }, 50);
  }
  visibleSessions() {
    const sessions = this.sessions.slice(0, 100);
    if (this.sessionId && !sessions.some(s => s.id === this.sessionId)) {
      const current = this.sessions.find(s => s.id === this.sessionId);
      if (current) sessions.push(current);
    }
    return sessions;
  }
  nodes() {
    const button = (id, text, primary = false, disabled = false) => ({ type: 'button', id, text, primary, disabled });
    const txt = (text, muted = false) => ({ type: 'text', text, muted });
    const row = children => ({ type: 'box', direction: 'row', gap: 8, children });
    const nodes = [{ type: 'heading', text: 'Dune Chat' }];
    if (!this.cwd) { nodes.push(txt('Open a local project folder to chat.', true)); return nodes; }
    if (this.status !== 'connected') {
      nodes.push(txt(this.status === 'connecting' ? 'Connecting to duneagent…' : 'Dune disconnected.', true));
      if (this.error) nodes.push(txt(this.error));
      nodes.push(button('retry', 'Retry', true, this.loading));
      return nodes;
    }
    const sessions = this.visibleSessions();
    nodes.push(
      txt('Connected · local duneagent', true),
      { type: 'select', id: 'agent', kind: 'buttons', options: AGENT_NAMES, value: Math.max(0, AGENTS.indexOf(this.agent)), disabled: this.busy || this.loading },
      { type: 'select', id: 'session', options: ['Select session…', ...sessions.map(s => cap(s.title || s.id, 100))], value: Math.max(0, sessions.findIndex(s => s.id === this.sessionId) + 1), disabled: this.busy || this.loading },
      row([button('new', '+ New session', false, this.busy || this.loading), button('retry', 'Reconnect', false, this.busy || this.loading)]),
      { type: 'separator' }
    );
    if (!this.turns.length) nodes.push(txt('Ask an agent about your workspace.', true));
    for (const turn of this.turns.slice(-24)) {
      nodes.push({ type: 'heading', text: turn.role === 'user' ? 'You' : AGENT_NAMES[AGENTS.indexOf(this.agent)] ?? 'Agent' });
      if (turn.text) nodes.push({ type: 'markdown', source: cap(turn.text) });
      if (turn.toolCalls?.length) nodes.push(txt(turn.toolCalls.slice(-8).map(t => `${t.status || 'Tool'} · ${t.title || 'Action'}`).join('\n'), true));
      if (turn.error) nodes.push(txt(cap(turn.error, 500)));
    }
    if (this.error) nodes.push(txt(this.error));
    if (this.busy) nodes.push(txt('Agent is working…', true));
    nodes.push({ type: 'separator' }, { type: 'input', id: `prompt-${this.inputVersion}`, multiline: true, submit: 'enter', placeholder: 'Ask Dune…', value: this.draft },
      row([button('send', 'Send', true, this.busy || this.loading), button('stop', 'Stop', false, !this.busy || !this.sessionId)]));
    return nodes;
  }
  render() {
    clearTimeout(this.renderTimer); this.renderTimer = null;
    this.emit('winc/render', { nodes: this.nodes(), width: 'wide' });
  }
  handle(method, params = {}) {
    if (method === 'winc/initialize') { this.workspace(params.workspace); return; }
    if (method === 'winc/workspaceChanged') { this.workspace(params); return; }
    if (method === 'winc/pageOpened' && params.page === PAGE) {
      this.tab = params.tab; this.render();
      if (this.cwd && this.status === 'disconnected') void this.connect();
      return;
    }
    if (method === 'winc/exit' || (method === 'winc/pageClosed' && params.tab === this.tab)) {
      if (this.client && this.status === 'connected') {
        try { this.client.send({ type: 'unsubscribe', clientPanelId: this.panelId }); } catch {}
      }
      this.tab = null; this.resetConnection(); return;
    }
    if (params.page !== PAGE || params.tab !== this.tab || this.tab === null) return;
    if ((method === 'winc/input' || method === 'winc/submit') && params.id === `prompt-${this.inputVersion}`) {
      this.draft = String(params.value ?? '');
      if (method === 'winc/submit') void this.send(this.draft);
    }
    if (method === 'winc/change' && !this.loading && !this.busy && !this.sending) {
      const index = Array.isArray(params.value) ? params.value[0] : params.value;
      if (params.id === 'agent' && AGENTS[index] && AGENTS[index] !== this.agent) void this.connect(AGENTS[index], null);
      if (params.id === 'session' && Number.isInteger(index) && index > 0) {
        const session = this.visibleSessions()[index - 1];
        if (session) void this.load(session.id);
      }
    }
    if (method === 'winc/click') {
      if (params.id === 'retry' && !this.loading && !this.busy && !this.sending) void this.connect();
      else if (params.id === 'new') void this.newSession();
      else if (params.id === 'send') void this.send();
      else if (params.id === 'stop') void this.cancel();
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
  const chat = new Chat((method, params) => process.stdout.write(frame({ jsonrpc: '2.0', method, params })));
  const read = parser(({ method, params }) => {
    chat.handle(method, params);
    if (method === 'winc/exit') process.exit(0);
  });
  process.stdin.on('data', read);
  process.stdin.on('end', () => { chat.resetConnection(); process.exit(0); });
}
