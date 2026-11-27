import { listen } from "@tauri-apps/api/event";
import { expect, it, vi } from "vitest";

import { subscribeScoped } from "./index";

const event = "test://scoped";

it("ignores events after disposal and detaches a late native subscription once", async () => {
  let completeRegistration!: () => void;
  const registered = new Promise<void>((resolve) => {
    completeRegistration = resolve;
  });
  let emit!: () => void;
  const unlisten = vi.fn();
  vi.mocked(listen).mockImplementationOnce(async (name, handle) => {
    emit = () => handle({ event: name, id: 1, payload: undefined as never });
    await registered;
    return unlisten;
  });

  const handler = vi.fn();
  const stop = subscribeScoped(event, handler);
  emit();
  expect(handler).toHaveBeenCalledTimes(1);

  stop();
  emit();
  expect(handler).toHaveBeenCalledTimes(1);
  expect(unlisten).not.toHaveBeenCalled();
  completeRegistration();
  await vi.waitFor(() => expect(unlisten).toHaveBeenCalledTimes(1));
  stop();
  expect(unlisten).toHaveBeenCalledTimes(1);
});

it("reports a registration error while its view is still active", async () => {
  const error = new Error("registration failed");
  vi.mocked(listen).mockRejectedValueOnce(error);
  const onError = vi.fn();
  const stop = subscribeScoped(event, vi.fn(), onError);
  await vi.waitFor(() => expect(onError).toHaveBeenCalledWith(error));
  stop();
});

it("handles a rejected native teardown without exposing its payload", async () => {
  const unlisten = vi.fn().mockRejectedValue(new Error("private native details"));
  vi.mocked(listen).mockResolvedValueOnce(unlisten);
  const errorLog = vi.spyOn(console, "error").mockImplementation(() => {});
  try {
    const stop = subscribeScoped(event, vi.fn());
    stop();
    await vi.waitFor(() => expect(errorLog).toHaveBeenCalledTimes(1));
    expect(unlisten).toHaveBeenCalledTimes(1);
    expect(errorLog).toHaveBeenCalledWith(
      expect.stringContaining("Native event unsubscription failed"),
    );
    expect(errorLog).not.toHaveBeenCalledWith(expect.stringContaining("private native details"));
  } finally {
    errorLog.mockRestore();
  }
});

it("does not remove a replacement listener when an older view disposes before registration completes", () => {
  const oldHandler = vi.fn();
  const newHandler = vi.fn();
  const stopOld = subscribeScoped(event, oldHandler);
  stopOld();
  const stopNew = subscribeScoped(event, newHandler);
  return vi
    .waitFor(() => {
      // @ts-expect-error -- supplied by the shared Tauri test double
      globalThis.__echoTest.emit(event, "current");
      expect(oldHandler).not.toHaveBeenCalled();
      expect(newHandler).toHaveBeenCalledWith("current");
    })
    .finally(stopNew);
});
