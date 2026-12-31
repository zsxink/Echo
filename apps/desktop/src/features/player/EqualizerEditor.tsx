import { useState, type KeyboardEvent } from "react";
import type { EqCurve } from "../../ipc/ipc-types.generated";
import { NEUTRAL_CURVE } from "./eqCurve";

const FREQUENCIES = [31.25, 62.5, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
const LABELS = ["31.25", "62.5", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];

export interface ResponsePoint {
  readonly frequencyHz: number;
  readonly gainDb: number;
}

function rangeKey(
  event: KeyboardEvent<HTMLInputElement>,
  value: number,
  minimum: number,
  maximum: number,
  update: (value: number) => void,
) {
  const next =
    event.key === "ArrowUp"
      ? value + 0.5
      : event.key === "ArrowDown"
        ? value - 0.5
        : event.key === "Home"
          ? minimum
          : event.key === "End"
            ? maximum
            : null;
  if (next === null) return;
  event.preventDefault();
  update(Math.max(minimum, Math.min(maximum, next)));
}

export function EqualizerEditor({
  curve,
  activeBands,
  processingRate,
  responseRate,
  points,
  reference,
  actualPreamp,
  spatial,
  onEdit,
  onSave,
  onReset,
  canSave,
  saveNotice,
}: {
  readonly curve: EqCurve;
  readonly activeBands: readonly boolean[];
  readonly processingRate: number | null;
  readonly responseRate: number | null;
  readonly points: readonly ResponsePoint[];
  readonly reference: boolean;
  readonly actualPreamp: number | null;
  readonly spatial: boolean;
  readonly onEdit: (curve: EqCurve) => void;
  readonly onSave: (name: string) => Promise<void>;
  readonly onReset: () => void;
  readonly canSave: boolean;
  readonly saveNotice?: string;
}) {
  const displayCurve = spatial ? NEUTRAL_CURVE : curve;
  function band(index: number, value: number) {
    const gainsDb = [...displayCurve.gainsDb];
    gainsDb[index] = value;
    onEdit({ ...displayCurve, gainsDb });
  }
  // Coordinates only: the backend supplies the composite digital filter response.
  const finitePoints = points.filter(
    (point) => point.frequencyHz > 0 && Number.isFinite(point.gainDb),
  );
  const minimum = Math.min(-18, ...finitePoints.map((point) => point.gainDb));
  const maximum = Math.max(12, ...finitePoints.map((point) => point.gainDb));
  const lastFrequency = Math.max(20000, ...finitePoints.map((point) => point.frequencyHz));
  const y = (gain: number) => 15 + ((maximum - gain) / (maximum - minimum)) * 70;
  const path = finitePoints
    .map(
      (point, index) =>
        `${index ? "L" : "M"}${((Math.log(Math.max(20, point.frequencyHz) / 20) / Math.log(lastFrequency / 20)) * 520).toFixed(2)},${y(point.gainDb).toFixed(2)}`,
    )
    .join(" ");
  const [presetName, setPresetName] = useState("");
  const confirmedPreamp = reference || spatial ? null : actualPreamp;
  const protectedGain =
    confirmedPreamp !== null && confirmedPreamp < displayCurve.requestedPreampDb;
  const responseLabel = reference ? "参考均衡器响应" : "含实际前置增益的均衡器响应曲线";
  return (
    <div className="equalizer-editor">
      {spatial ? (
        <p className="effects-note">当前为空间感增强。编辑均衡器将替换空间处理。</p>
      ) : null}
      <figure className="fx-curve">
        {spatial ? (
          <p className="effects-note">空间处理不以均衡器频响表示。</p>
        ) : points.length ? (
          <svg viewBox="0 0 520 100" role="img" aria-label={responseLabel}>
            <path d="M0 15H520M0 50H520M0 85H520" className="gridline" />
            <path d={path} className="response-line" />
          </svg>
        ) : (
          <p className="effects-note">等待处理环境与响应数据。</p>
        )}
        {!spatial ? (
          <div className="fx-curve-axis" aria-hidden="true">
            <span>低频</span>
            <span>中频</span>
            <span>高频</span>
          </div>
        ) : null}
      </figure>
      {!spatial && points.length ? (
        <p className="effects-note">
          {reference ? "参考响应" : "实际响应"}
          {responseRate ? ` · ${responseRate.toLocaleString("en-US")} Hz` : " · 采样率待确认"}
          {reference ? " · 尚未确认生效" : ""}
        </p>
      ) : null}
      <div className="fx-bands" role="group" aria-label="十段均衡器">
        {FREQUENCIES.map((frequency, index) => {
          const active = activeBands[index] === true;
          const disabledReason = processingRate
            ? `${frequency} Hz 超出当前处理采样率的有效范围，参数已保留`
            : "等待实际处理环境确认";
          return (
            <div className="fx-band" key={frequency}>
              <label htmlFor={`eq-band-${index}`}>{LABELS[index]}</label>
              <input
                id={`eq-band-${index}`}
                type="range"
                min={-12}
                max={12}
                step={0.5}
                value={displayCurve.gainsDb[index]}
                disabled={!active}
                aria-label={`${frequency} Hz 增益`}
                aria-valuetext={`${displayCurve.gainsDb[index]} dB`}
                aria-describedby={!active ? `eq-reason-${index}` : undefined}
                onChange={(event) => band(index, Number(event.target.value))}
                onKeyDown={(event) =>
                  rangeKey(event, displayCurve.gainsDb[index], -12, 12, (value) =>
                    band(index, value),
                  )
                }
              />
              <output className="fx-band-value" htmlFor={`eq-band-${index}`}>
                {displayCurve.gainsDb[index].toFixed(1)}
              </output>
              {!active ? (
                <span id={`eq-reason-${index}`} className="sr-only">
                  {disabledReason}
                </span>
              ) : null}
            </div>
          );
        })}
      </div>
      <fieldset className="fx-preamp-box">
        <legend className="sr-only">前置增益设置</legend>
        <div className="fx-preamp-top">
          <div className="eq-preamp-modes segmented" role="group" aria-label="前置增益模式">
            {(["auto", "manual"] as const).map((mode) => (
              <button
                key={mode}
                type="button"
                className={displayCurve.preampMode === mode ? "active" : undefined}
                aria-pressed={displayCurve.preampMode === mode}
                onClick={() => onEdit({ ...displayCurve, preampMode: mode })}
              >
                {mode === "auto" ? "自动" : "手动"}
              </button>
            ))}
          </div>
          <output className="eq-preamp-output" htmlFor="eq-preamp">
            {displayCurve.requestedPreampDb.toFixed(1)} dB
          </output>
        </div>
        <div className="fx-preamp-range">
          <label className="eq-preamp-label" htmlFor="eq-preamp">
            手动请求
          </label>
          <input
            id="eq-preamp"
            type="range"
            min={-12}
            max={0}
            step={0.5}
            value={displayCurve.requestedPreampDb}
            aria-label="前置增益"
            aria-valuetext={`${displayCurve.requestedPreampDb} dB，手动请求${displayCurve.preampMode === "auto" ? "，调整后切换为手动" : ""}`}
            onChange={(event) =>
              onEdit({
                ...displayCurve,
                preampMode: "manual",
                requestedPreampDb: Number(event.target.value),
              })
            }
          />
          <button className="btn btn-sm btn-ghost eq-reset" type="button" onClick={onReset}>
            重置
          </button>
        </div>
      </fieldset>
      <p className="effects-note" aria-live="polite">
        已确认实际前置增益：
        {confirmedPreamp === null ? "待确认" : `${confirmedPreamp.toFixed(3)} dB`}
        {protectedGain
          ? displayCurve.preampMode === "manual"
            ? " · 峰值保护已限制手动请求，实际衰减可超出滑块范围。"
            : " · 自动保护已为整条链保留峰值余量。"
          : ""}
      </p>
      <div className="fx-save-row">
        <input
          type="text"
          className="field-input"
          maxLength={40}
          aria-label="自定义音效名称"
          placeholder="为当前曲线命名"
          value={presetName}
          onChange={(event) => setPresetName(event.target.value)}
        />
        <button
          type="button"
          className="btn btn-primary"
          disabled={!canSave || spatial || !presetName.trim()}
          onClick={() => {
            void onSave(presetName.trim())
              .then(() => setPresetName(""))
              .catch(() => undefined);
          }}
        >
          保存音效
        </button>
      </div>
      <p className="effects-note" role="status" aria-live="polite">
        {saveNotice ??
          (reference
            ? "选择预设后可直接试听，也可调整频段再保存。"
            : `选择预设后可直接试听，也可调整频段再保存。${protectedGain ? "自动保护已为整条链保留峰值余量。" : ""}`)}
      </p>
    </div>
  );
}
