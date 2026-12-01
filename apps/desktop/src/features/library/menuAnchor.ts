/**
 * 单曲菜单的锚点与触发归属 (shared single-song menu state).
 *
 * 三个列表宿主（全部歌曲 / 歌单详情 / 歌手·专辑目录）都渲染同一张
 * `.song-menu`，因此「菜单开在谁身上、哪个入口点开的」这件事的语义也必须
 * 只有一份实现：
 *
 *  - 菜单的目标是「一首歌 + 一个锚点」；
 *  - 归属（trigger）由 `useMenuTrigger` 按 song id 记录，不依赖 DOM 节点
 *    身份（窗口化会把行重建出来）；
 *  - 再次按同一个入口会 **关闭** 菜单，按另一个入口则 **切换** 到那一个。
 *
 * 这三件事曾经逐字复制在三个宿主里（issue #33 的修复被复制了三份）。现在
 * 它们由本模块提供，宿主只负责把 `song` 与 `anchor` 交进来。
 */

import { useCallback, useMemo, useState } from "react";

import type { SongView } from "../../ipc/ipc-types.generated";
import type { MenuAnchor } from "./SongMenu";
import { useMenuTrigger, type MenuTriggerBinding } from "./menuTrigger";

/** 菜单打开的目标：一首歌与它自己的锚点。 */
export interface SongMenuTarget {
  readonly song: SongView;
  readonly anchor: MenuAnchor;
}

/**
 * 一次按压的入口归属：`.song-more` 控件传 `control: true`，行的 contextmenu
 * 传 `control: false`。两者是不同的入口，所以在同一首歌上切换入口是「打开」
 * 而不是「关闭」。
 */
export interface SongMenuEntry {
  readonly songId: string;
  readonly control: boolean;
}

export interface SongMenuAnchorController {
  /** 当前打开的菜单目标；`null` 表示没有菜单。 */
  readonly menuFor: SongMenuTarget | null;
  /** 菜单的触发归属，供 `SongMenu` 的 `triggerRef` 使用。 */
  readonly trigger: MenuTriggerBinding;
  /**
   * 打开或关闭菜单。带 `entry` 时按「同一入口再按一次即关闭」的规则裁决，
   * 不带 `entry`（例如外部关闭）时直接落盘。
   */
  readonly setMenuFor: (next: SongMenuTarget | null, entry?: SongMenuEntry | null) => void;
}

/**
 * 单曲菜单的共享状态机。
 *
 * 宿主只需要持有它，并把 `menuFor` 交给 `SongMenu`、`trigger` 交给
 * `SongMenu` 的 `triggerRef`。
 */
export function useSongMenuAnchor(): SongMenuAnchorController {
  const [menuFor, setMenuForRaw] = useState<SongMenuTarget | null>(null);
  const trigger = useMenuTrigger();

  const setMenuFor = useCallback(
    (next: SongMenuTarget | null, entry: SongMenuEntry | null = null) => {
      if (next && entry) {
        // 「同一个入口」是 `entry` 与屏幕上那张菜单的事实，绝不是 DOM 节点
        // 的事实——窗口化会在两次按压之间把行换掉（fix-queue-trigger-toggle）。
        const open = menuFor;
        if (open && open.song.id === entry.songId && trigger.isControl === entry.control) {
          setMenuForRaw(null);
          trigger.clear();
          return;
        }
        trigger.record(entry.songId, entry.control);
      } else {
        trigger.clear();
      }
      setMenuForRaw(next);
    },
    [menuFor, trigger],
  );

  return useMemo(() => ({ menuFor, trigger, setMenuFor }), [menuFor, setMenuFor, trigger]);
}
