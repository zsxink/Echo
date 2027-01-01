import { bridge } from "../../bridge";
import { ExternalStore, useExternalStore } from "../../app/externalStore";
import type {
  NormalizationPreference,
  NormalizationSnapshotDto,
} from "../../ipc/ipc-types.generated";

export type NormalizationReadStatus = "idle" | "loading" | "ready" | "error";

export interface NormalizationState {
  readonly snapshot: NormalizationSnapshotDto | null;
  readonly readStatus: NormalizationReadStatus;
  readonly saving: boolean;
  readonly error: "read" | "save" | null;
}

interface NormalizationCommands {
  read(): Promise<NormalizationSnapshotDto>;
  write(preference: NormalizationPreference): Promise<NormalizationSnapshotDto>;
}

const INITIAL_STATE: NormalizationState = {
  snapshot: null,
  readStatus: "idle",
  saving: false,
  error: null,
};

const bridgeCommands: NormalizationCommands = {
  read: () => bridge.call("get_loudness_normalization"),
  write: (preference) => bridge.call("set_loudness_normalization", { preference }),
};

export class NormalizationStore {
  private readonly state = new ExternalStore<NormalizationState>(INITIAL_STATE);
  private readSequence = 0;
  private mutationSequence = 0;
  private committedMutation = 0;
  private preferenceBase: NormalizationPreference | null = null;
  private failedPreference: NormalizationPreference | null = null;

  constructor(private readonly commands: NormalizationCommands = bridgeCommands) {}

  stateForRender(): ExternalStore<NormalizationState> {
    return this.state;
  }

  getSnapshot(): NormalizationState {
    return this.state.getSnapshot();
  }

  async refresh(): Promise<void> {
    const sequence = ++this.readSequence;
    const mutationAtStart = this.committedMutation;
    this.state.update((current) => ({
      ...current,
      readStatus: "loading",
      error: null,
    }));
    try {
      const snapshot = await this.commands.read();
      // A save committed after this read began is newer than the native response.
      if (sequence !== this.readSequence || mutationAtStart !== this.committedMutation) return;
      this.preferenceBase = snapshot.preference;
      this.failedPreference = null;
      this.state.update((current) => ({
        ...current,
        snapshot,
        readStatus: "ready",
        error: null,
      }));
    } catch {
      if (sequence !== this.readSequence || mutationAtStart !== this.committedMutation) return;
      this.state.update((current) => ({
        ...current,
        readStatus: "error",
        error: "read",
      }));
    }
  }

  async update(patch: Partial<NormalizationPreference>): Promise<void> {
    const base = this.preferenceBase ?? this.state.getSnapshot().snapshot?.preference;
    if (!base) return;
    await this.save({ ...base, ...patch });
  }

  async retry(): Promise<void> {
    const { error } = this.state.getSnapshot();
    if (error === "read") {
      await this.refresh();
    } else if (error === "save" && this.failedPreference) {
      await this.save(this.failedPreference);
    }
  }

  reset(): void {
    ++this.readSequence;
    ++this.mutationSequence;
    ++this.committedMutation;
    this.preferenceBase = null;
    this.failedPreference = null;
    this.state.setSnapshot(INITIAL_STATE);
  }

  private async save(preference: NormalizationPreference): Promise<void> {
    const sequence = ++this.mutationSequence;
    this.preferenceBase = preference;
    this.state.update((current) => ({ ...current, saving: true, error: null }));
    try {
      const snapshot = await this.commands.write(preference);
      if (sequence !== this.mutationSequence) return;
      ++this.committedMutation;
      this.preferenceBase = snapshot.preference;
      this.failedPreference = null;
      this.state.setSnapshot({
        snapshot,
        readStatus: "ready",
        saving: false,
        error: null,
      });
    } catch {
      if (sequence !== this.mutationSequence) return;
      this.failedPreference = preference;
      this.state.update((current) => ({
        ...current,
        saving: false,
        error: "save",
      }));
    }
  }
}

export const normalizationStore = new NormalizationStore();

export function useNormalization(): NormalizationState {
  return useExternalStore(normalizationStore.stateForRender());
}
