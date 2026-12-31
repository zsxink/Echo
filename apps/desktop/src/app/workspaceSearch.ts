import { createContext, useContext, useMemo, useState } from "react";

interface WorkspaceSearch {
  readonly value: string;
  readonly setValue: (value: string) => void;
}

export const WorkspaceSearchContext = createContext<WorkspaceSearch | null>(null);

/** Standalone view tests retain a local search state; App supplies one shared input. */
export function useWorkspaceSearch(): WorkspaceSearch {
  const shared = useContext(WorkspaceSearchContext);
  const [value, setValue] = useState("");
  const fallback = useMemo(() => ({ value, setValue }), [value]);
  return shared ?? fallback;
}
