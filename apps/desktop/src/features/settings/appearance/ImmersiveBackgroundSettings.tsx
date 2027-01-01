import type { KeyboardEvent } from "react";

import type { ImmersiveBackgroundStyle } from "../../../ipc/ipc-types.generated";
import { useAppearance } from "./appearanceContext";

const BACKGROUND_STYLES = [
  { id: "light", label: "素白" },
  { id: "dark", label: "深邃" },
] as const satisfies readonly { id: ImmersiveBackgroundStyle; label: string }[];

function nextStyleIndex(event: KeyboardEvent<HTMLButtonElement>, current: number): number | null {
  if (event.key === "ArrowRight" || event.key === "ArrowDown") {
    return (current + 1) % BACKGROUND_STYLES.length;
  }
  if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
    return (current - 1 + BACKGROUND_STYLES.length) % BACKGROUND_STYLES.length;
  }
  if (event.key === "Home") return 0;
  if (event.key === "End") return BACKGROUND_STYLES.length - 1;
  return null;
}

export function ImmersiveBackgroundSettings() {
  const { immersiveBackgroundStyle, setImmersiveBackgroundStyle } = useAppearance();

  function choose(style: ImmersiveBackgroundStyle) {
    void setImmersiveBackgroundStyle(style);
  }

  function handleKeyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      choose(BACKGROUND_STYLES[index].id);
      return;
    }
    const nextIndex = nextStyleIndex(event, index);
    if (nextIndex === null) return;
    event.preventDefault();
    const next = BACKGROUND_STYLES[nextIndex];
    document.getElementById(`immersive-background-${next.id}`)?.focus();
    choose(next.id);
  }

  return (
    <section className="group-card" aria-labelledby="immersive-player-pref-title">
      <header className="group-card-title">
        <div>
          <h3 id="immersive-player-pref-title">沉浸式播放器</h3>
          <p>背景风格保存在本机，独立于主题选择，不是主题编辑；两套内置主题默认均为素白。</p>
        </div>
      </header>
      <div className="setting-row immersive-background-setting">
        <div className="setting-copy">
          <strong>背景风格</strong>
          <span className="setting-help">
            素白使用跟随封面的浅色背景；深邃使用跟随封面的深色背景。
          </span>
        </div>
        <div
          className="segmented immersive-background-choices"
          role="radiogroup"
          aria-label="沉浸式播放器背景风格"
        >
          {BACKGROUND_STYLES.map((style, index) => {
            const selected = immersiveBackgroundStyle === style.id;
            return (
              <button
                key={style.id}
                id={`immersive-background-${style.id}`}
                type="button"
                role="radio"
                className="immersive-style-choice"
                aria-checked={selected}
                tabIndex={selected ? 0 : -1}
                data-immersive-style={style.id}
                onClick={() => choose(style.id)}
                onKeyDown={(event) => handleKeyDown(event, index)}
              >
                {style.label}
              </button>
            );
          })}
        </div>
      </div>
    </section>
  );
}
