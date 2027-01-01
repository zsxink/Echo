import { useRef, type RefObject } from "react";
import { createPortal } from "react-dom";

import { Icon } from "../../app/Icon";
import { OverlayTier, useFocusTrap, useOverlay } from "../../app/overlays";
import { LanSyncSettings } from "./LanSyncSettings";
import { ObjectStoreSyncSettings } from "./ObjectStoreSyncSettings";

export type SyncDetailKind = "lan" | "object-store";

const DETAILS = {
  lan: {
    title: "局域网同步详情",
    closeLabel: "关闭局域网同步详情",
    description: "管理主机或加入设备、配对、传输与冲突处理。",
    icon: "wifi",
  },
  "object-store": {
    title: "对象存储同步详情",
    closeLabel: "关闭对象存储同步详情",
    description: "管理端点配置、同步轮次、冲突、修复与空间盘点。",
    icon: "cloud",
  },
} as const;

export function SyncDetailDialog({
  kind,
  libraryRoot,
  libraryRootPath,
  triggerRef,
  onClose,
}: {
  readonly kind: SyncDetailKind;
  readonly libraryRoot?: string;
  readonly libraryRootPath?: string;
  readonly triggerRef: RefObject<HTMLButtonElement>;
  readonly onClose: () => void;
}) {
  const container = useRef<HTMLElement>(null);
  const detail = DETAILS[kind];
  useOverlay({
    tier: OverlayTier.Picker,
    onClose,
    containerRef: container,
    triggerRef,
  });
  useFocusTrap(container);

  return createPortal(
    <section className="modal-layer sub-layer" data-testid="sync-detail-layer" ref={container}>
      <div
        id="sync-detail-dialog"
        className="submodal-panel modal-pop sync-detail-panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="sync-detail-title"
        aria-describedby="sync-detail-description"
      >
        <div className="submodal-head">
          <span className="submodal-icon" aria-hidden="true">
            <Icon name={detail.icon} />
          </span>
          <div className="submodal-title-block">
            <div className="submodal-title-line">
              <h2 id="sync-detail-title">{detail.title}</h2>
            </div>
            <p className="submodal-sub" id="sync-detail-description">
              {detail.description}
            </p>
          </div>
          <button
            type="button"
            className="settings-close sync-detail-close"
            aria-label={detail.closeLabel}
            onClick={onClose}
          >
            <Icon name="close" />
          </button>
        </div>
        <div className="submodal-body">
          {kind === "lan" ? (
            <LanSyncSettings libraryRoot={libraryRoot} libraryRootPath={libraryRootPath} />
          ) : (
            <ObjectStoreSyncSettings libraryRoot={libraryRoot} />
          )}
        </div>
      </div>
    </section>,
    document.body,
  );
}
