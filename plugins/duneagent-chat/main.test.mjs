import test from 'node:test';
import assert from 'node:assert/strict';
import { Chat, DaemonClient, daemonUrl, frame, parser } from './main.mjs';

const tick = () => new Promise(resolve => setImmediate(resolve));
class FakeDune {
  constructor(options) { Object.assign(this, options); this.requests = []; this.sent = []; this.closed = false; }
  async connect() {}
  send(msg) { if (this.closed) throw Error('closed'); this.sent.push(msg); }
  close() { this.closed = true; }
  emit(type, payload, workspaceKey = '/project', agentId = 'pi') {
    this.onEvent({ workspaceKey, agentId, event: { type, payload } });
  }
  async rpc(method, params) {
    this.requests.push({ method, params });
    if (method === 'workspace/init') return { workspaceKey: params.cwd, agentId: params.agentId ?? 'pi', sessions: [{ id: 'old', title: 'History', turns: [{ id: 'u', role: 'user', text: 'Earlier question' }] }] };
    if (method === 'sessions/create') return { session: { id: 'new', title: 'New', turns: [] } };
    if (method === 'sessions/load') return { session: { id: params.sessionId, title: 'History', turns: [{ id: 'u', role: 'user', text: 'Earlier question' }] } };
    if (method === 'prompt/send') {
      this.emit('daemon/userTurnAppended', { sessionId: params.sessionId, prompt: params.displayPrompt }, params.cwd, params.agentId);
      return { ok: true };
    }
    if (method === 'prompt/cancel') return { ok: true };
    throw Error('unexpected RPC ' + method);
  }
}
function setup() {
  const pages = [], clients = [];
  const chat = new Chat((method, params) => pages.push({ method, params }), options => {
    const client = new FakeDune(options); clients.push(client); return client;
  });
  chat.handle('winc/initialize', { workspace: { path: '/project', remote: null } });
  chat.handle('winc/pageOpened', { page: 'chat', tab: 12 });
  return { chat, pages, clients };
}
test('workspace scope, subscribe, create, streaming, stop and session history', async () => {
  const { chat, clients } = setup();
  await tick();
  const ws = clients[0];
  assert.equal(chat.agent, 'pi');
  assert.equal(chat.status, 'connected');
  assert.equal(ws.sent[0].type, 'subscribe');
  assert.equal(ws.sent[0].cwd, '/project');
  chat.draft = 'Explain src/main.ts';
  await chat.send();
  assert.deepEqual(ws.requests.map(x => x.method), ['workspace/init', 'sessions/create', 'prompt/send']);
  assert.deepEqual(ws.requests.at(-1).params, { cwd: '/project', agentId: 'pi', sessionId: 'new', prompt: 'Explain src/main.ts', displayPrompt: 'Explain src/main.ts' });
  assert.equal(chat.draft, '');
  assert.equal(chat.turns.length, 1);
  ws.emit('acp/agentMessageChunk', { sessionId: 'new', text: 'ignore' }, '/other');
  ws.emit('acp/agentMessageChunk', { sessionId: 'old', text: 'ignore' });
  ws.emit('acp/agentMessageChunk', { sessionId: 'new', text: 'Hello' });
  ws.emit('acp/agentMessageChunk', { sessionId: 'new', text: ' world' });
  assert.equal(chat.turns.at(-1).text, 'Hello world');
  await chat.cancel();
  assert.equal(ws.requests.at(-1).method, 'prompt/cancel');
  ws.emit('acp/turnFinished', { sessionId: 'new', stopReason: 'end_turn' });
  await chat.load('old');
  assert.equal(chat.turns[0].text, 'Earlier question');
  chat.handle('winc/pageClosed', { page: 'chat', tab: 12 });
  assert.equal(ws.sent.at(-1).type, 'unsubscribe');
  assert.equal(ws.closed, true);
});
test('workspace switch drops old session, draft and late old events; remote is rejected', async () => {
  const { chat, clients } = setup();
  await tick();
  await chat.newSession();
  chat.draft = 'old draft';
  chat.handle('winc/workspaceChanged', { path: '/new-root', remote: null });
  await tick();
  assert.equal(chat.cwd, '/new-root');
  assert.equal(chat.sessionId, null);
  assert.equal(chat.draft, '');
  assert.equal(clients[0].closed, true);
  clients[0].emit('daemon/sessionsUpdated', { sessions: [{ id: 'wrong', turns: [] }] });
  assert.equal(chat.sessions[0].id, 'old');
  chat.handle('winc/workspaceChanged', { path: null, remote: { host: 'remote', path: '/project' } });
  assert.equal(chat.cwd, null);
  assert.equal(chat.client, null);
});
test('failed or closed connection does not launch or resend a prompt', async () => {
  const { chat, clients } = setup();
  await tick();
  clients[0].onClose();
  await chat.send('do not resend');
  assert.equal(clients[0].requests.length, 1);
  assert.equal(chat.status, 'disconnected');
  chat.resetConnection();
});
test('framing handles split and concatenated multibyte messages', () => {
  const messages = [];
  const read = parser(x => messages.push(x));
  const all = Buffer.concat([frame({ type: 'a', text: '你好' }), frame({ type: 'b' })]);
  for (let i = 0; i < all.length; i += 3) read(all.subarray(i, i+3));
  assert.deepEqual(messages, [{ type: 'a', text: '你好' }, { type: 'b' }]);
});
test('WebSocket RPC envelope, response correlation and events', async () => {
  class Socket extends EventTarget {
    constructor(url) { super(); this.url = url; this.sent = []; this.readyState = 0; queueMicrotask(() => { this.readyState = 1; this.dispatchEvent(new Event('open')); }); }
    send(raw) { this.sent.push(JSON.parse(raw)); }
    incoming(data) { this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify(data) })); }
    close() { this.readyState = 3; this.dispatchEvent(new Event('close')); }
  }
  const events = [];
  const client = new DaemonClient({ Socket, url: async () => new URL('ws://127.0.0.1:12345/ws?token=fixture'), onEvent: m => events.push(m) });
  await client.connect();
  const socket = client.ws;
  const response = client.rpc('workspace/init', { cwd: '/project' });
  const req = socket.sent[0];
  assert.equal(req.type, 'req');
  assert.equal(req.method, 'workspace/init');
  socket.incoming({ type: 'res', id: req.id, ok: true, data: { ok: true } });
  assert.deepEqual(await response, { ok: true });
  socket.incoming({ type: 'event', workspaceKey: '/project', agentId: 'agy', event: { type: 'acp/turnFinished' } });
  assert.equal(events.length, 1);
  const pending = client.rpc('sessions/sync', {});
  client.close();
  await assert.rejects(pending, /closed/);
});

