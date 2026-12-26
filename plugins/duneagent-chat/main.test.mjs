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

const tinyPng = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X/wAAAABJRU5ErkJggg==';
test('pasted image is a real ACP ContentBlock, with inline token and retained history preview', async () => {
  const { chat, clients, pages } = setup();
  await tick();
  chat.handle('winc/paste', { page: 'chat', tab: 12, id: 'prompt-1', mime: 'image/png', data: tinyPng });
  assert.equal(chat.images.length, 1);
  assert.match(chat.draft, /\[#image1\]/);
  assert.ok(pages.some(p => p.method === 'winc/putImage' && p.params.data === tinyPng));
  await chat.send();
  const prompt = clients[0].requests.at(-1);
  assert.equal(prompt.method, 'prompt/send');
  assert.equal(prompt.params.displayPrompt, '[#image1]');
  assert.deepEqual(prompt.params.prompt, [{ type: 'text', text: '[#image1]' }, { type: 'image', mimeType: 'image/png', data: tinyPng }]);
  assert.equal(chat.images.length, 0);
  assert.equal(chat.turns[0].imagesPending, true);
  assert.equal(chat.turns[0].images, undefined);
  clients[0].emit('daemon/sessionsUpdated', { sessions: [{ id: 'new', turns: [
    { id: 'u', role: 'user', text: '[#image1]', images: [{ token: '[#image1]', dataUrl: 'data:image/png;base64,' + tinyPng }] }
  ] }] });
  assert.equal(chat.turns[0].images[0].dataUrl, 'data:image/png;base64,' + tinyPng);
  chat.resetConnection();
});
test('mixed drop adds only ordinary file path text and encodes real images', async () => {
  const { mkdtemp, writeFile, rm } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const dir = await mkdtemp(join(tmpdir(), 'dune-attach-'));
  const { chat, clients } = setup();
  await tick();
  const image = join(dir, 'screen.png');
  const file = join(dir, 'notes with spaces.md');
  try {
    await writeFile(image, Buffer.from(tinyPng, 'base64'));
    await writeFile(file, 'PRIVATE_CONTENT_ONLY_PATH_SHOULD_BE_SENT');
    chat.handle('winc/drop', { page: 'chat', tab: 12, id: 'attachment-drop', paths: [file, image] });
    await chat.send(); // waits for the accepted drop, even on an initially empty composer
    const request = clients[0].requests.at(-1);
    assert.equal(request.method, 'prompt/send');
    assert.ok(request.params.displayPrompt.includes(file));
    assert.ok(request.params.displayPrompt.includes('[#image1]'));
    assert.ok(!JSON.stringify(request).includes('PRIVATE_CONTENT_ONLY_PATH_SHOULD_BE_SENT'));
    assert.equal(request.params.prompt[1].data, tinyPng);
  } finally { chat.resetConnection(); await rm(dir, { recursive: true, force: true }); }
});
test('choosing files uses host picker and removing an image clears token and block', async () => {
  const { mkdtemp, writeFile, rm } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const dir = await mkdtemp(join(tmpdir(), 'dune-choose-'));
  const path = join(dir, 'image.png');
  const { chat, clients } = setup();
  await tick();
  try {
    await writeFile(path, Buffer.from(tinyPng, 'base64'));
    chat.hostRequest = async (method, params) => {
      assert.equal(method, 'winc/chooseFile'); assert.equal(params.multiple, true); return { paths: [path] };
    };
    await chat.chooseAttachments();
    assert.equal(chat.images.length, 1);
    chat.removeImage(chat.images[0].token);
    assert.equal(chat.images.length, 0);
    assert.ok(!chat.draft.includes('[#image'));
    await chat.send('Just text');
    assert.equal(clients[0].requests.at(-1).params.prompt, 'Just text');
  } finally { chat.resetConnection(); await rm(dir, { recursive: true, force: true }); }
});

test('model and effort options, usage events, thinking, tool details and native diff', async () => {
  const { chat, clients, pages } = setup();
  await tick();
  const ws = clients[0];
  const rpc = ws.rpc.bind(ws);
  ws.rpc = async (method, params) => {
    if (method === 'config/setOption') {
      ws.requests.push({ method, params });
      return { sessionConfig: { ...chat.sessionConfig, modelId: params.value } };
    }
    return rpc(method, params);
  };
  await chat.newSession();
  chat.sessionConfig = { modelId: 'm1', modelConfigId: 'model', availableModels: [{value:'m1',name:'Model 1'},{value:'m2',name:'Model 2'}], effortId: 'low', effortConfigId: 'effort', availableEfforts: [{value:'low',name:'Low'},{value:'high',name:'High'}] };
  await chat.setOption('model', 'm2');
  assert.equal(ws.requests.at(-1).params.configId, 'model');
  assert.equal(chat.sessionConfig.modelId, 'm2');
  await chat.setOption('effort', 'high');
  assert.equal(ws.requests.at(-1).params.configId, 'effort');
  ws.emit('acp/usageUpdate', { sessionId: 'new', usage: { usedTokens: 2000, contextWindow: 4000, inputTokens: 150, outputTokens: 15, cacheReadTokens: 100 } });
  ws.emit('acp/agentThoughtChunk', { sessionId: 'new', text: 'Inspecting files.' });
  ws.emit('acp/toolCall', { sessionId: 'new', toolCallId: 't1', title: 'Edit file', status: 'in_progress', rawInput: { path: '/project/short.rs' }, diff: { path: '/project/short.rs', oldText: 'old', newText: 'new' } });
  ws.emit('acp/toolCall', { sessionId: 'new', toolCallId: 't1', status: 'completed', rawOutput: 'done' });
  ws.emit('acp/turnFinished', { sessionId: 'new', stopReason: 'end_turn' });
  assert.equal(chat.turns.at(-1).toolCalls[0].title, 'Edit file');
  assert.equal(chat.turns.at(-1).toolCalls[0].rawOutput, 'done');
  const flatten = nodes => nodes.flatMap(n => [n, ...flatten(n.children || [])]);
  const find = label => flatten(chat.nodes()).find(n => n.type === 'button' && n.text.includes(label));
  let node = find('Thinking'); assert.ok(node); chat.actions.get(node.id)();
  assert.ok(flatten(chat.nodes()).some(n => n.type === 'markdown' && n.source === 'Inspecting files.'));
  node = find('Used 1 tool'); chat.actions.get(node.id)();
  node = find('Edit file'); chat.actions.get(node.id)();
  let diff;
  chat.hostRequest = async (method, params) => { diff = { method, params }; return {}; };
  node = find('Open native diff'); chat.actions.get(node.id)(); await tick();
  assert.equal(diff.method, 'winc/showDiff'); assert.equal(diff.params.left.text, 'old'); assert.equal(diff.params.right.text, 'new');
  assert.ok(JSON.stringify(pages.at(-1)).includes('Context 50%'));
  chat.resetConnection();
});
test('explicit queue submits next prompt only after previous turn completes', async () => {
  const { chat, clients } = setup(); await tick();
  await chat.send('first');
  await chat.send('second');
  assert.equal(chat.queue.length, 1);
  assert.equal(clients[0].requests.filter(r => r.method === 'prompt/send').length, 1);
  clients[0].emit('acp/turnFinished', { sessionId: 'new', stopReason: 'end_turn' });
  await new Promise(r => setTimeout(r, 200));
  assert.equal(chat.queue.length, 0);
  assert.equal(clients[0].requests.filter(r => r.method === 'prompt/send').length, 2);
  assert.equal(clients[0].requests.at(-1).params.displayPrompt, 'second');
  chat.resetConnection();
});
test('queued and sibling-view images never borrow the current draft thumbnail', async () => {
  const { chat, clients } = setup();
  const sibling = setup();
  await tick();
  await chat.send('first');
  await sibling.chat.newSession();
  // A different valid one-pixel PNG with a different byte payload.
  const imageB = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
  chat.handle('winc/paste', { page: 'chat', tab: 12, id: `prompt-${chat.inputVersion}`, mime: 'image/png', data: tinyPng });
  assert.equal(chat.images[0].token, '[#image1]');
  await chat.send();
  assert.equal(chat.queue.length, 1);
  chat.handle('winc/paste', { page: 'chat', tab: 12, id: `prompt-${chat.inputVersion}`, mime: 'image/png', data: imageB });
  sibling.chat.handle('winc/paste', { page: 'chat', tab: 12, id: `prompt-${sibling.chat.inputVersion}`, mime: 'image/png', data: imageB });
  assert.equal(chat.images[0].token, '[#image1]');
  assert.equal(sibling.chat.images[0].token, '[#image1]');
  clients[0].emit('acp/turnFinished', { sessionId: 'new', stopReason: 'end_turn' });
  clearTimeout(chat.queueTimer);
  await chat.sendQueued();
  const request = clients[0].requests.at(-1);
  assert.equal(request.params.prompt[1].data, tinyPng);
  assert.equal(chat.queue.length, 0);
  sibling.clients[0].emit('daemon/userTurnAppended', { sessionId: 'new', prompt: '[#image1]' });
  for (const view of [chat, sibling.chat]) {
    assert.equal(view.turns.at(-1).imagesPending, true);
    assert.equal(view.turns.at(-1).images, undefined);
    assert.equal(view.images[0].data, imageB);
  }
  const sessions = [{ id: 'new', turns: [{ id: 'u', role: 'user', text: '[#image1]', images: [
    { token: '[#image1]', dataUrl: 'data:image/png;base64,' + tinyPng }
  ] }] }];
  clients[0].emit('daemon/sessionsUpdated', { sessions });
  sibling.clients[0].emit('daemon/sessionsUpdated', { sessions });
  for (const view of [chat, sibling.chat]) {
    assert.equal(view.turns.at(-1).images[0].dataUrl, 'data:image/png;base64,' + tinyPng);
    assert.equal(view.images[0].data, imageB);
    view.resetConnection();
  }
});
test('rejected queued send preserves the queue and pauses automatic dispatch', async () => {
  const { chat, clients } = setup(); await tick();
  await chat.send('first'); await chat.send('second');
  const ws = clients[0], prior = ws.rpc.bind(ws);
  ws.rpc = (method, params) => method === 'prompt/send' ? Promise.resolve({ ok: false }) : prior(method, params);
  ws.emit('acp/turnFinished', { sessionId:'new', stopReason:'end_turn' });
  clearTimeout(chat.queueTimer);
  await chat.sendQueued();
  assert.equal(chat.queue.length, 1);
  assert.equal(chat.queuePaused, true);
  assert.match(chat.error, /did not accept/);
  chat.resetConnection();
});
test('approval list is project-scoped and requires an explicit confirmation', async () => {
  const { chat, clients } = setup(); await tick();
  const ws = clients[0], old = ws.rpc.bind(ws);
  const local = { id:'local', kind:'project_session_dispatch', status:'pending', title:'Review work', payload:{ workspaceCwd:'/project', prompt:'Inspect project' } };
  ws.rpc = async (method, params) => {
    if (method === 'personalAgent/get') return { approvals: [local, {...local, id:'elsewhere', payload:{ workspaceCwd:'/other' }}, {...local, id:'unrelated', kind:'reply_draft'}] };
    if (method === 'personalAgent/approvals/decide') { ws.requests.push({ method, params }); return { approval:{...local,status:'dispatched'} }; }
    return old(method, params);
  };
  await chat.refreshApprovals();
  assert.deepEqual(chat.approvals.map(a=>a.id), ['local']);
  chat.hostRequest = async () => ({index:0});
  await chat.decideApproval(local, 'approve');
  assert.ok(!ws.requests.some(r=>r.method==='personalAgent/approvals/decide'));
  chat.hostRequest = async () => ({index:1});
  await chat.decideApproval(local, 'approve');
  assert.deepEqual(ws.requests.at(-1).params,{id:'local',decision:'approve',force:false});
  chat.resetConnection();
});
test('slash skill reference, selected-source review and history references use existing prompt protocol', async () => {
  const { chat, clients } = setup(); await tick();
  chat.agent = 'agy';
  chat.slashCommands = [{name:'review',kind:'skill',filePath:'/project/skills/review.md'}];
  chat.hostRequest = async (method) => {
    if (method === 'winc/getEditor') return {path:'/project/main.rs',text:'line one\nline two',selections:[{start:{line:2,column:1},end:{line:2,column:4}}]};
    return {value:'Please review this code'};
  };
  await chat.addReview();
  chat.historyRefs = [{sessionId:'some',agentId:'pi',title:'Prior chat'}];
  chat.draft = '/review';
  await chat.send();
  const args = clients[0].requests.at(-1).params;
  assert.deepEqual(args.skillRefs,[{name:'review',filePath:'/project/skills/review.md'}]);
  assert.equal(args.historyRefs[0].sessionId,'some');
  assert.match(args.prompt,/line two/);
  assert.match(args.prompt,/Referenced skills/);
  chat.resetConnection();
});

test('conversation-first layout keeps only one header and a fixed compact composer', async () => {
  const { chat, clients } = setup(); await tick(); await chat.newSession();
  chat.sessionConfig = { modelId:'example', availableModels:[{value:'example',name:'Example Model'}], effortId:'medium', availableEfforts:[{value:'medium',name:'Medium'}] };
  const ws = clients[0];
  ws.emit('daemon/userTurnAppended', { sessionId:'new', prompt:'Explain this project' });
  ws.emit('acp/agentMessageChunk', { sessionId:'new', text:'Here is the summary.' });
  const nodes = chat.nodes();
  const transcript = nodes.find(n => n.id === 'transcript');
  const composer = nodes.find(n => n.id === 'attachment-drop');
  const flat = items => items.flatMap(n => [n, ...flat(n.children ?? [])]);
  assert.equal(nodes.indexOf(transcript), 1);
  assert.ok(transcript.grow && transcript.anchor === 'end');
  assert.equal(transcript.gap,16);
  assert.equal(nodes.at(-1), composer);
  assert.ok(flat(transcript.children).some(n => n.type === 'markdown' && n.role === 'reading' && n.source === 'Here is the summary.'));
  assert.ok(transcript.children.some(n => n.style === 'card'));
  const input = composer.children.find(n => n.type === 'input');
  assert.ok(input.multiline && input.images && input.files && input.submit === 'enter');
  const toolbar = composer.children.find(n => n.direction === 'row');
  assert.deepEqual(toolbar.children.map(n => n.id), ['attach','model-menu','stop','send']);
  assert.equal(toolbar.children.at(-1).tooltip, 'Queue prompt');
  assert.ok(toolbar.children[1].fill && toolbar.children[1].quiet);
  assert.match(toolbar.children[1].text,/Medium/);
  assert.ok(nodes[0].children[0].fill && nodes[0].children[0].quiet);
  assert.ok(transcript.children.every(n=>n.type !== 'box' || n.children[0].role === 'metadata'));
  const globalControls = flat(nodes.filter(n => n !== transcript));
  for (const id of ['retry','quota','keepalive','sync','delete-session','review','history-ref','approvals']) assert.ok(!globalControls.some(n => n.id === id), id + ' should not consume permanent layout');
  assert.equal(globalControls.filter(n => n.type === 'select').length, 0);
  chat.resetConnection();
});

test('compact model picker and overflow menu reach the existing protocol actions', async () => {
  const { chat, clients } = setup(); await tick(); await chat.newSession();
  const ws = clients[0], rpc = ws.rpc.bind(ws);
  chat.sessionConfig = { modelId:'m1', modelConfigId:'model', availableModels:[{value:'m1',name:'Model 1'},{value:'m2',name:'Model 2'}], effortId:'low', effortConfigId:'effort', availableEfforts:[{value:'low',name:'Low'},{value:'high',name:'High'}] };
  ws.rpc = async (method, params) => {
    if (method === 'config/setOption') { ws.requests.push({ method, params }); return { sessionConfig: { ...chat.sessionConfig, [params.configId === 'model' ? 'modelId' : 'effortId']: params.value } }; }
    return rpc(method, params);
  };
  let opened;
  chat.openEditor = args => { opened = args; };
  let pick = 'Model 2', menu;
  chat.hostRequest = async (method, params) => {
    assert.equal(method, 'winc/showPick'); menu = params;
    return { index: params.items.findIndex(i => i.label === pick) };
  };
  await chat.pickModel();
  assert.equal(ws.requests.at(-1).params.value, 'm2');
  pick = 'High'; await chat.pickModel();
  assert.equal(ws.requests.at(-1).params.configId,'effort');
  assert.equal(ws.requests.at(-1).params.value,'high');
  pick = 'Open in editor tab'; await chat.pickMore();
  assert.deepEqual(opened, { agent:'pi', sessionId:'new' });
  for (const label of ['Commands and skills','Review selected editor code','Reference another session','Usage, quota and keep-alive','Project approvals','Delete current session…']) assert.ok(menu.items.some(i => i.label === label), label);
  chat.busy = true;
  pick = 'No choice'; await chat.pickMore();
  assert.ok(!menu.items.some(i => i.label === 'Delete current session…'));
  chat.resetConnection();
});

test('native review center captures line snapshots, edits, reveals, removes and sends comments alone', async () => {
  const { chat, clients, pages } = setup(); await tick();
  const calls = [];
  chat.hostRequest = async (method, params) => { calls.push({method, params}); return null; };
  const event = { page:'chat', tab:12, document:7, revision:3, sideRevision:0, side:'editor', line:2, path:'/project/src/main.rs', codeSnippet:'    greet();' };
  chat.handle('winc/reviewLine', event);
  assert.equal(chat.reviewDraft, null, 'gutter events are ignored outside Review Center');
  chat.handle('winc/click', {page:'chat',tab:12,id:'review-center'});
  chat.handle('winc/reviewLine', event);
  assert.equal(chat.reviewDraft.startLine, 2);
  assert.equal(chat.reviewDraft.codeSnippet, '    greet();');
  const draftId = chat.reviewDraft.id;
  chat.handle('winc/input', {page:'chat',tab:12,id:'review-draft:'+draftId,value:'Keep this function pure.'});
  chat.handle('winc/reviewLine', {...event, line:3});
  assert.equal(chat.reviewDraft.id, draftId, 'a second click cannot discard unsaved input');
  chat.handle('winc/click', {page:'chat',tab:12,id:'review-save'});
  assert.equal(chat.reviewComments.length,1);
  assert.equal(chat.reviewComments[0].comment,'Keep this function pure.');
  assert.deepEqual(pages.filter(x=>x.method==='winc/render').at(-1).params.reviewMarks,[chat.reviewComments[0].anchor]);
  chat.handle('winc/click',{page:'chat',tab:12,id:'review-edit:'+draftId});
  chat.handle('winc/input',{page:'chat',tab:12,id:'review-draft:'+draftId,value:'Keep the public API unchanged.'});
  chat.handle('winc/click',{page:'chat',tab:12,id:'review-save'});
  chat.handle('winc/click',{page:'chat',tab:12,id:'review-jump:'+draftId});
  assert.deepEqual(calls.at(-1), {method:'winc/revealReviewLine',params:{document:7, revision:3, sideRevision:0, side:'editor', line:2}});
  chat.handle('winc/reviewLine',{...event,line:4,codeSnippet:'    return true;'});
  chat.handle('winc/input',{page:'chat',tab:12,id:'review-draft:'+chat.reviewDraft.id,value:'Remove this note before sending.'});
  chat.saveReview();
  chat.handle('winc/click',{page:'chat',tab:12,id:'review-remove:'+chat.reviewComments[1].id});
  assert.equal(chat.reviewComments.length,1);
  const ws = clients[0];
  const rpc = ws.rpc.bind(ws);
  ws.rpc = async (method, params) => method==='prompt/send' ? {ok:false} : rpc(method,params);
  await chat.send();
  assert.equal(chat.reviewComments.length,1,'failed send preserves the comments');
  ws.rpc = rpc;
  await chat.send();
  const send = ws.requests.at(-1).params;
  assert.match(send.prompt,/\/project\/src\/main.rs:2/);
  assert.match(send.prompt,/Keep the public API unchanged/);
  assert.match(send.prompt,/greet\(\)/);
  assert.match(send.prompt,/Please address these review comments/);
  assert.equal(chat.reviewComments.length,0);
  assert.equal(chat.reviewOpen,false);
  chat.resetConnection();
});

test('review on both sides of an Agent diff has independent snapshots and correct project path', async () => {
  const {chat, pages} = setup(); await tick();
  chat.hostRequest = async method => method==='winc/showDiff' ? {tab:99} : {};
  await chat.showDiff({toolCallId:'edit',diff:{path:'src/main.rs',oldText:'old()',newText:'new()'}});
  chat.openReview();
  const base = {page:'chat',tab:12,document:99,revision:1,sideRevision:0,line:1,path:null};
  for (const [side, codeSnippet] of [['before','old()'],['after','new()']]) {
    chat.handle('winc/reviewLine',{...base,side,codeSnippet});
    chat.reviewDraft.comment = side === 'before' ? 'Retain the old behavior.' : 'Add a regression test.';
    chat.saveReview();
  }
  assert.equal(chat.reviewComments.length,2);
  assert.equal(chat.reviewComments[0].path,'/project/src/main.rs');
  assert.notEqual(chat.reviewComments[0].id,chat.reviewComments[1].id);
  const p = chat.preparePrompt('Review this', []).prompt;
  assert.match(p,/before \/ original line/);
  assert.match(p,/after \/ modified line/);
  assert.match(p,/old\(\)/); assert.match(p,/new\(\)/);
  chat.handle('winc/reviewLine',{...base,path:'/other/private.rs',side:'editor',codeSnippet:'secret'});
  assert.equal(chat.reviewDraft,null);
  chat.handle('winc/workspaceChanged',{path:'/other',remote:null});
  assert.equal(chat.reviewComments.length,0);
  assert.equal(chat.reviewDiffs.size,0);
  assert.equal(pages.filter(x=>x.method==='winc/render').at(-1).params.reviewLines,false);
  await tick(); chat.resetConnection();
});

test('review draft cannot be accidentally queued, saved notes queue without extra text', async () => {
  const { chat } = setup(); await tick(); await chat.newSession();
  chat.busy = true;
  chat.openReview();
  chat.lineReview({document:5,revision:1,sideRevision:0,side:'editor',line:1,path:'/project/a.ts',codeSnippet:'const x = 1;'});
  chat.reviewDraft.comment = 'Check the boundary.';
  await chat.send();
  assert.equal(chat.queue.length, 0);
  assert.ok(chat.reviewDraft);
  chat.saveReview();
  await chat.send();
  assert.equal(chat.queue.length,1);
  assert.match(chat.queue[0].payload.displayPrompt,/Check the boundary/);
  assert.equal(chat.reviewComments.length,0);
  assert.equal(chat.reviewOpen,false);
  chat.resetConnection();
});
