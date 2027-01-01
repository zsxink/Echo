import type { MockBridge } from "./mock-bridge";

export interface BoxMetric {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface LyricMeasurement {
  publishHandlerMs: number[];
  positions: number[];
  changedFillPublishes: number;
  uniqueFillSignatures: number;
  firstFillSignature: string;
  lastFillSignature: string;
  styleWrites: number;
  disallowedStyleWrites: { property: string; className: string }[];
  ordinaryRowMutations: number;
  currentRowDisallowedMutations: number;
  currentCharacterStyleMutations: number;
  nonFillStyleDrift: string[];
  transitionRuns: { allowedFill: number; forbidden: string[] };
  animationStarts: string[];
  activeAnimationViolations: string[];
  scrollTopWrites: number[];
  initialScrollTop: number;
  finalScrollTop: number;
  initialCurrentBox: BoxMetric;
  initialViewportBox: BoxMetric;
  maxCurrentGeometryDelta: number;
  maxViewportGeometryDelta: number;
  longTasks: {
    supported: boolean;
    startedAt: number;
    endedAt: number;
    entries: { startTime: number; duration: number }[];
  };
  cleanup: {
    observersDisconnected: boolean;
    emitRestored: boolean;
    cssPrototypeRestored: boolean;
    scrollTopRestored: boolean;
  };
}

const box = (element: Element): BoxMetric => {
  const rect = element.getBoundingClientRect();
  return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
};

const boxDelta = (left: BoxMetric, right: BoxMetric) =>
  Math.max(
    Math.abs(left.x - right.x),
    Math.abs(left.y - right.y),
    Math.abs(left.width - right.width),
    Math.abs(left.height - right.height),
  );

const nonFillStyle = (style: CSSStyleDeclaration) =>
  Array.from(style)
    .filter((property) => property !== "--lyric-fill")
    .map(
      (property) =>
        `${property}:${style.getPropertyValue(property)}:${style.getPropertyPriority(property)}`,
    )
    .join(";");

export class LyricMeasurementInstrumentation {
  private readonly styleOwners = new WeakMap<CSSStyleDeclaration, HTMLElement>();
  private readonly initialNonFillStyles = new Map<HTMLElement, string>();
  private readonly publishHandlerMs: number[] = [];
  private readonly styleWrites: { property: string; className: string }[] = [];
  private readonly disallowedStyleWrites: { property: string; className: string }[] = [];
  private readonly mutations: MutationRecord[] = [];
  private readonly forbiddenTransitions: string[] = [];
  private readonly animationStarts: string[] = [];
  private readonly activeAnimationViolations = new Set<string>();
  private readonly scrollTopWrites: number[] = [];
  private readonly longTaskEntries: { startTime: number; duration: number }[] = [];
  private readonly fillSignatures = new Set<string>();
  private readonly originalEmit: MockBridge["emit"];
  private readonly originalSetDescriptor: PropertyDescriptor;
  private readonly originalRemoveDescriptor: PropertyDescriptor;
  private readonly originalScrollDescriptor: PropertyDescriptor;
  private readonly observer: MutationObserver;
  private readonly longTaskObserver: PerformanceObserver | null;
  private originalEmitDescriptor: PropertyDescriptor | undefined;
  private previousSignature = "";
  private firstSignature = "";
  private lastSignature = "";
  private changedFillPublishes = 0;
  private allowedFillTransitions = 0;
  private ordinaryRowMutations = 0;
  private currentRowDisallowedMutations = 0;
  private currentCharacterStyleMutations = 0;
  private initialCurrentBox: BoxMetric;
  private initialViewportBox: BoxMetric;
  private maxCurrentGeometryDelta = 0;
  private maxViewportGeometryDelta = 0;
  private initialScrollTop = 0;
  private longTaskStartedAt = 0;
  private closed = false;

  constructor(
    private readonly bridge: MockBridge,
    private readonly lyrics: HTMLElement,
    private readonly currentRow: HTMLElement,
  ) {
    this.originalEmit = bridge.emit;
    this.originalSetDescriptor = Object.getOwnPropertyDescriptor(
      CSSStyleDeclaration.prototype,
      "setProperty",
    )!;
    this.originalRemoveDescriptor = Object.getOwnPropertyDescriptor(
      CSSStyleDeclaration.prototype,
      "removeProperty",
    )!;
    this.originalScrollDescriptor = Object.getOwnPropertyDescriptor(
      Element.prototype,
      "scrollTop",
    )!;
    this.initialCurrentBox = box(currentRow);
    this.initialViewportBox = box(lyrics);
    this.observer = new MutationObserver((records) => this.mutations.push(...records));
    const supported = PerformanceObserver.supportedEntryTypes.includes("longtask");
    this.longTaskObserver = supported
      ? new PerformanceObserver((list) => {
          for (const entry of list.getEntries()) {
            this.longTaskEntries.push({ startTime: entry.startTime, duration: entry.duration });
          }
        })
      : null;
  }

