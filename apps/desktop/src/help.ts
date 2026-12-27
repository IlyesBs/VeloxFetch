// The Help page's topics: what each is about and the setting it leads to. The texts are in locales/*.json (`help.<id>.title`,
// `help.<id>.body`); the names of pages and buttons in them are filled in from the app's own texts, so they always match.

import { t, type Key } from "./i18n";
import { matches } from "./settingsSearch";
import type { IconName } from "./ui/icons";

export interface HelpTopic {
  id: string;
  icon: IconName;
  /** The Settings section it leads to. */
  section?: string;
}

export const TOPICS: HelpTopic[] = [
  { id: "add", icon: "plus" },
  { id: "browser", icon: "browser", section: "set-browser" },
  { id: "leave", icon: "external", section: "set-browser" },
  { id: "folders", icon: "folder", section: "set-folders" },
  { id: "video", icon: "film" },
  { id: "queue", icon: "calendar", section: "set-schedule" },
  { id: "speed", icon: "gamepad", section: "set-speed" },
  { id: "finish", icon: "clock" },
  { id: "archive", icon: "archive" },
  { id: "home", icon: "network", section: "set-network" },
  { id: "homefiles", icon: "folder", section: "set-network" },
  { id: "phone", icon: "phone", section: "set-network" },
  { id: "watch", icon: "eye" },
  { id: "failed", icon: "retry" },
  { id: "desktop", icon: "app", section: "set-general" },
  { id: "safe", icon: "shield", section: "set-folders" },
  { id: "problem", icon: "info", section: "set-diagnostics" },
];

/** The names the texts may use, each from the place in the app that shows it. */
const NAMES: Record<string, Key> = {
  settings: "nav.settings",
  queue: "nav.queue",
  appearance: "sec.appearance",
  folders: "sec.folders",
  speed: "sec.speed",
  schedule: "sec.schedule",
  browser: "sec.browser",
  diagnostics: "sec.diagnostics",
  options: "add.options",
  check: "intel.check",
  install: "br.install",
  sort: "store.sort",
  game: "gm.name",
  throttle: "hud.title",
  newLink: "nl.menu",
  verified: "verify.verified",
  copy: "diag.copy",
  finishBy: "fb.title",
  lookInside: "arc.menu",
  homeTitle: "home.title",
  phoneTitle: "phone.title",
  addFolder: "homef.add",
  browse: "homef.browse",
  watched: "nav.watched",
};

export const title = (topic: HelpTopic) => t(`help.${topic.id}.title` as Key);
export const body = (topic: HelpTopic) => t(`help.${topic.id}.body` as Key, Object.fromEntries(Object.entries(NAMES).map(([name, key]) => [name, t(key).replace(/…$/, "")])));

export const find = (query: string) => TOPICS.filter((x) => matches(`${title(x)} ${body(x)}`, query));
