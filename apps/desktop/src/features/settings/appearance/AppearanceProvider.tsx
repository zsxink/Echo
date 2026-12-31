import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { notify } from "../../../app/toast";
import { bridge, reportBridgeFailure, subscribeScoped } from "../../../bridge";
import {
  APPEARANCE_CHANGED_EVENT,
  type AppearanceSelection,
  type ImmersiveBackgroundStyle,
} from "../../../ipc/ipc-types.generated";
import { error as logError } from "../../../logging/log";
import { resolveBuiltInTheme, type ThemeId } from "../themes";
import { AppearanceContext, type AppearanceContextValue } from "./appearanceContext";
import {
  applyAppearanceToDocument,
  DEFAULT_APPEARANCE,
  parseAppearanceSelection,
  resolveAppearance,
  type ResolvedAppearance,
} from "./appearance";

interface RequestChannel<T extends string> {
  sequence: number;
  pending: boolean;
  expected: T;
  readonly retired: Map<T, number>;
}

function requestChannel<T extends string>(initial: T): RequestChannel<T> {
  return { sequence: 0, pending: false, expected: initial, retired: new Map() };
}

function retire<T extends string>(channel: RequestChannel<T>, value: T): void {
  channel.retired.set(value, (channel.retired.get(value) ?? 0) + 1);
}

function consumeRetired<T extends string>(channel: RequestChannel<T>, value: T): boolean {
  const count = channel.retired.get(value) ?? 0;
  if (count === 0) return false;
  if (count === 1) channel.retired.delete(value);
  else channel.retired.set(value, count - 1);
  return true;
}

function choiceOf(selection: AppearanceSelection): AppearanceSelection {
  return {
    selectedThemeId: selection.selectedThemeId,
    immersiveBackgroundStyle: selection.immersiveBackgroundStyle,
  };
}