  start(): void {
    for (const element of [this.lyrics, ...this.lyrics.querySelectorAll<HTMLElement>("*")]) {
      this.styleOwners.set(element.style, element);
      this.initialNonFillStyles.set(element, nonFillStyle(element.style));
    }
    this.initialCurrentBox = box(this.currentRow);
    this.initialViewportBox = box(this.lyrics);
    this.initialScrollTop = this.lyrics.scrollTop;
    this.previousSignature = this.fillSignature();
    this.originalEmitDescriptor = Object.getOwnPropertyDescriptor(this.bridge, "emit");
    this.bridge.emit = (event, payload) => {
      if (event !== "player://snapshot") return this.originalEmit.call(this.bridge, event, payload);
      const started = performance.now();
      try {
        return this.originalEmit.call(this.bridge, event, payload);
      } finally {
        this.publishHandlerMs.push(performance.now() - started);
      }
    };
    const originalSet = this.originalSetDescriptor.value as CSSStyleDeclaration["setProperty"];
    const originalRemove = this.originalRemoveDescriptor
      .value as CSSStyleDeclaration["removeProperty"];
    const styleOwners = this.styleOwners;
    const lyrics = this.lyrics;
    const currentRow = this.currentRow;
    const styleWrites = this.styleWrites;
    const disallowedStyleWrites = this.disallowedStyleWrites;
    CSSStyleDeclaration.prototype.setProperty = function (
      this: CSSStyleDeclaration,
      property: string,
      value: string | null,
      priority?: string,
    ) {
      const owner = styleOwners.get(this);
      if (owner && lyrics.contains(owner)) {
        const write = { property, className: owner.className };
        styleWrites.push(write);
        if (
          property !== "--lyric-fill" ||
          !owner.classList.contains("lyric-char") ||
          owner.closest(".lyric-line") !== currentRow
        ) {
          disallowedStyleWrites.push(write);
        }
      }
      return originalSet.call(this, property, value, priority);
    };
    CSSStyleDeclaration.prototype.removeProperty = function (
      this: CSSStyleDeclaration,
      property: string,
    ) {
      const owner = styleOwners.get(this);
      if (owner && lyrics.contains(owner)) {
        disallowedStyleWrites.push({ property, className: owner.className });
      }
      return originalRemove.call(this, property);
    };
    Object.defineProperty(this.lyrics, "scrollTop", {
      configurable: true,
      get: () => this.originalScrollDescriptor.get!.call(this.lyrics),
      set: (value: number) => {
        this.scrollTopWrites.push(Number(value));
        this.originalScrollDescriptor.set!.call(this.lyrics, value);
      },
    });
    this.observer.observe(this.lyrics, {
      attributes: true,
      attributeOldValue: true,
      childList: true,
      characterData: true,
      subtree: true,
    });
    this.longTaskStartedAt = performance.now();
    this.longTaskObserver?.observe({ type: "longtask" });
    document.addEventListener("transitionrun", this.onTransitionRun, true);
    document.addEventListener("animationstart", this.onAnimationStart, true);
  }

  sample(): void {
    const signature = this.fillSignature();
    if (!this.firstSignature) this.firstSignature = signature;
    if (signature !== this.previousSignature) this.changedFillPublishes += 1;
    this.previousSignature = signature;
    this.lastSignature = signature;
    this.fillSignatures.add(signature);
    this.maxCurrentGeometryDelta = Math.max(
      this.maxCurrentGeometryDelta,
      boxDelta(this.initialCurrentBox, box(this.currentRow)),
    );
    this.maxViewportGeometryDelta = Math.max(
      this.maxViewportGeometryDelta,
      boxDelta(this.initialViewportBox, box(this.lyrics)),
    );
    for (const animation of this.lyrics.getAnimations({ subtree: true })) {
      if ("transitionProperty" in animation) {
        const property = String(animation.transitionProperty);
        if (property !== "--lyric-fill") this.activeAnimationViolations.add(property);
      } else if ("animationName" in animation) {
        this.activeAnimationViolations.add(`animation:${String(animation.animationName)}`);
      }
    }
  }

