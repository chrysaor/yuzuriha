// Private Node comparison for the reviewed two-tenant fixture only.
import { once } from 'node:events';
import { request } from 'node:http';
import { Worker } from 'node:worker_threads';
import { gunzipSync } from 'node:zlib';

const max = 256;
const principals = ['alpha', 'beta'];

// Accept compact fixture JSON with optional outer whitespace. A round trip
// rejects duplicate keys that JSON.parse would otherwise silently discard.
function object(raw, fields) {
  if (typeof raw !== 'string' || Buffer.byteLength(raw) > max) return;
  try {
    const value = JSON.parse(raw);
    if (value && typeof value === 'object' && !Array.isArray(value) &&
        Object.keys(value).length === fields && JSON.stringify(value) === raw.trim()) return value;
  } catch { /* Malformed input is never included in diagnostics. */ }
}

function permitted(tenant, id) {
  return Number.isInteger(tenant) && tenant >= 0 && tenant < principals.length &&
    (id === 'shared' || id === principals[tenant]);
}

export function authorize(principal, raw) {
  const tenant = principals.indexOf(principal);
  const query = object(raw, 2);
  if (query?.tool === 'lookup' && permitted(tenant, query.id))
    return { tenant, id: query.id };
}

export function validate(tenant, id, raw) {
  if (!permitted(tenant, id)) return;
  const reply = object(raw, 3);
  if (reply?.owner === tenant && reply.id === id && Number.isInteger(reply.value) &&
      reply.value >= -2147483648 && reply.value <= 2147483647) return reply.value;
}

async function lookup(port, tenant, id, signal) {
  const req = request({
    host: '127.0.0.1', port, path: '/lookup', method: 'POST', agent: false, signal,
    headers: { authorization: 'Bearer synthetic-' + principals[tenant] + '-key' },
  });
  // Abort can emit a request error even after the response has started.
  req.on('error', () => {});
  try {
    const response = once(req, 'response', { signal });
    req.end(id);
    const [res] = await response;
    const encoding = res.headers['content-encoding'];
    if (res.statusCode !== 200 || (encoding !== undefined && encoding !== 'gzip')) return 'failed';
    const chunks = [];
    let size = 0;
    for await (const chunk of res) {
      size += chunk.length;
      if (size > max) return 'failed';
      chunks.push(chunk);
    }
    const wire = Buffer.concat(chunks);
    const body = encoding ? gunzipSync(wire, { maxOutputLength: max }) : wire;
    return validate(tenant, id, new TextDecoder('utf-8', { fatal: true }).decode(body)) ?? 'failed';
  } finally {
    req.destroy();
  }
}

export async function invoke(routes, principal, raw, cancellation, substitute = false) {
  const grant = authorize(principal, raw);
  if (!grant) return 'denied';
  const { tenant, id } = grant;
  const route = routes[tenant];
  const deadline = AbortSignal.timeout(1000);
  const failure = new AbortController();
  const signals = [deadline, failure.signal];
  if (cancellation) signals.push(cancellation);
  const signal = AbortSignal.any(signals);
  const worker = new Worker(new URL('./node-worker.mjs', import.meta.url), {
    workerData: { id, substitute }, env: {}, execArgv: [],
  });
  // A worker can fail while the host is awaiting HTTP rather than a message.
  worker.once('error', () => failure.abort());
  let admitted = false;
  try {
    const [call] = await once(worker, 'message', { signal });
    let reply;
    if (call?.lookup !== id) reply = 'denied';
    else if (route.busy) reply = 'overloaded';
    else {
      signal.throwIfAborted();
      route.busy = admitted = true;
      reply = await lookup(route.port, tenant, id, signal).catch(() => 'failed');
    }
    signal.throwIfAborted();
    const output = once(worker, 'message', { signal });
    worker.postMessage(reply);
    const [message] = await output;
    return message?.result === reply ? reply : 'failed';
  } catch {
    if (!signal.aborted || signal.reason === failure.signal.reason) return 'failed';
    return signal.reason === deadline.reason ? 'deadline' : 'cancelled';
  } finally {
    if (admitted) route.busy = false;
    await worker.terminate();
  }
}
