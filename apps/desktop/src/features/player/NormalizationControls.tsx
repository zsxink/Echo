import { useEffect } from "react";
import type { NormalizationSnapshotDto, NormalizationStatus } from "../../ipc/ipc-types.generated";
import { normalizationStore, useNormalization } from "./normalizationStore";

const STATUS_TEXT: Record<NormalizationStatus, string> = {
  disabled: "已关闭 · 播放保持原始音量",
  noTags: "当前曲目无可用响度标签 · 不调整音量",
  applied: "已按文件内标签调整音量",
  clampedByPeak: "为避免削波已限制提升",
  limitedByCap: "标签无峰值信息，提升已限制并由峰值保护承接",
};

function statusText(state: NormalizationSnapshotDto): string {
  const text = STATUS_TEXT[state.runtime.status];
  if (state.runtime.reason) return `${text} · ${state.runtime.reason}`;
  if (state.runtime.status === "applied" || state.runtime.status === "clampedByPeak") {
    return `${text} · ${state.runtime.gainDb.toFixed(1)} dB`;
  }
  return text;
}

function formatGain(gainDb: number): string {
  return `${gainDb >= 0 ? "+" : ""}${gainDb.toFixed(1)} dB`;
}

export function NormalizationControls() {
  const { snapshot, readStatus, saving, error } = useNormalization();
  const loading = readStatus === "idle" || readStatus === "loading";
  const disabled = readStatus !== "ready" || snapshot === null || saving;

  useEffect(() => {
    void normalizationStore.refresh();
  }, []);

  return (
    <section
      id="normalization-settings"
      className="group-card normalization-settings"
      data-testid="normalization-controls"
      aria-labelledby="normalization-title"
      aria-busy={loading || saving}
    >
      <header className="group-card-title">
        <div>
          <h3 id="normalization-title">音量归一化</h3>
          <p>根据文件中已有的响度标签调整音量，带峰值保护。</p>
        </div>
      </header>
      <div className="setting-row">
        <div className="setting-copy">
          <strong>启用音量归一化</strong>
          <span className="setting-help" id="normalization-enable-help">
            读取文件中已有的 ReplayGain / R128 标签调整曲目音量；采用 sample-peak
            保护，不测量节目响度。归一化设置独立于音效预设。
          </span>
        </div>
        <button
          type="button"
          className="switch"
          role="switch"
          aria-label="启用音量归一化"
          aria-describedby="normalization-enable-help"
          aria-checked={snapshot?.preference.enabled ?? false}
          disabled={disabled}
          onClick={() =>
            void normalizationStore.update({ enabled: !(snapshot?.preference.enabled ?? false) })
          }
        />
      </div>
      <div className="setting-row">
        <div className="setting-copy">
          <strong>归一化依据</strong>
          <span className="setting-help">单曲逐首平衡响度；专辑保留同一专辑内的动态差异。</span>
        </div>
        <select
          id="normalization-mode"
          className="field-input normalization-mode"
          aria-label="归一化依据"
          value={snapshot?.preference.mode ?? "track"}
          disabled={disabled}
          onChange={(event) =>
            void normalizationStore.update({
              mode: event.target.value === "album" ? "album" : "track",
            })
          }
        >
          <option value="track">单曲</option>
          <option value="album">专辑</option>
        </select>
      </div>
      <div className="setting-row normalization-preamp-row">
        <div className="setting-copy normalization-preamp-heading">
          <strong>前置增益</strong>
          <output
            className="normalization-preamp-value"
            id="normalization-preamp-value"
            htmlFor="normalization-preamp"
          >
            {formatGain(snapshot?.preference.preampDb ?? 0)}
          </output>
        </div>
        <div className="normalization-range-row">
          <span className="setting-help">-12</span>
          <input
            id="normalization-preamp"
            type="range"
            min={-12}
            max={12}
            step={0.5}
            value={snapshot?.preference.preampDb ?? 0}
            aria-label="归一化前置增益"
            aria-describedby="normalization-preamp-value"
            disabled={disabled}
            onChange={(event) =>
              void normalizationStore.update({ preampDb: Number(event.target.value) })
            }
          />
          <span className="setting-help">+12</span>
        </div>
      </div>
      <div className="normalization-feedback">
        {loading ? (
          <p className="normalization-status" role="status" data-testid="normalization-status">
            正在读取偏好…
          </p>
        ) : null}
        {readStatus === "ready" && snapshot ? (
          snapshot.recoveryReason ? (
            <div
              className="normalization-recovery"
              role="status"
              data-testid="normalization-status"
            >
              <strong>偏好读取失败 · 已恢复为关闭，原数据已保留</strong>
              <p className="setting-help">原始偏好数据未被覆盖，修复后可重新开启。</p>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void normalizationStore.refresh()}
              >
                重试
              </button>
            </div>
          ) : (
            <p className="normalization-status" role="status" data-testid="normalization-status">
              {saving ? "正在保存偏好…" : statusText(snapshot)}
            </p>
          )
        ) : null}
        {error ? (
          <p className="normalization-error" role="alert">
            {error === "read" ? "读取音量归一化偏好失败，请重试。" : "未能保存偏好，请重试。"}
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void normalizationStore.retry()}
            >
              重试
            </button>
          </p>
        ) : null}
      </div>
    </section>
  );
}
