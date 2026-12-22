// Single worker, two tenants. Only the first tenant has a borrowing policy.
export class Admission {
  #policy;
  #first = new Set();
  #active = 0;

  #recover;
  #recoveryLimit;
  #window = null;

  constructor(policy, { recover = false, recoveryLimit = 0 } = {}) {
    if (![0, 4, 5, 'elastic'].includes(recoveryLimit)) throw Error('unknown recovery limit');
    this.#recoveryLimit = recoveryLimit;
    this.#recover = recover || recoveryLimit !== 0;
    if (!['shared', 'fixed', 'dynamic'].includes(policy)) throw Error('unknown policy');
    this.#policy = policy;
  }

  get active() { return this.#active; }

  #slow(now) {
    const oldest = this.#first.values().next().value;
    return this.#policy === 'dynamic' && oldest !== undefined && now - oldest.start >= 20;
  }

  // Only new waiters for the dynamically capped tenant have a shorter
  // cutoff under pressure. Never extend a request's original deadline.
  waitUntil(tenant, start, until) {
    return tenant === 0 && !this.#window && this.#slow(start) ? Math.min(until, start + 5) : until;
  }

  acquire(tenant, now, waiting) {
    if (this.#active >= 8) return null;
    if (tenant === 0 && this.#first.size >= 4) {
      if (this.#policy === 'fixed') return null;
      if (this.#window && this.#recoveryLimit) {
        if (this.#recoveryLimit === 'elastic') {
          if (this.#first.size >= 5) return null;
          const peers = this.#active - this.#first.size;
          if (peers >= 3 || waiting?.hasPeerDemand(now, 3 - peers)) return null;
        } else if (this.#first.size >= this.#recoveryLimit) return null;
      } else if (this.#slow(now)) return null;
    }
    // Unique even when multiple grants share a timestamp.
    const grant = { start: now };
    if (tenant === 0) this.#first.add(grant);
    this.#active++;
    let released = false;
    const window = this.#window;
    return outcome => {
      if (released) throw Error('double release');
      released = true;
      if (tenant === 0) this.#first.delete(grant);
      this.#active--;
      if (this.#recover && tenant === 0) {
        // Only a success admitted after the latest timeout ends recovery.
        if (outcome === 'deadline') this.#window = {};
        else if (outcome === 'delivered' && window === this.#window) this.#window = null;
      }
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

  // Include live waiters behind a borrower, even before their turn in FIFO.
  hasPeerDemand(now, needed) {
    if (this.#counts[1] < needed) return false;
    for (const job of this.#jobs) {
      if (job.tenant !== 1 || now >= job.until || now >= job.waitUntil) continue;
      if (--needed === 0) return true;
    }
    return false;
  }

  drain(slots, now, dispatch) {
    for (let i = 0; i < this.#jobs.length;) {
      const job = this.#jobs[i];
      const expired = now >= job.until || now >= job.waitUntil;
      const release = expired ? null : slots.acquire(job.tenant, now, this);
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
