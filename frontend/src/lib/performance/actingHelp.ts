import { createContext } from "react";
import type { SpeechProject } from "../speech";
import type { ActingEditor } from "./editor";
import type { StyleTarget } from "./roleStyles";

export const MannerContext = createContext<{
  pid: string;
  roles: ReadonlyMap<string, string | null>;
  open: (target: StyleTarget, source: HTMLButtonElement) => void;
} | null>(null);

export function castRoles(project: SpeechProject, editor: ActingEditor) {
  const roles = new Map<string, string | null>();
  for (const chapter of project.chapters) {
    for (const block of chapter.blocks) {
      const role = editor.scopes.get(block.id)?.role;
      if (!role) continue;
      const previous = roles.get(block.speaker);
      roles.set(block.speaker, previous === undefined || previous === role ? role : null);
    }
  }
  for (const profile of project.performance?.characters ?? []) {
    if (roles.get(profile.speaker) !== profile.id) roles.set(profile.speaker, null);
  }
  return roles;
}
