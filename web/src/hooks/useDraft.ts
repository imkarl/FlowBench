import { useCallback, useState } from 'react';

interface DraftState<T> {
  key: string;
  base: string;
  value: T;
}

/**
 * Editable copy of server state.
 *
 * Follows `source` while untouched, and keeps the user's edits when a background refetch brings a
 * new `source`. Changing `key` (e.g. switching scope) always starts over from `source`.
 * After a save, update the query cache and call `discard()` to re-adopt the saved value.
 */
export function useDraft<T>(source: T | undefined, key = '') {
  const serialized = source === undefined ? null : JSON.stringify(source);
  const [state, setState] = useState<DraftState<T> | null>(null);

  let current = state;
  if (serialized !== null) {
    const untouched = current !== null && JSON.stringify(current.value) === current.base;
    if (
      current === null ||
      current.key !== key ||
      (untouched && current.base !== serialized)
    ) {
      current = { key, base: serialized, value: JSON.parse(serialized) as T };
      setState(current);
    }
  }

  const setDraft = useCallback((updater: (prev: T) => T) => {
    setState((prev) => (prev ? { ...prev, value: updater(prev.value) } : prev));
  }, []);
  const discard = useCallback(() => setState(null), []);

  return {
    draft: current?.value ?? null,
    dirty: current !== null && JSON.stringify(current.value) !== current.base,
    setDraft,
    discard,
  };
}
