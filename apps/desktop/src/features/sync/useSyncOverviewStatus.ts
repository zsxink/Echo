import { useEffect, useRef, useState } from "react";

interface SyncStatusSource<T> {
  status(): Promise<T>;
  subscribeStatus(handler: (status: T) => void, onError?: (error: unknown) => void): () => void;
}

interface OverviewStatus<T> {
  readonly status: T | null;
  readonly loading: boolean;
  readonly error: string | null;
}

export function useSyncOverviewStatus<T>(
  source: SyncStatusSource<T>,
  resetKey: string | undefined,
  formatError: (cause: unknown) => string,
  shouldAccept?: (current: T | null, next: T) => boolean,
): OverviewStatus<T> {
  const [snapshot, setSnapshot] = useState<OverviewStatus<T>>({
    status: null,
    loading: true,
    error: null,
  });
  const latest = useRef<T | null>(null);

  useEffect(() => {
    let current = true;
    let version = 0;
    latest.current = null;
    setSnapshot({ status: null, loading: true, error: null });

    const accept = (next: T): boolean => {
      if (!current || (shouldAccept && !shouldAccept(latest.current, next))) return false;
      version += 1;
      latest.current = next;
      setSnapshot({ status: next, loading: false, error: null });
      return true;
    };
    const fail = (cause: unknown) => {
      if (!current) return;
      setSnapshot((previous) => ({ ...previous, loading: false, error: formatError(cause) }));
    };

    const stop = source.subscribeStatus(accept, fail);
    const readVersion = version;
    void source
      .status()
      .then((next) => {
        if (!current || version !== readVersion) return;
        if (!accept(next)) {
          setSnapshot((previous) => ({ ...previous, loading: false }));
        }
      })
      .catch((cause: unknown) => {
        if (current && version === readVersion) fail(cause);
      });

    return () => {
      current = false;
      stop();
    };
  }, [source, resetKey, formatError, shouldAccept]);

  return snapshot;
}
