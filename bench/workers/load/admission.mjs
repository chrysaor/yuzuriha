// Single worker, two tenants. Only the first tenant has a borrowing policy.
export class Admission {
  #policy;
  #first = new Set();
  #active = 0;

  constructor(policy) {
    if (!['shared', 'fixed', 'dynamic'].includes(policy)) throw Error('unknown policy');
    this.#policy = policy;
  }

  get active() { return this.#active; }

  acquire(tenant, now) {
    if (this.#active >= 8) return null;
    if (tenant === 0 && this.#first.size >= 4) {
      const oldest = this.#first.values().next().value;
      if (this.#policy === 'fixed' || (this.#policy === 'dynamic' && now - oldest.start >= 20))
        return null;
    }
    // Unique even when multiple grants share a timestamp.
    const grant = { start: now };
    if (tenant === 0) this.#first.add(grant);
    this.#active++;
    let released = false;
    return () => {
      if (released) throw Error('double release');
      released = true;
      if (tenant === 0) this.#first.delete(grant);
      this.#active--;
    };
  }
}

// Bounded FIFO among eligible jobs. The caller drives this on arrivals,
// releases and expiry. A blocked tenant cannot block the other tenant.
export class Waiting {
  #jobs = [];
  #counts = [0, 0];

  get length() { return this.#jobs.length; }

  add(job) {
    if (this.#counts[job.tenant] >= 24) return false;
    this.#counts[job.tenant]++;
    this.#jobs.push(job);
    return true;
  }

  drain(slots, now, dispatch) {
    for (let i = 0; i < this.#jobs.length;) {
      const job = this.#jobs[i];
      const expired = now >= job.until || now >= job.waitUntil;
      const release = expired ? null : slots.acquire(job.tenant, now);
      if (!expired && !release) {
        i++;
        continue;
      }
      this.#jobs.splice(i, 1);
      this.#counts[job.tenant]--;
      dispatch(job, release, now);
    }
  }
}
