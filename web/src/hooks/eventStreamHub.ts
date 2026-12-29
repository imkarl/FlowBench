import { getStoredAuthToken } from '../api';
import type { FlowBenchEvent } from '../types';

export const SSE_EVENT_TYPES = [
  'work_item_updated',
  'work_item_deleted',
  'stage_run_updated',
  'checkpoint_created',
  'blocker_raised',
  'decision_submitted',
  'stream_log',
  'scheduler_state_changed',
  'repo_polled',
  'server_restarting',
  'notification_created',
  'notifications_updated',
  'settings_updated',
  'import_session_updated',
  'agent_cooldowns_updated',
] as const;

const CHANNEL_NAME = 'flowbench_sse_v1';
const LOCK_NAME = 'flowbench_sse_leader_v1';
const LEASE_STORAGE_KEY = 'flowbench_sse_leader_lease_v1';
const LEASE_TTL_MS = 10_000;
const LEASE_RENEW_INTERVAL_MS = 3_000;

interface LeaderLease {
  tabId: string;
  expiresAt: number;
}

type ChannelMessage =
  | { type: 'event'; senderId: string; event: FlowBenchEvent }
  | { type: 'status'; senderId: string; connected: boolean }
  | { type: 'hello'; senderId: string }
  | { type: 'leader_bye'; senderId: string };

export interface EventStreamSubscriber {
  onEvent: (ev: FlowBenchEvent) => void;
  onConnectionChange: (connected: boolean) => void;
}

function generateTabId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `tab-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function readLease(): LeaderLease | null {
  try {
    const raw = window.localStorage.getItem(LEASE_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<LeaderLease>;
    if (typeof parsed.tabId === 'string' && typeof parsed.expiresAt === 'number') {
      return { tabId: parsed.tabId, expiresAt: parsed.expiresAt };
    }
    return null;
  } catch {
    return null;
  }
}

function writeLease(lease: LeaderLease): boolean {
  try {
    window.localStorage.setItem(LEASE_STORAGE_KEY, JSON.stringify(lease));
    return true;
  } catch {
    return false;
  }
}

function clearLeaseIfOwned(tabId: string): void {
  try {
    const existing = readLease();
    if (existing && existing.tabId === tabId) {
      window.localStorage.removeItem(LEASE_STORAGE_KEY);
    }
  } catch {
    // ignore storage errors
  }
}

/**
 * Process-wide (in-tab + cross-tab) SSE manager.
 *
 * Plaintext HTTP/1.1 (`http://127.0.0.1:1024`) only allows 6 concurrent TCP sockets per origin
 * in browsers. Keeping 1 SSE connection per tab (or 2 on WorkItemDetailPage) rapidly exhausts
 * the pool and stalls normal API calls (`DELETE`, `POST`, `GET`).
 *
 * This hub guarantees:
 * - At most **1** `EventSource('/api/v1/events/stream')` per tab (shared by Layout & Detail pages).
 * - At most **1** `EventSource` across **all open FlowBench tabs** via `BroadcastChannel` +
 *   Web Locks API (`navigator.locks`, with a synchronous `localStorage` lease fallback when
 *   `navigator.locks` is unavailable, e.g. LAN plain HTTP or jsdom tests).
 */
class SharedEventStreamHub {
  private readonly tabId = generateTabId();
  private readonly subscribers = new Set<EventStreamSubscriber>();
  private started = false;
  private isLeader = false;
  private connected = false;
  private eventSource: EventSource | null = null;
  private channel: BroadcastChannel | null = null;
  private lockAbort: AbortController | null = null;
  private releaseLock: (() => void) | null = null;
  private leaseTimer: ReturnType<typeof setInterval> | null = null;
  private unloadHandler: (() => void) | null = null;

  subscribe(sub: EventStreamSubscriber): () => void {
    this.subscribers.add(sub);
    sub.onConnectionChange(this.connected);
    if (this.subscribers.size === 1) {
      this.start();
    }

    return () => {
      this.subscribers.delete(sub);
      if (this.subscribers.size === 0) {
        this.stop();
      }
    };
  }

  /** Releases all active subscriptions and underlying browser resources. */
  dispose(): void {
    this.subscribers.clear();
    this.stop();
  }

  private start(): void {
    if (this.started || typeof EventSource === 'undefined') {
      return;
    }
    this.started = true;

    const hasBroadcast = typeof BroadcastChannel !== 'undefined';
    const hasWebLocks =
      typeof navigator !== 'undefined' &&
      Boolean(navigator.locks && typeof navigator.locks.request === 'function');

    if (typeof window !== 'undefined') {
      this.unloadHandler = () => {
        this.stop();
      };
      window.addEventListener('beforeunload', this.unloadHandler);
      window.addEventListener('pagehide', this.unloadHandler);
    }

    if (!hasBroadcast) {
      this.becomeLeader();
      return;
    }

    try {
      const bc = new BroadcastChannel(CHANNEL_NAME);
      bc.onmessage = (msg: MessageEvent<ChannelMessage>) => {
        this.handleChannelMessage(msg.data);
      };
      this.channel = bc;
    } catch {
      this.becomeLeader();
      return;
    }

    this.postChannelMessage({ type: 'hello', senderId: this.tabId });

    if (hasWebLocks) {
      this.requestWebLockLeadership();
    } else {
      this.startLeaseElection();
    }
  }

