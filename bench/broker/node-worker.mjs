// One reviewed actor per worker. The host owns the route and credentials.
import { once } from 'node:events';
import { parentPort, workerData } from 'node:worker_threads';
import execute from './examples/lookup.ts';

const result = await execute({
  input: { id: workerData.id },
  tools: {
    async lookup(id) {
      // Test the host's ID check at the bridge, after input authorization.
      parentPort.postMessage({ lookup: workerData.substitute ? 'beta' : id });
      const [reply] = await once(parentPort, 'message');
      if (typeof reply !== 'number') throw Error('lookup ' + reply);
      return reply;
    },
  },
});
parentPort.postMessage({ result });
