import { sharedEventStreamHub } from '../../src/hooks/eventStreamHub';

const LEASE_STORAGE_KEY = 'flowbench_sse_leader_lease_v1';

export function resetEventStreamHub(): void {
  sharedEventStreamHub.dispose();
  try {
    window.localStorage.removeItem(LEASE_STORAGE_KEY);
  } catch {
    // ignore storage errors in restricted environments
  }
}
