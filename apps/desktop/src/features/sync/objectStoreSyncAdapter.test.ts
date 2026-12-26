import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { describe, expect, it, vi } from "vitest";

import {
  OBJECT_STORE_SYNC_STATUS_EVENT,
  type ObjectStoreConfigureRequest,
  type ObjectStoreSyncStatusDto,
} from "../../ipc/ipc-types.generated";
import { objectStoreSyncAdapter } from "./objectStoreSyncAdapter";
import {
  makeCleanupReport,
  makeConfirm,
  makeInventory,
  makePreview,
  makeRepairInspection,
  makeStatus,
  sampleDigest,
} from "./objectStoreSyncTestFixtures";

const echoTest = (
  globalThis as unknown as {
    __echoTest: {
      setInvoke(command: string, value: unknown): void;
      emit(event: string, payload: unknown): void;
    };
  }
).__echoTest;

describe("objectStoreSyncAdapter", () => {
  it("calls typed object-store commands with camelCase payloads", async () => {
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockClear();
    echoTest.setInvoke("object_store_sync_status", makeStatus());
    echoTest.setInvoke("object_store_sync_preview", makePreview());
    echoTest.setInvoke("object_store_sync_preview_confirm", makeConfirm());
    echoTest.setInvoke("object_store_sync_identity_resolve", {
      outcome: {
        kind: "completed",
        messageKey: "objectStoreSync.identity.resolved",
        retryable: false,
      },
      resolved: 1,
      remaining: 0,
    });
    echoTest.setInvoke("object_store_sync_repair_inspect", makeRepairInspection());
    echoTest.setInvoke("object_store_sync_inventory", makeInventory());
    echoTest.setInvoke("object_store_sync_inventory_cleanup", makeCleanupReport());

    const status = await objectStoreSyncAdapter.status();
    expect(status.syncState).toBe("complete");
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_status", {});

    const preview = await objectStoreSyncAdapter.preview({
      provenance: "unverified_backup",
      availableBytes: 1234,
    });
    expect(preview.previewId).toBe("preview-1");
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_preview", {
      provenance: "unverified_backup",
      availableBytes: 1234,
    });

    await objectStoreSyncAdapter.previewConfirm("preview-1");
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_preview_confirm", {
      previewId: "preview-1",
    });

    await objectStoreSyncAdapter.identityResolve("identity-preview", [
      { kind: "select", localSongId: "song-1", sharedSongId: "shared-2" },
    ]);
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_identity_resolve", {
      previewId: "identity-preview",
      choices: [{ kind: "select", localSongId: "song-1", sharedSongId: "shared-2" }],
    });

    await objectStoreSyncAdapter.repairInspect({
      kind: "digest",
      digest: sampleDigest,
      byteLen: 10,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_repair_inspect", {
      target: { kind: "digest", digest: sampleDigest, byteLen: 10 },
    });

    await objectStoreSyncAdapter.inventory();
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_inventory", {});

    await objectStoreSyncAdapter.inventoryCleanup(
      "inv-1",
      { kind: "keys", keys: ["candidate-1"] },
      true,
    );
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_inventory_cleanup", {
      previewId: "inv-1",
      selection: { kind: "keys", keys: ["candidate-1"] },
      confirm: true,
    });
  });

  it("passes the configuration request as a nested request object and returns redacted status", async () => {
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockClear();
    const request: ObjectStoreConfigureRequest = {
      origin: "https://s3.example.com",
      region: "us-east-1",
      bucket: "echo",
      prefix: "library",
      addressing: "path",
      syncAccessKeyId: "sync-access",
      syncSecretAccessKey: "sync-bridge-secret",
      maintenanceAccessKeyId: "maint-access",
      maintenanceSecretAccessKey: "maint-bridge-secret",
      enable: true,
    };
    echoTest.setInvoke("object_store_sync_configure", makeStatus());

    const result = await objectStoreSyncAdapter.configure(request);
    expect(invokeMock).toHaveBeenLastCalledWith("object_store_sync_configure", { request });
    expect(JSON.stringify(result)).not.toContain("sync-bridge-secret");
    expect(JSON.stringify(result)).not.toContain("maint-bridge-secret");
  });

  it("subscribes to the object-store status event and releases the listener on unsubscribe", async () => {
    const listenMock = vi.mocked(listen);
    listenMock.mockClear();
    const handler = vi.fn<(status: ObjectStoreSyncStatusDto) => void>();
    const onError = vi.fn();

    const stop = objectStoreSyncAdapter.subscribeStatus(handler, onError);
    await Promise.resolve();
    await Promise.resolve();
    expect(listenMock).toHaveBeenCalledWith(OBJECT_STORE_SYNC_STATUS_EVENT, expect.any(Function));

    const pushed = makeStatus({ syncState: "waiting", phase: "pending" });
    echoTest.emit(OBJECT_STORE_SYNC_STATUS_EVENT, pushed);
    expect(handler).toHaveBeenCalledWith(pushed);
    expect(onError).not.toHaveBeenCalled();

    stop();
    echoTest.emit(OBJECT_STORE_SYNC_STATUS_EVENT, makeStatus());
    expect(handler).toHaveBeenCalledTimes(1);
  });

  it("surfaces classified bridge errors without raw details", async () => {
    echoTest.setInvoke("object_store_sync_status", {
      code: "permission",
      messageKey: "objectStoreSync.permissionLost",
      retryable: true,
    });
    await expect(objectStoreSyncAdapter.status()).rejects.toMatchObject({
      messageKey: "objectStoreSync.permissionLost",
      code: "permission",
      retryable: true,
    });
  });
});
