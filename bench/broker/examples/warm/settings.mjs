// Private loopback peer for the Rust verified_transport test.
import assert from 'node:assert/strict'
import { createPrivateKey, X509Certificate } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { createSecureServer } from 'node:http2'

const server = createSecureServer({
  key: createPrivateKey({ key: readFileSync('key.der'), format: 'der', type: 'pkcs8' })
    .export({ format: 'pem', type: 'pkcs8' }),
  cert: new X509Certificate(readFileSync('server.der')).toString(),
  minVersion: 'TLSv1.3',
  settings: { maxConcurrentStreams: 2 },
})
let sessions = 0
let held
let raised = false
const seen = new Set()
server.on('session', () => { sessions++ })
server.on('stream', (stream, headers) => {
  assert.equal(headers.authorization, 'Bearer fixture-0')
  const id = Number(headers[':path'].split('/')[1])
  assert(!seen.has(id), 'unexpected replay')
  seen.add(id)
  const session = stream.session
  if (id === 0) {
    session.settings({ maxConcurrentStreams: 1 }, err => {
      assert.ifError(err)
      stream.end('lowered')
    })
  } else if (id === 1 || id === 2) {
    assert.equal(sessions, 1)
    if (!held) {
      held = stream
      // Keep this stream open across a round trip at limit one.
      session.ping(err => {
        assert.ifError(err)
        session.settings({ maxConcurrentStreams: 2 }, err => {
          assert.ifError(err)
          raised = true
        })
      })
    } else {
      assert(raised, 'second stream arrived before SETTINGS acknowledgement')
      held.end('pair')
      stream.end('pair')
    }
  } else if (id === 4) {
    assert.equal(sessions, 1)
    session.destroy()
  } else {
    assert.equal(id, 5)
    assert.equal(sessions, 2)
    assert.equal(seen.size, 5)
    stream.end('recovered')
    server.close()
  }
})
server.listen(0, '127.0.0.1', () => console.log(server.address().port))
setTimeout(() => process.exit(1), 10000).unref()
