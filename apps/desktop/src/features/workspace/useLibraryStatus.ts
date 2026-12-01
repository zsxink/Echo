/**
 * Library-status snapshot hook (task 10.3).
 *
 * Reads `library_status` (a read-only snapshot: configured / read-only /
 * unavailable / scanning / active root). The snapshot is re-read on demand:
 * no native side emits a `library://status` event, so the workspace refreshes
 * the status through `refresh()` instead of a subscription that never fired.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { bridge } from "../../bridge";
import type { LibraryStatus } from "../../ipc/ipc-types.generated";

const INITIAL: LibraryStatus = {
  configured: false,
  readOnly: false,
  unavailable: false,
  scanning: false,
};

export function useLibraryStatus(): LibraryStatus & { refresh: () => Promise<void> } {
  const [status, setStatus] = useState<LibraryStatus>(INITIAL);
  const revision = useRef(0);
  const invalidate = useCallback(() => ++revision.current, []);

  const refresh = useCallback(async () => {
    const request = invalidate();
    const value = await bridge.call("library_status");
    if (request === revision.current) setStatus(value);
  }, [invalidate]);

  useEffect(() => {
    // A failed startup read keeps the choose/retry entry available.
    void refresh().catch(() => {});
    return () => {
      invalidate();
    };
  }, [refresh, invalidate]);

  return { ...status, refresh };
}
