/** Keep the position subscription local to each window's progress control. */
import { useEffect, useRef, useState } from "react";

import { bridge } from "../bridge";
import { usePlayerPosition } from "./playerStore";
import { positionTicker } from "./positionTicker";

const SEEK_CONFIRMATION_SECONDS = 0.5;
const SEEK_CONFIRMATION_TIMEOUT_MS = 1200;

export function usePlaybackProgress(duration: number) {
  const anchor = usePlayerPosition() ?? 0;
  const [dragPosition, setDragPosition] = useState<number | null>(null);
  const fillRef = useRef<HTMLSpanElement>(null);

  // A restored track may learn its duration while paused. Repaint immediately
  // when that happens, even if the player never publishes another position.
  useEffect(() => {
    const fill = fillRef.current;
    if (!fill) return;
    return positionTicker.subscribeElement(fill, () => duration);
  }, [duration]);

  // The thumb belongs to a seek until the transport confirms it. A rejected
  // seek must time out even when fresh anchors keep arriving every 100 ms.
  useEffect(() => {
    if (dragPosition !== null && Math.abs(anchor - dragPosition) <= SEEK_CONFIRMATION_SECONDS) {
      setDragPosition(null);
    }
  }, [anchor, dragPosition]);
  useEffect(() => {
    if (dragPosition === null) return;
    const timer = window.setTimeout(() => setDragPosition(null), SEEK_CONFIRMATION_TIMEOUT_MS);
    return () => window.clearTimeout(timer);
  }, [dragPosition]);

  function seek(position: number) {
    setDragPosition(position);
    void bridge.fireAndForget("seek", { position });
  }

  return { fillRef, position: dragPosition ?? anchor, seek };
}
