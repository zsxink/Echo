/** The main window's snapshot stream. WebKit can deliver intervening position
 * ticks as literal numeric calls. A full native event establishes the content
 * for each subscription and every state, metadata or queue change. */
import { PLAYER_SNAPSHOT_EVENT, type UiPlayerSnapshot } from "../ipc/ipc-types.generated";
import { subscribe, type UnlistenFn } from "./index";

type PositionTick = (tick: readonly [revision: number, seconds: number]) => void;
const renderer = window as Window & { __echoPlaybackPosition?: PositionTick };
const listeners = new Set<PositionTick>();

const deliver: PositionTick = (tick) => {
  for (const listener of listeners) listener(tick);
};

export async function subscribePlaybackSnapshots(
  publish: (snapshot: UiPlayerSnapshot) => void,
): Promise<UnlistenFn> {
  let baseline: UiPlayerSnapshot | undefined;
  const stop = await subscribe<UiPlayerSnapshot>(PLAYER_SNAPSHOT_EVENT, (frame) => {
    baseline = frame;
    publish(frame);
  });
  const receive: PositionTick = ([revision, position]) => {
    if (
      baseline?.state === "playing" &&
      baseline.queueRevision === revision &&
      Number.isFinite(position) &&
      position >= 0
    ) {
      publish({ ...baseline, position });
    }
  };
  listeners.add(receive);
  renderer.__echoPlaybackPosition = deliver;
  return () => {
    listeners.delete(receive);
    if (!listeners.size && renderer.__echoPlaybackPosition === deliver) {
      delete renderer.__echoPlaybackPosition;
    }
    stop();
  };
}
