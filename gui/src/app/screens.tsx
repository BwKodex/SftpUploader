// The sidebar's screens, in order. Each screen is one component under
// src/screens/<name>/; later tickets replace a placeholder by pointing its
// entry at the real screen (Settings: #47).
import type { ComponentType } from "react";
import { UploadScreen } from "../screens/upload/UploadScreen";
import { HelpScreen } from "../screens/help/HelpScreen";
import { HistoryScreen } from "../screens/history/HistoryScreen";
import { RestoreScreen } from "../screens/restore/RestoreScreen";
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
  { id: "history", label: "History", component: HistoryScreen },
  { id: "restore", label: "Restore", component: RestoreScreen },
  { id: "settings", label: "Settings", component: placeholder("Settings", "Destination, Sources, rules, profiles, Secrets and logging.") },
  { id: "help", label: "Help", component: HelpScreen },
];
