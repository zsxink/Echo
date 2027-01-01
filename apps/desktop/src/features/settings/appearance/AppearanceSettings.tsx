/** Built-in theme selection using the prototype preview cards and the shared appearance state. */

import { useMemo, useState, type CSSProperties, type KeyboardEvent } from "react";

import { calculateThemeTokens, type ThemePaletteVariant } from "../../../styles/themeTokens";
import { BUILT_IN_THEME_LIST, type BuiltInThemeDefinition, type ThemeId } from "../themes";
import { useAppearance } from "./appearanceContext";

function previewStyle(
  theme: BuiltInThemeDefinition,
  backgroundStyle: ThemePaletteVariant,
): CSSProperties {
  const tokens = calculateThemeTokens(theme, backgroundStyle);
  return {
    "--player-background": tokens["--player-background"],
    "--player-glow": tokens["--player-glow"],
    "--player-tint": tokens["--player-tint"],
    "--player-preview-on": tokens["--player-on"],
    "--preview-art-start": tokens["--player-glow"],
    "--preview-art-mid": tokens["--player-tint"],
    "--preview-art-end": tokens["--player-accent-strong"],
  } as CSSProperties;
}

function ThemePreview({
  theme,
  backgroundStyle,
  playing,
}: {
  readonly theme: BuiltInThemeDefinition;
  readonly backgroundStyle: ThemePaletteVariant;
  readonly playing: boolean;
}) {
  const artwork = theme.immersive.artwork;
  const playingPercent = Math.round(artwork.playbackScale.playing * 100);
  const pausedPercent = Math.round(artwork.playbackScale.paused * 100);

  return (
    <div className="theme-preview-stage" aria-hidden="true">
      {artwork.kind === "vinyl" ? (
        <div className="theme-mini-vinyl" />
      ) : (
        <div className="theme-mini-square-wrap">
          <div
            className="theme-mini-square"
            style={{ borderRadius: `${artwork.cornerRadiusPx}px` }}
          />
        </div>
      )}
      <span className="theme-preview-caption">
        {artwork.kind === "vinyl"
          ? `${backgroundStyle === "light" ? "素白" : "深邃"} · 经典黑胶`
          : playing
            ? `播放中 · ${playingPercent}%`
            : `暂停/停止 · ${pausedPercent}%`}
      </span>
    </div>
  );
}

function themeDescription(theme: BuiltInThemeDefinition): string {
  const artwork = theme.immersive.artwork;
  return artwork.kind === "vinyl"
    ? "跟随封面的浅色背景与经典黑胶，唱臂落下开始转动"
    : `${artwork.cornerRadiusPx}px 圆角方形封面，随播放律动`;
}

export function AppearanceSettings() {
  const { selectedThemeId, immersiveBackgroundStyle, selectTheme } = useAppearance();
  const [previewPlaying, setPreviewPlaying] = useState(false);
  const styles = useMemo(
    () =>
      new Map(
        BUILT_IN_THEME_LIST.map((theme) => [
          theme.id,
          previewStyle(theme, immersiveBackgroundStyle),
        ]),
      ),
    [immersiveBackgroundStyle],
  );

  function chooseTheme(themeId: ThemeId) {
    void selectTheme(themeId);
  }

  function handleKeyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const current = BUILT_IN_THEME_LIST[index];
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      chooseTheme(current.id);
      return;
    }

    let nextIndex: number | null = null;
    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      nextIndex = (index + 1) % BUILT_IN_THEME_LIST.length;
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      nextIndex = (index - 1 + BUILT_IN_THEME_LIST.length) % BUILT_IN_THEME_LIST.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = BUILT_IN_THEME_LIST.length - 1;
    }
    if (nextIndex === null) return;

    event.preventDefault();
    const next = BUILT_IN_THEME_LIST[nextIndex];
    document.getElementById(`theme-option-${next.id}`)?.focus();
    chooseTheme(next.id);
  }

  return (
    <>
      <header className="settings-module-head">
        <h2>外观</h2>
        <p>选择喜欢的播放界面风格，主题保存在本机，不会改变你的音乐库。</p>
      </header>
      <div className="theme-choices" role="radiogroup" aria-label="选择主题">
        {BUILT_IN_THEME_LIST.map((theme, index) => {
          const selected = selectedThemeId === theme.id;
          const isSquare = theme.immersive.artwork.kind === "square";
          const playing = isSquare && previewPlaying;
          return (
            <div className="theme-choice" key={theme.id}>
              <button
                id={`theme-option-${theme.id}`}
                type="button"
                className="theme-card"
                role="radio"
                aria-checked={selected}
                tabIndex={selected ? 0 : -1}
                data-echo-theme-option={theme.id}
                data-preview-playing={isSquare ? playing : true}
                style={styles.get(theme.id)}
                onClick={() => chooseTheme(theme.id)}
                onKeyDown={(event) => handleKeyDown(event, index)}
              >
                <ThemePreview
                  theme={theme}
                  backgroundStyle={immersiveBackgroundStyle}
                  playing={playing}
                />
                <div className="theme-card-foot">
                  <strong>{theme.name}</strong>
                  {selected ? <span className="pill pill-accent">当前主题</span> : null}
                </div>
                <p className="theme-card-desc">{themeDescription(theme)}</p>
              </button>
              {isSquare ? (
                <button
                  type="button"
                  className="btn btn-sm theme-preview-toggle"
                  aria-pressed={previewPlaying}
                  onClick={() => setPreviewPlaying((current) => !current)}
                >
                  {previewPlaying ? "预览暂停态" : "预览播放态"}
                </button>
              ) : null}
            </div>
          );
        })}
      </div>
    </>
  );
}
