import { useId, useRef } from "react";

import { OverlayTier, useFocusTrap, useOverlay } from "../../app/overlays";

/** Blocking confirmation in the prototype's highest modal layer. */
export function ConfirmationDialog(props: {
  readonly title: string;
  readonly description: string;
  readonly confirmLabel: string;
  readonly onConfirm: () => void;
  readonly onCancel: () => void;
  readonly cancelLabel?: string;
  readonly testId?: string;
}) {
  const ref = useRef<HTMLElement>(null);
  const titleId = useId();
  const descriptionId = useId();
  useOverlay({ tier: OverlayTier.BlockingDialog, onClose: props.onCancel, containerRef: ref });
  useFocusTrap(ref);

  return (
    <section className="modal-layer confirm-layer" data-testid={props.testId} ref={ref}>
      <div
        className="confirm-panel modal-pop"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descriptionId}
      >
        <h2 id={titleId}>{props.title}</h2>
        <p className="dialog-body-text" id={descriptionId}>
          {props.description}
        </p>
        <div className="confirm-actions">
          <button type="button" className="btn" onClick={props.onCancel}>
            {props.cancelLabel ?? "取消"}
          </button>
          <button type="button" className="btn btn-danger-solid" onClick={props.onConfirm}>
            {props.confirmLabel}
          </button>
        </div>
      </div>
    </section>
  );
}