  private stop(): void {
    const wasLeader = this.isLeader;
    this.started = false;
    this.isLeader = false;

    if (this.leaseTimer !== null) {
      clearInterval(this.leaseTimer);
      this.leaseTimer = null;
    }

    if (this.lockAbort) {
      this.lockAbort.abort();
      this.lockAbort = null;
    }

    if (this.releaseLock) {
      const release = this.releaseLock;
      this.releaseLock = null;
      release();
    }

    if (this.eventSource) {
      this.eventSource.close();
      this.eventSource = null;
    }

    if (wasLeader) {
      clearLeaseIfOwned(this.tabId);
      this.postChannelMessage({ type: 'leader_bye', senderId: this.tabId });
    }

    if (this.channel) {
      this.channel.close();
      this.channel = null;
    }

    if (typeof window !== 'undefined' && this.unloadHandler) {
      window.removeEventListener('beforeunload', this.unloadHandler);
      window.removeEventListener('pagehide', this.unloadHandler);
      this.unloadHandler = null;
    }

    this.setConnected(false);
  }

  private requestWebLockLeadership(): void {
    const controller = new AbortController();
    this.lockAbort = controller;

    void navigator.locks
      .request(
        LOCK_NAME,
        { signal: controller.signal },
        () =>
          new Promise<void>((resolve) => {
            if (!this.started) {
              resolve();
              return;
            }
            this.releaseLock = resolve;
            this.becomeLeader();
          }),
      )
      .catch(() => {
        // Expected AbortError if this tab unsubscribes before acquiring leadership.
      });
  }

  private startLeaseElection(): void {
    if (this.tryClaimLease()) {
      this.becomeLeader();
    }

    this.leaseTimer = setInterval(() => {
      if (!this.started) return;
      if (this.isLeader) {
        const current = readLease();
        if (current && current.tabId !== this.tabId && current.expiresAt > Date.now()) {
          // Another tab won a simultaneous startup race; yield leadership cleanly.
          this.isLeader = false;
          if (this.eventSource) {
            this.eventSource.close();
            this.eventSource = null;
          }
          return;
        }
        writeLease({ tabId: this.tabId, expiresAt: Date.now() + LEASE_TTL_MS });
      } else if (this.tryClaimLease()) {
        this.becomeLeader();
      }
    }, LEASE_RENEW_INTERVAL_MS);
  }

  private tryClaimLease(): boolean {
    const now = Date.now();
    const existing = readLease();
    if (!existing || existing.expiresAt <= now || existing.tabId === this.tabId) {
      writeLease({ tabId: this.tabId, expiresAt: now + LEASE_TTL_MS });
      return true;
    }
    return false;
  }

  private becomeLeader(): void {
    if (!this.started || this.isLeader) {
      return;
    }
    this.isLeader = true;
    this.openEventSource();
  }

  private openEventSource(): void {
    if (this.eventSource || typeof EventSource === 'undefined') {
      return;
    }

    const params = new URLSearchParams();
    const token = getStoredAuthToken();
    if (token) params.set('token', token);
    const qs = params.toString();
    const url = `/api/v1/events/stream${qs ? `?${qs}` : ''}`;

    const es = new EventSource(url);
    es.onopen = () => {
      this.setConnected(true);
      this.postChannelMessage({ type: 'status', senderId: this.tabId, connected: true });
    };
    es.onerror = () => {
      this.setConnected(false);
      this.postChannelMessage({ type: 'status', senderId: this.tabId, connected: false });
    };

    const onRawMessage = (raw: MessageEvent) => {
      try {
        const ev = JSON.parse(raw.data) as FlowBenchEvent;
        this.dispatchEvent(ev);
        this.postChannelMessage({ type: 'event', senderId: this.tabId, event: ev });
      } catch {
        // ignore keepalive / non-json frames
      }
    };

    for (const type of SSE_EVENT_TYPES) {
      es.addEventListener(type, onRawMessage);
    }

    this.eventSource = es;
  }

  private handleChannelMessage(msg: ChannelMessage | undefined): void {
    if (!msg || !this.started || msg.senderId === this.tabId) {
      return;
    }

    switch (msg.type) {
      case 'event':
        if (!this.isLeader) {
          this.dispatchEvent(msg.event);
        }
        break;
      case 'status':
        if (!this.isLeader) {
          this.setConnected(msg.connected);
        }
        break;
      case 'hello':
        if (this.isLeader) {
          this.postChannelMessage({
            type: 'status',
            senderId: this.tabId,
            connected: this.connected,
          });
        }
        break;
      case 'leader_bye':
        if (!this.isLeader && !this.lockAbort) {
          // Lease-based fallback: immediately attempt failover without waiting for the next tick.
          if (this.tryClaimLease()) {
            this.becomeLeader();
          }
        }
        break;
    }
  }

  private postChannelMessage(msg: ChannelMessage): void {
    if (!this.channel) return;
    try {
      this.channel.postMessage(msg);
    } catch {
      // ignore closed channel errors during teardown
    }
  }

  private setConnected(next: boolean): void {
    if (this.connected === next) return;
    this.connected = next;
    for (const sub of this.subscribers) {
      sub.onConnectionChange(next);
    }
  }

  private dispatchEvent(ev: FlowBenchEvent): void {
    for (const sub of this.subscribers) {
      sub.onEvent(ev);
    }
  }
}

export const sharedEventStreamHub = new SharedEventStreamHub();