export function AppearanceProvider({
  children,
  initialAppearance = DEFAULT_APPEARANCE,
}: {
  readonly children: ReactNode;
  readonly initialAppearance?: ResolvedAppearance;
}) {
  const initialSelection = choiceOf(initialAppearance.selection);
  const [selection, setSelection] = useState<AppearanceSelection>(initialSelection);
  const selectionRef = useRef(selection);
  const confirmedRef = useRef(selection);
  const mountedRef = useRef(true);
  const themeRequests = useRef(requestChannel(initialSelection.selectedThemeId));
  const backgroundRequests = useRef(requestChannel(initialSelection.immersiveBackgroundStyle));

  const publish = useCallback((next: AppearanceSelection) => {
    selectionRef.current = next;
    if (mountedRef.current) setSelection(next);
  }, []);

  const publishField = useCallback(
    <K extends keyof AppearanceSelection>(field: K, value: AppearanceSelection[K]) => {
      publish({ ...selectionRef.current, [field]: value });
    },
    [publish],
  );

  useLayoutEffect(() => {
    applyAppearanceToDocument({
      selection,
      theme: resolveBuiltInTheme(selection.selectedThemeId),
      recoveryNotice: null,
    });
  }, [selection]);

  useEffect(() => {
    mountedRef.current = true;
    return subscribeScoped<unknown>(
      APPEARANCE_CHANGED_EVENT,
      (payload) => {
        const next = resolveAppearance(payload);
        const current = selectionRef.current;
        const retiredTheme =
          next.selection.selectedThemeId !== current.selectedThemeId &&
          consumeRetired(themeRequests.current, next.selection.selectedThemeId);
        const retiredBackground =
          next.selection.immersiveBackgroundStyle !== current.immersiveBackgroundStyle &&
          consumeRetired(backgroundRequests.current, next.selection.immersiveBackgroundStyle);
        if (retiredTheme || retiredBackground) return;
        const ignoreTheme = themeRequests.current.pending;
        const ignoreBackground = backgroundRequests.current.pending;
        if (ignoreTheme && ignoreBackground) return;
        const accepted = {
          selectedThemeId: ignoreTheme ? current.selectedThemeId : next.selection.selectedThemeId,
          immersiveBackgroundStyle: ignoreBackground
            ? current.immersiveBackgroundStyle
            : next.selection.immersiveBackgroundStyle,
        };
        confirmedRef.current = {
          ...confirmedRef.current,
          ...(ignoreTheme ? {} : { selectedThemeId: accepted.selectedThemeId }),
          ...(ignoreBackground
            ? {}
            : { immersiveBackgroundStyle: accepted.immersiveBackgroundStyle }),
        };
        if (!ignoreTheme) themeRequests.current.expected = accepted.selectedThemeId;
        if (!ignoreBackground) {
          backgroundRequests.current.expected = accepted.immersiveBackgroundStyle;
        }
        publish(accepted);
        if (next.recoveryNotice) notify({ message: next.recoveryNotice, error: true });
      },
      () => logError("Appearance event subscription failed", "appearance-events"),
    );
  }, [publish]);

  useEffect(
    () => () => {
      mountedRef.current = false;
    },
    [],
  );

  const selectTheme = useCallback(
    async (themeId: ThemeId): Promise<boolean> => {
      const channel = themeRequests.current;
      if (channel.expected !== themeId) retire(channel, channel.expected);
      channel.retired.delete(themeId);
      const request = ++channel.sequence;
      channel.pending = true;
      channel.expected = themeId;
      publishField("selectedThemeId", themeId);

      try {
        const response = parseAppearanceSelection(
          await bridge.call("set_appearance_theme", { themeId }),
        );
        if (!response || response.selectedThemeId !== themeId) {
          throw new Error("Appearance theme save returned an invalid selection");
        }
        if (channel.sequence !== request || !mountedRef.current) return false;
        channel.pending = false;
        confirmedRef.current = { ...confirmedRef.current, selectedThemeId: themeId };
        notify(`已切换为${resolveBuiltInTheme(themeId).name}`);
        return true;
      } catch (error) {
        reportBridgeFailure("set_appearance_theme", error);
        if (channel.sequence !== request || !mountedRef.current) return false;
        channel.pending = false;
        channel.expected = confirmedRef.current.selectedThemeId;
        channel.retired.delete(channel.expected);
        publishField("selectedThemeId", channel.expected);
        notify({ message: "主题保存失败，已恢复原主题", error: true });
        return false;
      }
    },
    [publishField],
  );

  const setImmersiveBackgroundStyle = useCallback(
    async (style: ImmersiveBackgroundStyle): Promise<boolean> => {
      const channel = backgroundRequests.current;
      if (channel.expected !== style) retire(channel, channel.expected);
      channel.retired.delete(style);
      const request = ++channel.sequence;
      channel.pending = true;
      channel.expected = style;
      publishField("immersiveBackgroundStyle", style);

      try {
        const response = parseAppearanceSelection(
          await bridge.call("set_immersive_background_style", { style }),
        );
        if (!response || response.immersiveBackgroundStyle !== style) {
          throw new Error("Appearance background save returned an invalid selection");
        }
        if (channel.sequence !== request || !mountedRef.current) return false;
        channel.pending = false;
        confirmedRef.current = {
          ...confirmedRef.current,
          immersiveBackgroundStyle: style,
        };
        notify(`沉浸背景已切换为${style === "dark" ? "深邃" : "素白"}`);
        return true;
      } catch (error) {
        reportBridgeFailure("set_immersive_background_style", error);
        if (channel.sequence !== request || !mountedRef.current) return false;
        channel.pending = false;
        channel.expected = confirmedRef.current.immersiveBackgroundStyle;
        channel.retired.delete(channel.expected);
        publishField("immersiveBackgroundStyle", channel.expected);
        notify({ message: "背景偏好保存失败，已恢复原设置", error: true });
        return false;
      }
    },
    [publishField],
  );

  const theme = useMemo(
    () => resolveBuiltInTheme(selection.selectedThemeId),
    [selection.selectedThemeId],
  );
  const value = useMemo<AppearanceContextValue>(
    () => ({
      selection,
      theme,
      selectedThemeId: selection.selectedThemeId,
      immersiveBackgroundStyle: selection.immersiveBackgroundStyle,
      selectTheme,
      setImmersiveBackgroundStyle,
    }),
    [selection, theme, selectTheme, setImmersiveBackgroundStyle],
  );

  return <AppearanceContext.Provider value={value}>{children}</AppearanceContext.Provider>;
}