test('real loopback WebSocket handshake and framed RPC (mock daemon)', async () => {
  const { createServer } = await import('node:http');
  const { createHash } = await import('node:crypto');
  const server = createServer();
  const sockets = new Set();
  let seen;
  const upgraded = new Promise(resolveUpgrade => {
    server.on('upgrade', (req, socket) => {
      seen = req.url;
      sockets.add(socket);
      socket.on('close', () => sockets.delete(socket));
      const accept = createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
      socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + '\r\n\r\n');
      let buffered = Buffer.alloc(0);
      socket.on('data', chunk => {
        buffered = Buffer.concat([buffered, chunk]);
        while (buffered.length >= 2) {
          const opcode = buffered[0] & 15;
          const length = buffered[1] & 127;
          if (length >= 126 || !(buffered[1] & 128)) { socket.destroy(); return; }
          if (buffered.length < 6 + length) return;
          const mask = buffered.subarray(2, 6);
          const data = Buffer.from(buffered.subarray(6, 6 + length));
          for (let i = 0; i < data.length; i++) data[i] ^= mask[i % 4];
          buffered = buffered.subarray(6 + length);
          if (opcode === 8) { socket.end(Buffer.from([0x88, 0])); return; }
          if (opcode !== 1) continue;
          const rpc = JSON.parse(data.toString());
          const reply = Buffer.from(JSON.stringify({ type: 'res', id: rpc.id, ok: true, data: { ok: true } }));
          socket.write(Buffer.concat([Buffer.from([0x81, reply.length]), reply]));
        }
      });
      resolveUpgrade();
    });
  });
  await new Promise((resolveListen, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolveListen); });
  const client = new DaemonClient({ url: async () => new URL(`ws://127.0.0.1:${server.address().port}/ws?token=fixture`) });
  try {
    await client.connect();
    await upgraded;
    assert.equal(seen, '/ws?token=fixture');
    assert.deepEqual(await client.rpc('workspace/init', { cwd: '/p' }), { ok: true });
  } finally {
    client.close();
    for (const socket of sockets) socket.destroy();
    await new Promise(resolveClose => server.close(resolveClose));
  }
});

test('daemon token can only be addressed to local loopback', async () => {
  const { mkdtemp, writeFile, rm } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const dir = await mkdtemp(join(tmpdir(), 'dune-state-test-'));
  const old = process.env.DUNEAGENT_HOME;
  process.env.DUNEAGENT_HOME = dir;
  try {
    await writeFile(join(dir, 'daemon.json'), JSON.stringify({ host: '0.0.0.0', port: 65432, token: 'fixture & token' }));
    const url = await daemonUrl();
    assert.equal(url.hostname, '127.0.0.1');
    assert.equal(url.searchParams.get('token'), 'fixture & token');
    await writeFile(join(dir, 'daemon.json'), JSON.stringify({ host: '10.0.0.2', port: 65432, token: 'fixture-secret' }));
    await assert.rejects(daemonUrl(), err => /Invalid local/.test(err.message) && !err.message.includes('fixture-secret'));
  } finally {
    if (old === undefined) delete process.env.DUNEAGENT_HOME;
    else process.env.DUNEAGENT_HOME = old;
    await rm(dir, { recursive: true, force: true });
  }
});
