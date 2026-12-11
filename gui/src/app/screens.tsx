// The sidebar's screens, in order. Each screen is one component under
// src/screens/<name>/; later tickets replace a placeholder by pointing its
// entry at the real screen (History/Restore/Help: #46, Settings: #47).
import type { ComponentType } from "react";
import { UploadScreen } from "../screens/upload/UploadScreen";
import { placeholder } from "../screens/Placeholder";

export type ScreenId = "upload" | "history" | "restore" | "settings" | "help";

export interface ScreenProps {
  /** Opens another screen (for "Edit rules in Settings" style links). */
  navigate(screen: ScreenId): void;
}

export interface Screen {
  id: ScreenId;
  label: string;
  component: ComponentType<ScreenProps>;
}

export const SCREENS: Screen[] = [
  { id: "upload", label: "Upload", component: UploadScreen },
  { id: "history", label: "History", component: placeholder("History", "Past Runs, per-file Reports and retry of failed files.") },
  { id: "restore", label: "Restore", component: placeholder("Restore", "Restore files from Archives on this machine.") },
  { id: "settings", label: "Settings", component: placeholder("Settings", "Destination, Sources, rules, profiles, Secrets and logging.") },
  { id: "help", label: "Help", component: placeholder("Help", "Help topics and version information.") },
];
