/**
 * Unique Tauri IPC bridge (task 10.2).
 *
 * This is the single module that calls `invoke`/`listen` on the Tauri runtime.
 * No component invokes an arbitrary string command or reaches past this
 * boundary — every command has a typed, generated signature (the camelCase
 * DTOs in `../ipc/ipc-types.generated.ts`) and every result is unwrapped from
 * the `IpcResult<T>` envelope into `T | IpcErrorDto`.
 *
 * The bridge owns native transport and listener registration. Library query
 * caches and playback watermarks belong to their feature stores.
 */

import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { error as logError } from "../logging/log";

import { libraryPersistenceMessage } from "./libraryPersistence";

import type {
  AppearanceThemeId,
  CloseBehavior,
  EqCurve,
  ImmersiveBackgroundStyle,
  IpcCommandResultMap,
  IpcErrorDto,
  NormalizationPreference,
  ObjectStoreSyncCommandArguments,
  SyncCommandArguments,
  Theme,
} from "../ipc/ipc-types.generated";

type EmptyArgs = [args?: Record<string, never>];

/**
 * The transport argument contract remains here because it describes the
 * JavaScript/Tauri invocation shape. Return values deliberately do not: they
 * are projected from Rust's generated `IpcCommandResultMap` below.
 */
interface BridgeCommandArguments extends SyncCommandArguments, ObjectStoreSyncCommandArguments {
  get_audio_effects_snapshot: EmptyArgs;
  select_audio_effects_preset: [args: { id: string }];
  edit_audio_equalizer: [args: { curve: EqCurve }];
  set_audio_effects_enabled: [args: { enabled: boolean }];
  reset_audio_effects: EmptyArgs;
  save_audio_effects_preset: [args: { name: string }];
  rename_audio_effects_preset: [args: { id: string; name: string }];
  delete_audio_effects_preset: [args: { id: string }];
  retry_audio_effects: EmptyArgs;
  get_loudness_normalization: EmptyArgs;
  set_loudness_normalization: [args: { preference: NormalizationPreference }];
  get_appearance_state: EmptyArgs;
  set_appearance_theme: [args: { themeId: AppearanceThemeId }];
  set_immersive_background_style: [args: { style: ImmersiveBackgroundStyle }];
  get_bootstrap_state: EmptyArgs;
  library_status: EmptyArgs;
  retry_library_operation: [args: { root: string; operation: string }];
  library_recovery_status: [args: { root: string }];
  retry_library_projection: [args: { root: string }];
  /** Read-only diagnostics: qualified listens still awaiting a directory commit. */
  playback_retry_status: [args: { root: string }];
  all_songs: [args: { sort: string; cursor?: string | null; limit: number }];
  search: [
    args: {
      query: string;
      inFavorites: boolean;
      // Tauri maps Rust's `playlist` argument to this same JSON key; sending
      // `playlistId` would deserialize the option to `None` and search the
      // whole library instead of the playlist.
      playlist?: string | null;
      sort: string;
      cursor?: string | null;
      limit: number;
    },
  ];
  favorites: [args: { sort: string; cursor?: string | null; limit: number }];
  recent: [args: { query: string }];
  catalog_collections: [args: { kind: "artist" | "album"; search: string }];
  catalog_collection_songs: [
    args: { kind: "artist" | "album"; artistKey: string; albumKey?: string | null; search: string },
  ];
  /** `bytes`/`mime` are optional on the native side (`Option<String>`): omitting
   *  them clears the cover. */
  set_artist_cover: [args: { artistKey: string; bytes?: string | null; mime?: string | null }];
  library_counts: EmptyArgs;
  playlists: EmptyArgs;
  playlist_members: [args: { playlistId: string }];
  playlists_for_song: [args: { song: string }];
  song_detail: [args: { songId: string }];
  song_cover_keys: [args: { songIds: string[] }];
  set_favorite: [args: { songId: string; favorite: boolean }];
  create_playlist: [args: { root: string; name: string }];
  rename_playlist: [args: { id: string; name: string }];
  set_playlist_cover: [
    args: {
      id: string;
      /** Base64 of the original image; the Tauri command decodes it. Omitting
       *  it clears the cover — the native side takes `Option<String>`. */
      bytes?: string | null;
      mime?: string | null;
    },
  ];
  /** Base64 of the picked original; returns base64 of a bounded JPEG preview. */
  preview_cover: [args: { bytes: string; mime: string }];
  delete_playlist: [args: { id: string }];
  add_to_playlists: [args: { song: string; targets: string[] }];
  remove_playlist_song: [args: { playlist: string; song: string }];
  delete_song: [args: { root: string; song: string }];
  undo_delete: [args: { root: string; operation: string }];
  choose_library_root: EmptyArgs;
  choose_and_import_files: EmptyArgs;
  reveal_song: [args: { songId: string }];
  start_scan: [args: { root: string }];
  cancel_scan: [args: { root: string }];
  /** Shell bookkeeping: the macOS app menu mirrors the active view's check state. */
  report_library_view: [args: { view: string }];
  set_theme: [args: { theme: Theme }];
  set_close_behavior: [args: { behavior: CloseBehavior }];
  /** The macOS notch player: hardware availability + persisted preference. */
  get_notch_player_state: EmptyArgs;
  set_notch_player_enabled: [args: { enabled: boolean }];
  /** Grow/shrink the macOS notch window before/after its CSS transition. */
  notch_player_set_expanded: [args: { expanded: boolean }];
  get_close_behavior: EmptyArgs;
  play_playlist_context: [args: { playlist: string; selectedSong: string; query?: string | null }];
  play_library_context: [
    args: {
      view: "all" | "recent" | "favorites" | "artist" | "album";
      query: string;
      sort: string;
      selectedSong: string;
      artistKey?: string;
      albumKey?: string;
    },
  ];
  restore_playback_session: EmptyArgs;
  file_open_frontend_ready: EmptyArgs;
  /** One OS open / window drop = one batch, in platform-supplied order. */
  play_opened_files: [args: { paths: readonly string[] }];
  import_current_temporary_file: EmptyArgs;
  player_control: [args: { action: string }];
  queue_command: [args: { command: string; songId?: string; entryId?: string }];
  /** Ask the desktop to re-publish the current queue projection and effects. */
  player_sync: EmptyArgs;
  set_volume: [args: { volume: number }];
  toggle_mute: EmptyArgs;
  seek: [args: { position: number }];
  get_lyrics: [args: { songId: string }];
}

