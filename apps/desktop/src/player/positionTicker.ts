/**
 * The shared playback-position ticker (design §2.1).
 *
 * One scheduler per window advances the playback position. Frame-rate listeners
 * use `requestAnimationFrame`; element-only surfaces use a publish-rate timer.
 * The value never passes through React state: the progress fill
 * is driven by a CSS custom property written straight onto the element, and
 * the lyrics column listens for the position without re-rendering.
 *
 * The chain exists only while the transport is actually running *and* at least
 * one surface is subscribed, so a paused player and a window without a
 * progress surface both cost nothing. A paused or stopped anchor is published
 * once, synchronously, so a seek made while paused still moves the fill and
 * the lyric line.
 *
 * The *style* is not rewritten at frame rate:
 * the fill's custom property carries the target of the progress and is written
 * at the publish rate (see {@link STYLE_WRITE_INTERVAL_MS}). Writing it every
 * frame made the browser recompute the element's style and its compositing
 * requirements on every frame, which was the largest remaining cost in the
 * renderer (design §4.5).
 *
 * The module is a singleton per JavaScript realm. Each window (the main
 * window and the notch player) runs in its own realm, so every window owns
 * exactly one scheduler shared by all of its progress surfaces.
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

/**
 * The interval between writes of the fill's custom property, in milliseconds.
 *
 * It matches the rate at which the player publishes its position (10 Hz). The
 * fill only has to carry the *target* of the progress; how the browser moves
 * the bar between two writes is its own business. Writing the property on
 * every frame made the browser recompute the element's style and its
 * compositing requirements on every frame — the single largest remaining cost
 * in the renderer (see design §4.5). At this rate a typical track moves the
 * bar by less than a pixel per write.
 */
export const STYLE_WRITE_INTERVAL_MS = 100;

/** What the ticker remembers about one driven element. */
interface FillState {
  /** The effective duration of the track, read fresh on every write. */
  readonly duration: () => number;
  /** Whether the element has ever been written to. */
  written: boolean;
  /** `performance.now()` at the last write. */
  lastWriteAt: number;
  /** The ratio written last. */
  lastRatio: number;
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
   * duration). The property is written at the publish rate, not at frame rate.
   * The duration is read through a getter because the shell's effective
   * duration can arrive after the first writes.
   */
  subscribeElement(element: HTMLElement, duration: () => number): Unsubscribe;
  /**
   * Show a user's in-progress seek (drag/click) immediately, before the
   * backend confirms it. `null` returns to the authoritative anchor.
   */
  preview(position: number | null): void;
  /** Listen to the frame-rate position. */
  subscribePosition(listener: PositionListener): Unsubscribe;
  /** The interpolated position right now; `null` when nothing is playing. */
  position(): number | null;
}

class SharedPositionTicker implements PositionTicker {
  /** The elements whose fill is driven, with their effective duration. */
  private readonly elements = new Map<HTMLElement, FillState>();
  private readonly listeners = new Set<PositionListener>();
  private anchor: PlaybackAnchor = { playing: false, position: null, duration: null, at: 0 };
  /** Local seek preview; overrides the anchor until the backend confirms or rejects it. */
  private previewPosition: number | null = null;
  /** The pending animation frame; `0` means the chain is parked. */
  private frame = 0;
  /** The pending publish-rate timer for element-only playback surfaces. */
  private timer: ReturnType<typeof setTimeout> | null = null;

  private watchingVisibility = false;

  setAnchor(anchor: PlaybackAnchor): void {
    this.anchor = anchor;
    this.sync();
    if (!this.shouldRun()) {
      // Parked: publish the resting position once so a paused seek or a
      // stopped track still moves the fill and the current lyric line.
      this.emit(this.currentPosition(), true);
    }
  }

  subscribeElement(element: HTMLElement, duration: () => number): Unsubscribe {
    this.elements.set(element, { duration, written: false, lastWriteAt: 0, lastRatio: 0 });
    // Paint the element right away: a paused player has no frame to wait for.
    this.emit(this.currentPosition(), true);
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

  preview(position: number | null): void {
    if (this.previewPosition === position) return;
    this.previewPosition = position;
    // Write right away: waiting for the next publish interval would leave the
    // fill behind the thumb while the backend fades and confirms the seek.
    this.emit(this.currentPosition(), true);
  }

  position(): number | null {
    return this.currentPosition();
  }

  /** The anchored position advanced by the wall clock since the anchor. */
  private currentPosition(): number | null {
    if (this.previewPosition !== null) return this.previewPosition;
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

  private readonly sync = (): void => {
    // Timers, unlike animation frames, can keep firing in a hidden web view.
    // Resume from the latest anchor rather than replaying missed ticks.
    const active = this.shouldRun();
    if (active !== this.watchingVisibility) {
      if (active) document.addEventListener("visibilitychange", this.sync);
      else document.removeEventListener("visibilitychange", this.sync);
      this.watchingVisibility = active;
    }
    const visible = active && !document.hidden;
    const needsFrames = visible && this.listeners.size > 0;
    if (!needsFrames && this.frame !== 0) {
      cancelAnimationFrame(this.frame);
      this.frame = 0;
    }
    if ((!visible || needsFrames) && this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    if (!visible) return;
    if (needsFrames) {
      if (this.frame === 0) this.frame = requestAnimationFrame(this.tick);
    } else {
      // An anchor can carry a seek even if the next periodic write is pending.
      const delay = this.writeFills(this.currentPosition(), false);
      if (this.timer === null) this.timer = setTimeout(this.publish, delay);
    }
  };

  private readonly publish = (): void => {
    this.timer = null;
    this.sync();
  };

  private readonly tick = (): void => {
    this.frame = 0;
    this.emit(this.currentPosition());
    // A listener may have paused playback or changed the subscription set.
    if (this.shouldRun() && this.listeners.size > 0 && this.frame === 0 && !document.hidden) {
      this.frame = requestAnimationFrame(this.tick);
    }
  };

  private emit(position: number | null, force = false): void {
    this.writeFills(position, force);
    if (position === null) return;
    for (const listener of this.listeners) listener(position);
  }

  /** Return the delay until the earliest fill is due again. */
  private writeFills(position: number | null, force: boolean): number {
    const now = performance.now();
    let next = STYLE_WRITE_INTERVAL_MS;
    for (const [element, state] of this.elements) {
      const total = state.duration();
      const ratio = position !== null && total > 0 ? Math.max(0, Math.min(1, position / total)) : 0;
      if (force || this.due(state, ratio, now)) {
        element.style.setProperty("--play-progress", String(ratio));
        state.written = true;
        state.lastWriteAt = now;
        state.lastRatio = ratio;
      }
      next = Math.min(next, STYLE_WRITE_INTERVAL_MS - (now - state.lastWriteAt));
    }
    return Math.max(1, Math.ceil(next));
  }

  /**
   * Whether the fill's custom property is due for a write.
   *
   * A write happens once per publish interval. A jump (a seek, a new track)
   * is written right away instead of waiting for the next interval: the bar
   * must not lag behind a seek the user just made.
   */
  private due(state: FillState, ratio: number, now: number): boolean {
    if (!state.written) return true;
    const elapsedMs = now - state.lastWriteAt;
    if (elapsedMs >= STYLE_WRITE_INTERVAL_MS) return true;
    const total = state.duration();
    const expected = total > 0 ? elapsedMs / 1000 / total : 0;
    return Math.abs(ratio - state.lastRatio) > expected * 4 + 0.01;
  }
}

/** The one ticker of this window. */
export const positionTicker: PositionTicker = new SharedPositionTicker();