  finish(): LyricMeasurement {
    this.mutations.push(...this.observer.takeRecords());
    this.longTaskObserver?.takeRecords().forEach((entry) => {
      this.longTaskEntries.push({ startTime: entry.startTime, duration: entry.duration });
    });
    for (const record of this.mutations) this.classifyMutation(record);
    const nonFillStyleDrift = [];
    for (const [element, initial] of this.initialNonFillStyles) {
      if (initial !== nonFillStyle(element.style)) {
        nonFillStyleDrift.push(`${element.className}:${nonFillStyle(element.style)}`);
      }
    }
    const result: LyricMeasurement = {
      publishHandlerMs: [...this.publishHandlerMs],
      positions: [],
      changedFillPublishes: this.changedFillPublishes,
      uniqueFillSignatures: this.fillSignatures.size,
      firstFillSignature: this.firstSignature,
      lastFillSignature: this.lastSignature,
      styleWrites: this.styleWrites.length,
      disallowedStyleWrites: [...this.disallowedStyleWrites],
      ordinaryRowMutations: this.ordinaryRowMutations,
      currentRowDisallowedMutations: this.currentRowDisallowedMutations,
      currentCharacterStyleMutations: this.currentCharacterStyleMutations,
      nonFillStyleDrift,
      transitionRuns: {
        allowedFill: this.allowedFillTransitions,
        forbidden: [...this.forbiddenTransitions],
      },
      animationStarts: [...this.animationStarts],
      activeAnimationViolations: [...this.activeAnimationViolations],
      scrollTopWrites: [...this.scrollTopWrites],
      initialScrollTop: this.initialScrollTop,
      finalScrollTop: this.lyrics.scrollTop,
      initialCurrentBox: this.initialCurrentBox,
      initialViewportBox: this.initialViewportBox,
      maxCurrentGeometryDelta: this.maxCurrentGeometryDelta,
      maxViewportGeometryDelta: this.maxViewportGeometryDelta,
      longTasks: {
        supported: this.longTaskObserver !== null,
        startedAt: this.longTaskStartedAt,
        endedAt: performance.now(),
        entries: [...this.longTaskEntries],
      },
      cleanup: {
        observersDisconnected: false,
        emitRestored: false,
        cssPrototypeRestored: false,
        scrollTopRestored: false,
      },
    };
    this.close();
    result.cleanup = {
      observersDisconnected: true,
      emitRestored: this.bridge.emit === this.originalEmit,
      cssPrototypeRestored:
        CSSStyleDeclaration.prototype.setProperty === this.originalSetDescriptor.value &&
        CSSStyleDeclaration.prototype.removeProperty === this.originalRemoveDescriptor.value,
      scrollTopRestored: !Object.getOwnPropertyDescriptor(this.lyrics, "scrollTop"),
    };
    return result;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.observer.disconnect();
    this.longTaskObserver?.disconnect();
    document.removeEventListener("transitionrun", this.onTransitionRun, true);
    document.removeEventListener("animationstart", this.onAnimationStart, true);
    if (this.originalEmitDescriptor) {
      Object.defineProperty(this.bridge, "emit", this.originalEmitDescriptor);
    } else {
      Reflect.deleteProperty(this.bridge, "emit");
    }
    Object.defineProperty(CSSStyleDeclaration.prototype, "setProperty", this.originalSetDescriptor);
    Object.defineProperty(
      CSSStyleDeclaration.prototype,
      "removeProperty",
      this.originalRemoveDescriptor,
    );
    Reflect.deleteProperty(this.lyrics, "scrollTop");
  }

  private fillSignature(): string {
    return Array.from(this.currentRow.querySelectorAll<HTMLElement>(".lyric-char"), (char) =>
      char.style.getPropertyValue("--lyric-fill"),
    ).join("|");
  }

  private classifyMutation(record: MutationRecord): void {
    const target = record.target instanceof Element ? record.target : record.target.parentElement;
    const row = target?.closest(".lyric-line");
    if (row !== this.currentRow) {
      this.ordinaryRowMutations += 1;
    } else if (
      record.type === "attributes" &&
      record.attributeName === "style" &&
      target?.classList.contains("lyric-char")
    ) {
      this.currentCharacterStyleMutations += 1;
    } else {
      this.currentRowDisallowedMutations += 1;
    }
  }

  private readonly onTransitionRun = (event: Event): void => {
    const target = event.target;
    if (!(target instanceof Element) || !this.lyrics.contains(target)) return;
    const property = (event as TransitionEvent).propertyName;
    if (property === "--lyric-fill") this.allowedFillTransitions += 1;
    else this.forbiddenTransitions.push(`${property}:${target.className}`);
  };

  private readonly onAnimationStart = (event: Event): void => {
    const target = event.target;
    if (!(target instanceof Element) || !this.lyrics.contains(target)) return;
    this.animationStarts.push(`${(event as AnimationEvent).animationName}:${target.className}`);
  };
}