type AssertNever<T extends never> = T;
type CommandArguments<C extends keyof IpcCommandResultMap> =
  // The two assertions deliberately fail TypeScript compilation if either the
  // Rust generated command table or the hand-written Tauri payload table moves
  // without the other. They live in this used type so `noUnusedLocals` also
  // keeps the drift gate live.
  [
    AssertNever<Exclude<keyof IpcCommandResultMap, keyof BridgeCommandArguments>>,
    AssertNever<Exclude<keyof BridgeCommandArguments, keyof IpcCommandResultMap>>,
  ] extends [never, never]
    ? C extends keyof BridgeCommandArguments
      ? BridgeCommandArguments[C]
      : never
    : never;

/** A typed command name → signature with generated, concrete return values. */
export type BridgeCommandMap = {
  [C in keyof IpcCommandResultMap]: (...args: CommandArguments<C>) => IpcCommandResultMap[C];
};

/** An unwrapper that treats the error envelope as a thrown value. */
export class BridgeError extends Error {
  readonly messageKey: string;
  readonly code: string;
  readonly retryable: boolean;
  readonly operationId?: string;
  readonly durabilityOutcome?: IpcErrorDto["durabilityOutcome"];
  readonly field?: string;

  constructor(dto: IpcErrorDto) {
    super(libraryPersistenceMessage(dto.messageKey) ?? dto.messageKey);
    this.messageKey = dto.messageKey;
    this.code = dto.code;
    this.retryable = dto.retryable;
    this.operationId = dto.operationId;
    this.durabilityOutcome = dto.durabilityOutcome;
    this.field = dto.field;
  }
}

