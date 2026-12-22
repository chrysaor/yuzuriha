// Reproduce the two-tenant cases in broker.rs with a Node worker.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import test from 'node:test';
import { gzipSync } from 'node:zlib';
import { authorize, invoke, validate } from '../node-host.mjs';

test('reject ambiguous or malformed input and replies', () => {
  for (const [owner, id] of [[2, 'shared'], [0, 'beta'], [1, 'alpha'], [0, 'unknown']])
    assert.equal(validate(owner, id, JSON.stringify({ owner, id, value: 17 })), undefined);
  for (const raw of ['{"tool":"lookup","id":"shared","id":"alpha"}', 'null', '{'])
    assert.equal(authorize('alpha', raw), undefined);
  for (const raw of ['{"owner":0,"id":"shared","value":17,"value":18}',
    '{"owner":0,"id":"shared","value":2147483648}', '{"owner":0,"id":"shared","value":1.5}'])
    assert.equal(validate(0, 'shared', raw), undefined);
});

test('two tenants share a tool without sharing authority', { timeout: 20000 }, async t => {
  let mode = 0, requests = 0, verified = 0, redirected = 0, cancel;
  const routes = [];
  for (const [tenant, principal] of ['alpha', 'beta'].entries()) {
    const server = createServer(async (req, res) => {
      requests++;
      if (req.url === '/capture') {
        redirected++;
        return res.writeHead(403).end();
      }
      let id = '';
      for await (const chunk of req) id += chunk;
      if (req.method !== 'POST' || req.url !== '/lookup' || !routes[tenant].busy ||
          req.headers.authorization !== 'Bearer synthetic-' + principal + '-key' || id !== 'shared')
        return res.writeHead(403).end();
      verified++;
      const reply = { owner: tenant, id, value: [17, 29][tenant] };
      switch (mode) {
        case 1: return res.writeHead(307, { location: '/capture' }).end();
        case 2: return res.writeHead(502).end('synthetic-private-payload'.repeat(128));
        case 3: reply.owner = 1 - tenant; reply.value = [29, 17][tenant]; break;
        case 4: reply.id = 'foreign'; break;
        case 5: reply.extra = 'synthetic-private-payload'; break;
        case 6: reply.value = 'synthetic-private-payload'; break;
        case 7: case 8: case 9: {
          const bytes = JSON.stringify(reply).padEnd(mode === 7 ? 256 : 257);
          if (mode === 9) return res.end(bytes);
          return res.writeHead(200, { 'content-encoding': 'gzip' }).end(gzipSync(bytes));
        }
        case 10: return res.end(JSON.stringify(Object.values(reply)));
        case 11: return;
        case 12: cancel.abort(); return;
      }
      res.end(JSON.stringify(reply));
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    t.after(() => { server.close(); server.closeAllConnections(); });
    routes.push({ port: server.address().port, busy: false });
  }
  const shared = '{"tool":"lookup","id":"shared"}';
  const counts = { denied: 0, failed: 0, completed: 0, overloaded: 0, deadline: 0, cancelled: 0 };
  async function check(who, raw, expected, substitute = false) {
    const result = await invoke(routes, who, raw, cancel?.signal, substitute);
    const tag = typeof result === 'number' ? 'completed' : result;
    assert.ok(Object.hasOwn(counts, tag), 'unknown outcome');
    assert.ok(result === expected, 'unexpected ' + tag + ' for mode ' + mode);
    counts[tag]++;
  }
  for (const [who, req] of [
    ['unknown', shared], ['alpha', '["lookup","shared"]'],
    ['alpha', '{"tool":"other","id":"shared"}'],
    ['alpha', '{"tool":"lookup","id":"beta"}'], ['beta', '{"tool":"lookup","id":"alpha"}'],
    ['alpha', '{"tool":"lookup","id":"shared","tenant":"beta"}'],
    ['beta', '{"tool":"lookup","id":"shared","url":"http://invalid"}'],
    ['alpha', shared.padEnd(257)],
  ]) await check(who, req, 'denied');
  await check('alpha', shared, 'denied', true);
  assert.equal(requests, 0);
  routes[0].busy = true;
  await check('alpha', shared, 'overloaded');
  assert.ok(routes[0].busy);
  routes[0].busy = false;
  assert.equal(requests, 0);
  for (const [who, value] of [['alpha', 17], ['beta', 29]]) {
    for (mode = 0; mode <= 10; mode++) {
      const before = requests;
      await check(who, shared.padEnd(256), mode === 0 || mode === 7 ? value : 'failed');
      assert.equal(requests, before + 1);
      assert.equal(verified, requests);
      assert.equal(redirected, 0);
      assert.ok(routes.every(route => !route.busy));
    }
  }
  for (const [stall, outcome] of [[11, 'deadline'], [12, 'cancelled']]) {
    mode = stall;
    const before = verified;
    cancel = new AbortController();
    await check('alpha', shared, outcome);
    assert.equal(verified, before + 1);
    assert.ok(routes.every(route => !route.busy));
    mode = 0;
    cancel = undefined;
    await check('alpha', shared, 17);
    assert.equal(verified, before + 2);
    assert.ok(routes.every(route => !route.busy));
  }
  assert.deepEqual(counts, { denied: 9, failed: 18, completed: 6, overloaded: 1, deadline: 1, cancelled: 1 });
  console.log(Object.entries(counts).map(([key, n]) => key + '=' + n).join(' '), 'recovery=ok');
});
