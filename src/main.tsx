import React from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import App from "./App";
import "./styles.css";

const settingKeys = [
  "pm.machineRefreshMode",
  "pm.paperAlerts",
  "pm.snmpRefreshSeconds",
  "pm.tonerRefreshSeconds",
  "pm.trayRefreshSeconds",
  "pm.errorRefreshSeconds",
  "pm.theme",
];

async function startApp() {
  let savedSettings: Record<string, string> = {};
  try {
    savedSettings = await invoke<Record<string, string>>("load_app_settings");
  } catch (error) {
    console.error("Could not load saved application settings:", error);
  }

  for (const key of settingKeys) {
    const savedValue = savedSettings[key];
    if (typeof savedValue !== "string") continue;
    if (import.meta.env.DEV) {
      if (localStorage.getItem(key) === null) localStorage.setItem(key, savedValue);
    } else {
      localStorage.setItem(key, savedValue);
    }
  }

  if (import.meta.env.DEV) {
    const settings = Object.fromEntries(
      settingKeys
        .map((key) => [key, localStorage.getItem(key)] as const)
        .filter((entry): entry is readonly [string, string] => entry[1] !== null),
    );
    try {
      await invoke("save_app_settings", { settings });
    } catch (error) {
      console.error("Could not transfer development settings:", error);
    }
  }

  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
}

void startApp();