function isErrorDto(value: unknown): value is IpcErrorDto {
  return typeof value === "object" && value !== null && "code" in value && "retryable" in value;
}

/** Invoke one typed command, unwrapping the IpcResult envelope. */
export async function bridgeCall<C extends keyof BridgeCommandMap>(
  command: C,
  ...args: Parameters<BridgeCommandMap[C]>
): Promise<ReturnType<BridgeCommandMap[C]>> {
  // arg0 is the payload object (or undefined for commands taking none).
  const payload: unknown = args.length > 0 ? (args[0] as unknown) : {};
  const result: unknown = await invoke(command as string, payload as Record<string, unknown>);
  if (isErrorDto(result)) {
    throw new BridgeError(result);
  }
  return result as ReturnType<BridgeCommandMap[C]>;
}

/** A failure that an intentional non-blocking invocation reports. */
export interface BridgeFailure {
  readonly command: keyof BridgeCommandMap;
  readonly error: unknown;
}

type BridgeFailureReporter = (failure: BridgeFailure) => void;

/** Reduce an unknown rejection value to a short, loggable description. */
function describeError(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  return JSON.stringify(error) ?? "unknown error";
}

const defaultFailureReporter: BridgeFailureReporter = ({ command, error }) => {
  // The desktop WebView console is collected by the Tauri devtools/runtime
  // logs. Non-blocking UI work has no component-local error surface, so this
  // is the observability boundary instead of a silent rejected promise.
  // The shared logger redacts absolute paths and keeps the structured shape
  // `docs/LOGGING.md` requires — a raw `console.error` bypassed both.
  logError("bridge command failed", "bridge_command_failed", {
    command,
    error: describeError(error),
  });
};

const bridgeFailureReporter: BridgeFailureReporter = defaultFailureReporter;

/** Report an IPC failure from a call whose UI intentionally degrades in place. */
export function reportBridgeFailure(command: keyof BridgeCommandMap, error: unknown): void {
  bridgeFailureReporter({ command, error });
}

/**
 * Start an IPC call whose result is intentionally irrelevant.
 *
 * This is the only fire-and-forget spelling: it records rejected calls instead
 * of relying on `void bridge.call(...)`, which discards an unregistered command
 * or transport failure without a trace.
 */
export function fireAndForget<C extends keyof BridgeCommandMap>(
  command: C,
  ...args: Parameters<BridgeCommandMap[C]>
): void {
  void bridgeCall(command, ...args).catch((error: unknown) => reportBridgeFailure(command, error));
}

/** The custom URI scheme that serves cover art (design §2.4).
 *  The desktop registers it and the CSP grants it to `img-src`/`media-src`
 *  only — never to scripts or fetches. */
export const COVER_SCHEME = "cover";

/** The display tier a cover URL asks the protocol for. `list` is the 128 px
 *  safe default; `detail` is the 512 px playlist preview; `original` is only
 *  for the immersive player (whose palette probe needs origin-clean pixels). */
export type CoverSize = "list" | "detail" | "original";

/** Bases `convertFileSrc` can produce for the cover scheme: macOS/Linux use
 *  `cover://localhost/…`, Windows/Android `http://cover.localhost/…`. */
const COVER_URL_PREFIXES = ["cover://", "http://cover.localhost/", "https://cover.localhost/"];

