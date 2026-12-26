/**
 * The shared playback-position ticker (design §2.1).
 *
 * One `requestAnimationFrame` chain per window advances the playback position
 * at frame rate. The value never passes through React state: the progress fill
 * is driven by a CSS custom property written straight onto the element, and
 * the lyrics column listens for the position without re-rendering.
 *
 * The chain exists only while the transport is actually running *and* at least
 * one surface is subscribed, so a paused player and a window without a
 * progress surface both cost nothing. A paused or stopped anchor is published
 * once, synchronously, so a seek made while paused still moves the fill and
 * the lyric line.
 *
 * The module is a singleton per JavaScript realm. Each window (the main
 * window and the notch player) runs in its own realm, so every window owns
 * exactly one chain — shared by all of its progress surfaces.
 */

/** The authoritative playback fact the ticker interpolates from. */
export interface PlaybackAnchor {
  /** True while the transport is actually running. */
  readonly playing: boolean;
  /** The authoritative position in seconds; `null` when there is none. */
  readonly position: number | null;
  /** The authoritative duration in seconds; `null` when it is not known yet. */
  readonly duration: number | null;
  /** `performance.now()` at the moment the anchor was taken. */
  readonly at: number;
}

/** Removes a subscription. */
export type Unsubscribe = () => void;

/**
 * A frame-rate position listener.
 *
 * `null` means "there is no position at all" (the transport stopped), which is
 * different from a position of zero.
 */
export type PositionListener = (position: number | null) => void;

export interface PositionTicker {
  /** Publish a new anchor — called for every authoritative snapshot. */
  setAnchor(anchor: PlaybackAnchor): void;
  /**
   * Drive an element's `--play-progress` custom property (0…1 of the given
   * duration) on every frame. The duration is read through a getter because
   * the shell's effective duration can arrive after the first frames.
   */
  subscribeElement(element: HTMLElement, duration: () => number): Unsubscribe;
  /** Listen to the frame-rate position. */
  subscribePosition(listener: PositionListener): Unsubscribe;
  /** The interpolated position right now; `null` when nothing is playing. */
  position(): number | null;
}

class SharedPositionTicker implements PositionTicker {
  /** The elements whose fill is driven, with their effective duration. */
  private readonly elements = new Map<HTMLElement, () => number>();
  private readonly listeners = new Set<PositionListener>();
  private anchor: PlaybackAnchor = { playing: false, position: null, duration: null, at: 0 };
  /** The pending animation frame; `0` means the chain is parked. */
  private frame = 0;

  setAnchor(anchor: PlaybackAnchor): void {
    this.anchor = anchor;
    if (!this.shouldRun()) {
      // Parked: publish the resting position once so a paused seek or a
      // stopped track still moves the fill and the current lyric line.
      this.stop();
      this.emit(this.currentPosition());
      return;
    }
    this.start();
  }

  subscribeElement(element: HTMLElement, duration: () => number): Unsubscribe {
    this.elements.set(element, duration);
    // Paint the element right away: a paused player has no frame to wait for.
    this.emit(this.currentPosition());
    this.sync();
    return () => {
      this.elements.delete(element);
      this.sync();
    };
  }

  subscribePosition(listener: PositionListener): Unsubscribe {
    this.listeners.add(listener);
    this.sync();
    return () => {
      this.listeners.delete(listener);
      this.sync();
    };
  }

  position(): number | null {
    return this.currentPosition();
  }

  /** The anchored position advanced by the wall clock since the anchor. */
  private currentPosition(): number | null {
    const { playing, position, duration, at } = this.anchor;
    if (position === null) return null;
    if (!playing) return position;
    const estimate = position + (performance.now() - at) / 1000;
    return duration === null ? estimate : Math.min(estimate, duration);
  }

  /** The chain runs only while the transport runs and somebody listens. */
  private shouldRun(): boolean {
    if (!this.anchor.playing || this.anchor.position === null) return false;
    return this.elements.size > 0 || this.listeners.size > 0;
  }

  private sync(): void {
    if (this.shouldRun()) {
      this.start();
      return;
    }
    this.stop();
  }

  private start(): void {
    if (this.frame !== 0) return;
    this.frame = requestAnimationFrame(this.tick);
  }

  private stop(): void {
    if (this.frame === 0) return;
    cancelAnimationFrame(this.frame);
    this.frame = 0;
  }

  private readonly tick = (): void => {
    this.frame = 0;
    const position = this.currentPosition();
    if (position === null) return;
    this.emit(position);
    this.frame = requestAnimationFrame(this.tick);
  };

  private emit(position: number | null): void {
    for (const [element, duration] of this.elements) {
      const total = duration();
      const ratio = position !== null && total > 0 ? Math.max(0, Math.min(1, position / total)) : 0;
      element.style.setProperty("--play-progress", String(ratio));
    }
    if (position === null) return;
    for (const listener of this.listeners) listener(position);
  }
}

/** The one ticker of this window. */
export const positionTicker: PositionTicker = new SharedPositionTicker();