/**
 * Turn an opaque cover-asset key into a URL the WebView can load.
 *
 * This is deliberately the *only* place that composes an asset URL, next to the
 * only place that calls `invoke`/`listen`: no component has to know the scheme,
 * and the key stays opaque — it is the cover cache's `cv1-…` identifier, never a
 * filesystem path (the protocol re-validates it on the way in).
 *
 * The tier is appended **after** `convertFileSrc`, because that call
 * percent-encodes its path argument — a query composed before it would become
 * part of the key. The protocol defaults to `list`, so an omitted tier can
 * never accidentally request the original. Data/blob URLs (e2e fixtures) are
 * returned unchanged.
 */
export function assetUrl(key: string, size: CoverSize = "list"): string {
  const url = convertFileSrc(key, COVER_SCHEME);
  if (!COVER_URL_PREFIXES.some((prefix) => url.startsWith(prefix))) {
    return url;
  }
  return `${url}?s=${size}`;
}

/** Subscribe to an event stream, returning the de-registration handle. */
export async function subscribe<T>(
  event: string,
  handler: (payload: T) => void,
): Promise<UnlistenFn> {
  let active = true;
  try {
    const unlisten = await listen<T>(event, (eventPayload) => {
      if (active) handler(eventPayload.payload);
    });
    return () => {
      if (!active) return;
      active = false;
      // Tauri's disposer can reject asynchronously despite its void signature.
      void (async () => {
        try {
          await unlisten();
        } catch {
          logError("Native event unsubscription failed", event);
        }
      })();
    };
  } catch (error) {
    active = false;
    throw error;
  }
}

/**
 * Own a native event for the lifetime of a view. Disposal takes effect
 * immediately, even when native registration has not resolved yet.
 */
export function subscribeScoped<T>(
  event: string,
  handler: (payload: T) => void,
  onError: (error: unknown) => void = () => logError("Native event subscription failed", event),
  onRegistered?: () => void,
): UnlistenFn {
  let disposed = false;
  let stop: UnlistenFn | undefined;
  void subscribe<T>(event, (payload) => {
    if (!disposed) handler(payload);
  }).then(
    (unlisten) => {
      if (disposed) {
        unlisten();
        return;
      }
      stop = unlisten;
      onRegistered?.();
    },
    (error: unknown) => {
      if (!disposed) onError(error);
    },
  );
  return () => {
    if (disposed) return;
    disposed = true;
    stop?.();
  };
}

// Window-control facade (issue #76). Windows runs the main window with
// `decorations: false`, so the frontend draws its own caption buttons — and
// those buttons must reach the window plugin through this boundary like every
// other Tauri call (task 10.2). `getCurrentWindow()` is resolved lazily: the
// constructor reads `__TAURI_INTERNALS__.metadata`, which only exists inside
// the real WebView, so a module-level call would throw at import time in
// jsdom and the plain browser preview.
//
// `requestWindowClose` uses the window plugin's `close`, which routes through
// the shell's CloseRequested handler (tao posts WM_CLOSE on Windows) — the
// exact path the native caption took, so CloseBehavior decides identically.

/** Minimize the main window (Windows caption button). */
export function minimizeWindow(): Promise<void> {
  return getCurrentWindow().minimize();
}

/** Toggle maximize/restore (Windows caption button). */
export function toggleMaximizeWindow(): Promise<void> {
  return getCurrentWindow().toggleMaximize();
}

/** Request close through the CloseRequested → CloseBehavior native path. */
export function requestWindowClose(): Promise<void> {
  return getCurrentWindow().close();
}

/** Whether the window is currently maximized (drives the caption glyph). */
export function isWindowMaximized(): Promise<boolean> {
  return getCurrentWindow().isMaximized();
}

/** Subscribe to window resize events; resolves the de-registration handle. */
export function onWindowResized(handler: () => void): Promise<UnlistenFn> {
  return getCurrentWindow().listen("tauri://resize", handler);
}

/** A tiny typed facade used by the app's store layer. */
export const bridge = {
  call: bridgeCall,
  fireAndForget,
  assetUrl,
  minimizeWindow,
  toggleMaximizeWindow,
  requestWindowClose,
  isWindowMaximized,
  onWindowResized,
};

export type { UnlistenFn };
