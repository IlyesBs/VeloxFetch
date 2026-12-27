// Mirrors the DTOs in crates/download-manager/src/api.rs (serde camelCase).
// Keep in sync; a code generator (ts-rs / specta) is a later improvement.

export type Priority = "lowest" | "low" | "normal" | "high" | "highest";
export const PRIORITIES: Priority[] = ["lowest", "low", "normal", "high", "highest"];

export type DownloadStatus =
  | "queued"
  | "downloading"
  | "paused"
  | "verifying"
  | "completed"
  | "failed"
  | "cancelled";

export type SegmentStatus = "pending" | "downloading" | "paused" | "completed" | "failed" | "retrying" | "cancelled";

export interface Download {
  id: number;
  url: string;
  filename: string;
  destination: string;
  status: DownloadStatus;
  totalSize: number | null;
  downloaded: number;
  speedBps: number;
  etaSecs: number | null;
  connections: number;
  priority: Priority;
  category: string | null;
  speedLimit: number | null;
  resumable: boolean;
  /** What went wrong, in plain words. */
  error: string | null;
  /** The engine's own message behind `error` (details view). */
  errorDetail: string | null;
  /** What only the user can fix: offers the matching button. */
  needs: Needs | null;
  /** Stable short code of the error (`http_404`, `disk_full`, `timeout`...), for diagnostics. */
  errorCode: string | null;
  kind: FileKind;
  /** Queued but not running nor waiting for a slot (added with "Download later"): offer "Start". */
  idle: boolean;
  /** The Smart Download Queue it is in (1 = the main queue). */
  queueId: number;
  /** Its place in the queue (lower runs first, after priority). */
  position: number;
  /** Local time `YYYY-MM-DDTHH:MM` at which it starts on its own. */
  startAt: string | null;
  /** Running, but every connection is waiting to try again after an error. */
  retrying: boolean;
  /** The bytes come from this computer at home right now (Settings > Home network), not the internet. */
  fromComputer?: string | null;
  /** Paused by its queue's rules: resumes on its own when the queue opens again. */
  held: boolean;
  /** Download Doctor: why it failed (or what the engine retries), where the problem is, what to do. */
  doctor: Diagnosis | null;
  /** Completed, but its file is no longer on disk (deleted or moved by hand): offer "Download again". */
  fileMissing?: boolean;
  /** Failed because of the network or a server's passing trouble: tried again on its own. */
  autoRetry?: AutoRetry | null;
  /** Integrity check (feature #6): the checksum the file is (or was) checked against. */
  verify?: Verify | null;
  /** "Finish by": the time it must be done by and how it stands. */
  finishBy?: FinishBy | null;
}

/** "Finish by" (crates/download-manager/src/manager/finish_by.rs). */
export interface FinishBy {
  /** The time, in seconds since 1970. */
  at: number;
  /** onTrack: fast enough (held to `paceBps` while there is time to spare); behind: full speed, would be late;
   *  late: the time passed; unknownSize: the size is unknown; waiting: not running. */
  state: "onTrack" | "behind" | "late" | "unknownSize" | "waiting";
  /** The speed it needs from now on (bytes/s). */
  needBps: number | null;
  /** The speed it is held to now (bytes/s); null: not held back. */
  paceBps: number | null;
}

export interface SetFinishBy {
  id: number;
  at: number | null;
}

/** A file's integrity check: the publisher's checksum list found next to it on the site, or the user's own. */
export interface Verify {
  /** looking: the publisher's list is being looked for; ready: checked before it is finished; verified: it matched. */
  state: "looking" | "ready" | "verified";
  by: "publisher" | "you" | null;
  /** "SHA-256" / "SHA-512". */
  algo: string | null;
  /** The publisher's list's name ("SHA256SUMS"), never its address. */
  list: string | null;
}

/** When a failed download is tried again on its own (crates/download-manager/src/manager/recovery.rs). */
export interface AutoRetry {
  /** The next try (ms since 1970); null while waiting for the network. */
  atMs: number | null;
  waitingForNetwork: boolean;
  tries: number;
  maxTries: number;
}

/** Download Doctor (crates/download-manager/src/doctor.rs): every field comes from observed evidence. */
export type DoctorCategory =
  | "offline" | "dns" | "timeout" | "connectionReset" | "connectionFailed" | "tls" | "authRequired" | "proxyAuth"
  | "accessDenied" | "sessionExpired" | "linkExpired" | "notFound" | "requestTimeout" | "conflict" | "rateLimited"
  | "serverTemporary" | "serverError" | "httpOther" | "redirect" | "rangeFailure" | "diskFull" | "permission"
  | "folderNotAllowed" | "writeFailed" | "fileExists" | "integrity" | "incomplete" | "persistence" | "webPage"
  | "invalidResource" | "proxyInvalid" | "cancelled" | "unknown";
export type DoctorSource = "server" | "network" | "thisComputer" | "link" | "account" | "content" | "unknown";
export type RetryClass = "retryable" | "retryableWithDelay" | "retryAfterUserAction" | "notRetryable" | "unknown";
export type DoctorSeverity = "info" | "warning" | "recoverable" | "blocking" | "critical";
export type DoctorAction =
  | "retry" | "retryLater" | "restartSafely" | "signIn" | "reauthInBrowser" | "newLink" | "freeSpace"
  | "checkConnection" | "checkProxy" | "checkFolder" | "cancel";
export type FactorCode =
  | "repeatedRetries" | "unstableConnection" | "serverThrottled" | "workedBefore" | "sessionUsed" | "temporaryLink"
  | "sameAsBefore" | "offline" | "startedOver" | "noResume";

export interface Diagnosis {
  category: DoctorCategory;
  code: string;
  source: DoctorSource;
  httpStatus: number | null;
  retry: RetryClass;
  /** The wait the server asked for (Retry-After), in seconds. */
  retryAfterSecs: number | null;
  /** While the engine retries on its own: when the next try starts (Unix ms). */
  retryAtMs: number | null;
  severity: DoctorSeverity;
  factors: { code: FactorCode; n: number | null }[];
  actions: DoctorAction[];
  neededBytes: number | null;
  freeBytes: number | null;
}

export type Needs = "signIn" | "proxySignIn" | "space" | "folder";

/** One entry of a download's timeline. */
export interface DiagEvent {
  /** Unix milliseconds. */
  at: number;
  level: "info" | "warn" | "error";
  text: string;
}

/** What happened to one download, over every attempt. Secrets are never part of it. */
export interface Diagnostics {
  id: number;
  status: DownloadStatus;
  errorCode: string | null;
  error: string | null;
  /** The engine's message, with link credentials, query values and tokens hidden. */
  errorDetail: string | null;
  /** Times it was started (first start, resumes, retries). */
  attempts: number;
  /** Automatic retries (server checks, connections), over every attempt. */
  retries: number;
  /** The last HTTP status the server answered. */
  httpStatus: number | null;
  connections: number;
  peakConnections: number;
  /** Bytes received over the time spent transferring, over every attempt. */
  avgSpeedBps: number;
  activeSecs: number;
  transferred: number;
  /** Bytes received through each network, when several were used at once. */
  networks: { name: string; bytes: number; kind?: AdapterKind | null }[];
  events: DiagEvent[];
  /** Download Doctor's diagnosis of the last failure, while it is failed. */
  doctor: Diagnosis | null;
  /** Plain-text summary to paste in a bug report (already cleaned of secrets). */
  report: string;
}

export interface LogLine {
  at: number;
  level: "ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE";
  target: string;
  text: string;
}

/** Settings > Appearance > On the desktop (tray, start at login, notifications). Mirrors `DesktopPrefsDto`. */
export interface DesktopPrefs {
  /** Closing the window keeps VeloxFetch running in the tray (when there is a tray). */
  closeToTray: boolean;
  /** Started in the tray when the user logs in (read from the system). */
  startAtLogin: boolean;
  /** A notification when a download finishes or fails while the window is not in front. */
  notifyFinished: boolean;
  language: string;
  /** This desktop shows tray icons (some Linux desktops do not). */
  trayAvailable: boolean;
  startAtLoginAvailable: boolean;
  /** How the app shows itself when it was started at login. Mirrors `LoginStart`. */
  loginStart: LoginStart;
  /** A small bar on the desktop shows the downloads in progress (the download indicator). */
  indicator: boolean;
}

export type LoginStart = "tray" | "minimized" | "window";

export interface SetDesktopPrefs {
  closeToTray?: boolean;
  startAtLogin?: boolean;
  notifyFinished?: boolean;
  language?: string;
  loginStart?: LoginStart;
  indicator?: boolean;
}

/** Settings > Speed > Smart throttle. */
export interface SmartThrottle {
  enabled: boolean;
  apps: string[];
  sharePercent: number;
  /** The listed program running right now (downloads are limited). */
  activeApp: string | null;
  limitBps: number | null;
  /** false: running programs could not be listed, so nothing is slowed down. */
  scanOk: boolean;
  /** Automatic mode: give way while the user uses the internet, full speed when it is free. */
  auto: boolean;
  /** The least downloads keep (bytes/s): they never stop. */
  minBps: number;
  /** What it does now. */
  reason: ThrottleReason;
  /** The computer's other download traffic, when known. */
  otherBps: number | null;
  /** The user is away from the computer, when the system says. */
  userIdle: boolean | null;
  /** The best download speed seen on this connection. */
  peakBps: number | null;
  /** What the caps are a share of: what downloads got lately while free, at most the best speed seen. */
  referenceBps: number | null;
  /** What downloads do while a listed program (a game, a call) runs. */
  gamePolicy: GamePolicy;
  /** The speed limit of the "low" policy (bytes/s). */
  gameLimitBps: number;
  /** The "pause" policy holds the queue right now. */
  gameHold: boolean;
  /** The active Download Profile sets the automatic mode (true also turns Smart throttle on); null: it leaves it. */
  profileAdaptive: boolean | null;
  /** Off because several networks at once is on (every network at full speed); `enabled` is the user's kept switch. */
  heldByNetworks: boolean;
  /** Game mode: on in one click; the gaming policy applies now, whatever level is chosen, until it ends. */
  gameMode: GameMode;
}

export interface GameMode {
  on: boolean;
  /** When it ends (Unix ms); null while on: when the user turns it off. */
  untilMs: number | null;
  /** How long one click turns it on for (minutes; 0 = until turned off). */
  minutes: number;
}

/** Turn Game mode on or off, make it longer, or set how long one click turns it on for. */
export interface SetGameMode {
  on?: boolean;
  /** With on: for this long (minutes; 0 = until turned off); the usual time when left out. */
  minutes?: number;
  addMinutes?: number;
  defaultMinutes?: number;
}

export type ThrottleReason = "off" | "game" | "fullIdle" | "fullFree" | "browsing" | "busy" | "app" | "easing" | "unknown" | "checking" | "manual";

export interface SetSmartThrottle {
  enabled?: boolean;
  apps?: string[];
  sharePercent?: number;
  auto?: boolean;
  minBps?: number;
  gamePolicy?: GamePolicy;
  gameLimitBps?: number;
}

/** While a listed program runs: the mode's share (adaptive), a fixed low limit, or pause. */
export type GamePolicy = "adaptive" | "low" | "pause";

/** What the live preview can play so far. */
export interface PreviewInfo {
  id: number;
  contentType: string;
  total: number;
  readyFromStart: number;
  previewMode: boolean;
  complete: boolean;
}

export interface Logs {
  detailed: boolean;
  /** The log is also written to files on this computer. */
  fileLogging: boolean;
  lines: LogLine[];
}

export interface Segment {
  index: number;
  start: number;
  end: number;
  downloaded: number;
  status: SegmentStatus;
  retries: number;
}

export interface DownloadDetail {
  download: Download;
  segments: Segment[];
  mode: "pending" | "parallel" | "sequential";
  remaining: number | null;
  avgSpeedBps: number;
  elapsedSecs: number | null;
  retries: number;
  contentType: string | null;
  server: string | null;
  etag: string | null;
  lastModified: string | null;
  checksum: string | null;
}

export interface HistoryEntry {
  id: number;
  downloadId: number | null;
  url: string;
  filename: string;
  destination: string;
  size: number | null;
  outcome: string;
  finishedAt: number;
  kind: FileKind;
  /** The file is still where it was saved. */
  exists: boolean;
  /** Proven by a checksum (feature #6). */
  verify?: Verify | null;
}

/** A saved file to show or open: a download of the list or a history line (by id, never by path). */
export type FileTarget = { kind: "download"; id: number } | { kind: "history"; id: number } | { kind: "media"; id: number } | { kind: "archive"; id: number };

export type ProxyMode = "system" | "none" | "manual";

export interface NetworkSettings {
  proxyMode: ProxyMode;
  proxyUrl: string | null;
  proxyUsername: string | null;
  /** A password is saved (it is never sent back). */
  proxyHasPassword: boolean;
  userAgent: string | null;
  defaultUserAgent: string;
  secretsProtected: boolean;
}

/** Several networks at once (Settings > Network). Network addresses are never sent, only names. */
export interface MultiNetwork {
  enabled: boolean;
  /** On, but nothing is spread: a VPN carries the traffic, or a proxy does. */
  blocked: "vpn" | "proxy" | null;
  networks: NetworkLane[];
}

/** What a network adapter is (Rust `system_integration::AdapterKind`). */
export type AdapterKind = "wifi" | "ethernet" | "usbEthernet" | "phone" | "mobile" | "bluetooth" | "other";

export interface NetworkLane {
  /** The system's name (the key choices are saved by); shown only when `kind` is "other". */
  name: string;
  kind: AdapterKind;
  /** The computer's usual route to the internet leaves from it. */
  main: boolean;
  /** Not left out by the user. */
  chosen: boolean;
  /** While downloads are spread over it; `null`: not used now. */
  state: "ready" | "working" | "resting" | null;
  active: number;
  /** Received through it since the app started. */
  bytes: number;
}

export interface SetMultiNetwork {
  enabled: boolean;
  /** Names of the networks left out. */
  skip: string[];
}

export interface SetNetwork {
  proxyMode: ProxyMode;
  proxyUrl?: string;
  proxyUsername?: string;
  /** Omitted = keep the saved one; "" = remove it. */
  proxyPassword?: string;
  userAgent?: string;
}

export interface SpeedLimits {
  global: number | null;
  byType: Partial<Record<FileKind, number>>;
}

export interface Metrics {
  speedBps: number;
  active: number;
  queued: number;
  paused: number;
  failed: number;
  completed: number;
  totalDownloaded: number;
  sessionDownloaded: number;
  /** Network usage, kept across restarts, updates and reinstalls: ever, today, this month (issue #45). */
  networkTotal: number;
  networkToday: number;
  networkMonth: number;
  diskFree: number | null;
  diskTotal: number | null;
  folderBytes: number | null;
  globalLimit: number | null;
  /** The whole computer's network speed, both ways (null until measured or where unavailable). */
  netDownBps: number | null;
  netUpBps: number | null;
  /** Read / write speed of the download folder's disk (null likewise). */
  diskReadBps: number | null;
  diskWriteBps: number | null;
  /** Number of that reading: a new one adds a point to the side panels' charts. */
  ioSample: number;
  /** Several networks at once is on: what each network brings now (null while it is off). */
  networks: NetworkSpeeds | null;
}

/** Several networks at once, live (the dashboard's indicator and card). */
export interface NetworkSpeeds {
  /** On, but nothing is spread: a VPN carries the traffic, or a proxy does. */
  blocked: "vpn" | "proxy" | null;
  /** The chosen networks, and the usual one even when left out (what is not spread goes through it). */
  networks: NetworkSpeed[];
  /** Received through the system's route when none of the networks carries it (a VPN), bytes/s. */
  otherBps: number;
  /** Sum of every network's speed, bytes/s. */
  totalBps: number;
}

export interface NetworkSpeed {
  name: string;
  kind: AdapterKind;
  main: boolean;
  chosen: boolean;
  state: "ready" | "working" | "resting" | null;
  connections: number;
  speedBps: number;
}

export interface Progress {
  id: number;
  downloaded: number;
  totalSize: number | null;
  speedBps: number;
  etaSecs: number | null;
  connections: number;
  retrying: boolean;
  fromComputer?: string | null;
}

/** Settings > Home network: download once for the whole house. */
export interface HomeShare {
  share: boolean;
  useCopies: boolean;
  /** Shown so it can be typed on the other computers; null until one is made or entered. */
  code: string | null;
  computer: string;
  listening: boolean;
  portBusy: boolean;
  savedBytes: number;
  /** The code survives a restart. */
  codeKept: boolean;
  /** Folders shared besides the downloads (their files are offered and listed to the other computers). */
  folders: string[];
}

export interface SetHomeShare {
  share?: boolean;
  useCopies?: boolean;
  computer?: string;
  /** Stop sharing this folder (exactly as `folders` gives it). Folders are added only with the folder dialog. */
  removeFolder?: string;
}

/** The files another computer of this home shares, as it listed them. */
export interface HomeFiles {
  /** Names this list when files are copied from it. */
  token: number;
  computer: string;
  files: HomeFile[];
  /** It shares more files than it lists. */
  more: boolean;
}

export interface HomeFile {
  index: number;
  /** The shared folder's name, then the path inside it, with "/". */
  path: string;
  size: number;
  /** Unix seconds. */
  modified: number;
}

/** Settings > Network > Send links from your phone. */
export interface PhoneLink {
  on: boolean;
  /** A link from the phone waits for the user on this computer (default); otherwise it starts at once. */
  ask: boolean;
  listening: boolean;
  port: number | null;
  portBusy: boolean;
  /** The usual port was taken: the page moved (scan the code again). */
  portMoved: boolean;
  /** The page's address on each home network, the likeliest first. */
  addresses: PhoneAddress[];
  /** The secret survives a restart. */
  keyKept: boolean;
}

export interface PhoneAddress {
  url: string;
  /** Rows of the QR code: "1" dark, "0" light. */
  qr: string[];
}

export interface SetPhoneLink {
  on?: boolean;
  ask?: boolean;
}

/** Watched links: a file or a page checked every so often; its new version is downloaded. */
export interface Watch {
  id: number;
  url: string;
  host: string;
  /** null until the first check. */
  kind: "file" | "page" | null;
  /** Minutes between checks. */
  every: number;
  /** A page: only links with every word of it. */
  filter: string;
  /** A new version waits for the user (otherwise it starts at once). */
  ask: boolean;
  paused: boolean;
  checking: boolean;
  checkedAt: number | null;
  changedAt: number | null;
  /** Unix seconds (0: as soon as possible); null while paused. */
  nextAt: number | null;
  /** Why the last check failed: "status 404", "timeout", "unreachable", "not_page", "now_page", "unreadable", "invalid". */
  error: string | null;
  found: number;
  /** A page: the download links known on it. */
  links: number | null;
  size: number | null;
}

export interface AddWatch {
  url: string;
  every?: number;
  filter?: string;
  ask?: boolean;
}

export interface EditWatch {
  id: number;
  every?: number;
  filter?: string;
  ask?: boolean;
  paused?: boolean;
}

export interface HomeComputer {
  name: string;
  sharing: boolean;
}

export interface Tick {
  metrics: Metrics;
  downloads: Progress[];
}

export type PowerAction = "shutdown" | "sleep" | "hibernate";
export type PowerPhase = "off" | "armed" | "countdown";

export interface PowerState {
  action: PowerAction | null;
  phase: PowerPhase;
  /** Unix ms at which the action runs (countdown only). */
  countdownEndsAtMs: number | null;
  graceSecs: number;
  supported: PowerAction[];
  lastError: string | null;
  /** Keep the computer from sleeping on its own while downloads run (on by default). */
  keepAwake: boolean;
  /** It is being kept awake right now. */
  keptAwake: boolean;
  /** This system can do it (false once it failed here). */
  keepAwakeAvailable: boolean;
}

/** `days[0]` is Monday; a day refers to the day the window starts. */
export interface Schedule {
  enabled: boolean;
  start: string;
  stop: string;
  days: boolean[];
}

export interface QueueState {
  maxActive: number;
  maxConnections: number;
  paused: boolean;
  gateOpen: boolean;
  running: number;
  waiting: number;
  held: number;
  /** Held because a listed program runs (Smart throttle's "pause" policy). */
  gameHold?: boolean;
  schedule: Schedule;
  scheduleOpen: boolean;
  /** Local time of the next window boundary, `YYYY-MM-DDTHH:MM`. */
  nextChange: string | null;
  power: PowerState;
}

export type BrowserName = "chrome" | "edge" | "brave" | "firefox";

export interface BrowserEntry {
  browser: BrowserName;
  registered: boolean;
  supported: boolean;
  isDefault: boolean;
  found: boolean;
}

export interface ExtensionInstall {
  browser: BrowserName;
  /** "store": the browser offers the published extension itself; "developer": load the folder in Developer mode. */
  method: "store" | "developer";
  /** Folder to pick in the browser (Load unpacked / temporary add-on). Empty for the store. */
  folder: string;
  /** The extension's page in the Chrome Web Store (store only). */
  storeUrl: string;
  openedBrowser: boolean;
  openedFolder: boolean;
  integration: BrowserIntegration;
}

/** Groups of files that can be left to the browser. */
export type LeaveGroup = "video" | "audio" | "image" | "document" | "archive" | "program" | "torrent";

/** Downloads VeloxFetch does not take over from the browser: whole groups, and file endings ("iso"). */
export interface LeaveToBrowser {
  groups: LeaveGroup[];
  extensions: string[];
}

export interface BrowserIntegration {
  /** The local link to browsers is up. */
  linkRunning: boolean;
  /** The native host program exists next to the app. */
  hostPresent: boolean;
  browsers: BrowserEntry[];
  chromeExtensionId: string;
  /** The extension's id in the Chrome Web Store: Chrome, Edge and Brave get it from there. */
  chromeStoreId: string | null;
  firefoxExtensionId: string;
  /** The Firefox Add-ons (AMO) listing Firefox gets the add-on from (null = not published yet). */
  firefoxStoreUrl: string | null;
  /** Ask before a browser download starts. */
  confirmDownloads: boolean;
  videoBar: boolean;
  leave: LeaveToBrowser;
  /** Cookies / credentials are sealed with a key from the OS credential store (false: kept in memory only). */
  secretsProtected: boolean;
  /** The last time a VeloxFetch extension reached the app: it is installed and working. Null: never yet. */
  extensionContact: ExtensionContact | null;
  /** Since when (ms) the app waits for the browser to add the extension by itself (first start). Null: not waiting. */
  extensionAwaitedSince: number | null;
  /** After this long without the extension, its store page is offered instead. */
  extensionWaitMs: number;
}

export interface ExtensionContact {
  /** Milliseconds since 1970. */
  at: number;
  /** The extension from the Chrome Web Store. */
  fromStore: boolean;
}

/** The extension reached the app (`announce`: the first time, or the one awaited since the first start), or the first
 *  start waits for the browser to add it. */
export type ExtensionEvent = { kind: "contact"; contact: ExtensionContact; announce: boolean } | { kind: "waiting"; since: number };

/** A download a browser handed over, waiting for the user's decision. */
export interface PendingDownload {
  token: number;
  /** Put in front of the user from inside the app (asked about in the main window), not by the browser (the popup). */
  fromApp: boolean;
  /** Sent from the user's phone (Settings > Network > Send links from your phone). */
  fromPhone?: boolean;
  /** The new version of a watched link. */
  fromWatch?: boolean;
  url: string;
  host: string;
  filename: string;
  size: number | null;
  contentType: string | null;
  resumable: boolean | null;
  saveDir: string;
  /** The kind of file (its folder; "Remember this folder for ..." applies to it). */
  fileKind: FileKind;
  probing: boolean;
  incognito: boolean;
  createdAtMs: number;
  /** A video from the browser's "Download video" bar: chosen in the video dialog, not confirmed as a file. */
  media: "stream" | "site" | null;
  /** Download Intelligence: what the check before the download found (null while it runs, and for videos). */
  analysis: Analysis | null;
}

/** Download Intelligence (crates/download-manager/src/intelligence.rs): observations only, no score. */
export type ResourceKind = "file" | "webPage" | "stream" | "videoPage" | "unknown";
export type ResumeSupport = "supported" | "likelySupported" | "notSupported" | "unknown";
export type DownloadStrategy = "parallel" | "single" | "conservative" | "stream";
export type Access = "public" | "authRequired" | "browserSessionRequired" | "unknown";
export type StorageCheck = "ok" | "low" | "insufficient" | "tooLargeForDrive" | "cannotVerify" | "unavailable";
export type Health = "good" | "caution" | "problem" | "unknown";
export type FindingLevel = "info" | "warning" | "problem";
export type FindingCode =
  | "insecure"
  | "httpsDowngrade"
  | "otherSite"
  | "authRequired"
  | "sessionRequired"
  | "sessionSent"
  | "accessRefused"
  | "serverError"
  | "unreachable"
  | "slowServer"
  | "temporaryLink"
  | "expiredLink"
  | "webPage"
  | "noSpace"
  | "tooLargeForDrive"
  | "lowSpace"
  | "storageUnverified"
  | "noResume"
  | "resumeUnverified"
  | "unknownSize"
  | "duplicate"
  | "stream";

export interface Finding {
  code: FindingCode;
  level: FindingLevel;
  /** A host, an error code (`http_404`) or a file name, depending on the code. */
  detail: string | null;
  bytes: number | null;
  free: number | null;
  atMs: number | null;
}

export interface DuplicateMatch {
  /** null: only in the history (downloaded before, removed from the list since). */
  id: number | null;
  /** The history line of a match that is only in the history (to open or show its file). */
  historyId: number | null;
  status: DownloadStatus | null;
  filename: string;
  reason: "sameLink" | "sameFinalLink" | "sameFile" | "sameChecksum";
  /** exact: proven the same version (or checksum); likely: same link, version not compared; possible: the server now describes another version. */
  confidence: "exact" | "likely" | "possible";
  /** The server (or the checksum) describes another version than the known download's. */
  changed: boolean;
  /** Completed matches only: is the finished file still there (never read, only its metadata). */
  file: "present" | "missing" | "changed" | "unknown" | null;
  /** The finished file is there and may be opened from the app (not a program or script). */
  openable: boolean;
}

/** The file name is already taken in its folder: a destination conflict, not a duplicate. Nothing is replaced. */
export interface NameConflict {
  /** The name it will most likely be saved as instead. */
  savedAs: string | null;
  /** The name is the matched duplicate's own file (the same resource). */
  sameResource: boolean;
}

export interface Analysis {
  kind: ResourceKind;
  filename: string;
  /** The kind of file the name and type say it is (its default folder). */
  fileKind: FileKind;
  size: number | null;
  contentType: string | null;
  https: boolean;
  redirected: boolean;
  /** Host the link finally led to (never the full address). */
  finalHost: string | null;
  rangeClaimed: boolean;
  rangeVerified: boolean;
  etag: boolean;
  lastModified: boolean;
  resume: ResumeSupport;
  strategy: DownloadStrategy;
  connections: number | null;
  access: Access;
  temporary: boolean;
  expiresAtMs: number | null;
  storage: StorageCheck;
  freeBytes: number | null;
  duplicate: DuplicateMatch | null;
  nameConflict: NameConflict | null;
  health: Health;
  /** Most serious first. */
  findings: Finding[];
  errorCode: string | null;
  /** The publisher's checksum list was found next to the file: it will be checked against it (feature #6). */
  publisherChecksum?: { list: string; algo: string } | null;
}

/** Batch downloads (a list of links, or a pattern like https://host/file_[001-100].zip). */
export interface BatchRequest {
  links?: string;
  pattern?: string;
  subdir?: string;
  start?: boolean;
}

export type BatchItemState = { kind: "ok" } | { kind: "duplicateInBatch" } | { kind: "alreadyInList" } | { kind: "invalid"; reason: string };

export interface BatchItem {
  line: number;
  url: string;
  filename: string;
  state: BatchItemState;
}

export interface BatchPreview {
  total: number;
  ok: number;
  duplicates: number;
  existing: number;
  invalid: number;
  items: BatchItem[];
  truncated: boolean;
}

export interface BatchResult {
  added: number;
  duplicates: number;
  existing: number;
  invalid: number;
  failed: number;
}

export interface ClipboardState {
  /** The user turned clipboard detection on. */
  enabled: boolean;
  /** The operating system lets the app read the clipboard. */
  available: boolean;
}

export type ManagerEvent =
  | { type: "added"; download: Download }
  | { type: "updated"; download: Download }
  | { type: "tick"; tick: Tick }
  | { type: "removed"; id: number }
  | { type: "queue"; queue: QueueState }
  | { type: "queues"; queues: Queues }
  | { type: "pending"; pending: PendingDownload }
  | { type: "pendingRemoved"; token: number }
  | { type: "media"; job: MediaJob }
  | { type: "mediaRemoved"; id: number }
  | { type: "profiles"; profiles: Profiles }
  | { type: "update"; update: UpdateStatus }
  | { type: "videoTools"; tools: VideoTools }
  | { type: "archive"; job: ArchiveJob }
  | { type: "archiveRemoved"; id: number }
  /** Links came from the user's phone: some wait for the user, some started. */
  | { type: "phoneLinks"; waiting: number; started: number }
  /** The watched links changed (the whole list). */
  | { type: "watches"; watches: Watch[] }
  /** A watched link has a new version: some wait for the user, some started. */
  | { type: "watchFound"; id: number; name: string; waiting: number; started: number }
  /** The UI's own: the list of archive jobs, loaded at start. */
  | { type: "archives"; jobs: ArchiveJob[] };

/** "Look inside" a ZIP (crates/download-manager/src/manager/archive.rs): its files, read from its end. */
export interface ArchiveListing {
  /** Names this list when files are chosen. */
  token: number;
  archive: string;
  totalSize: number;
  files: ArchiveEntry[];
}

export interface ArchiveEntry {
  index: number;
  /** Its name in the archive, folders separated by "/". */
  name: string;
  size: number;
  /** The bytes fetched for it. */
  compressed: number;
  kind: FileKind;
  /** Why it cannot be taken out alone (encrypted, a compression the app does not unpack, an unsafe name); null: it can. */
  whyNot: "encrypted" | "method" | "name" | null;
}

export type ArchiveStatus = "running" | "completed" | "failed" | "cancelled";

/** Files being taken out of an archive. */
export interface ArchiveJob {
  id: number;
  archive: string;
  host: string;
  status: ArchiveStatus;
  filesTotal: number;
  filesDone: number;
  bytesDone: number;
  bytesTotal: number;
  sizeTotal: number;
  current: string | null;
  folder: string;
  files: string[];
  error: string | null;
  errorCode: "damaged" | "network" | "write" | null;
  /** Files copied from another computer of this home (its name), not taken out of an archive. */
  fromComputer?: string | null;
}

/** Updates of VeloxFetch itself (Settings > Updates, the status bar). Checked in Rust against the publisher's signature. */
export interface UpdateStatus {
  /** This copy can check for updates at all (a trusted key and a fixed address are built in). */
  supported: boolean;
  autoCheck: boolean;
  phase: "idle" | "checking" | "upToDate" | "available" | "elsewhere" | "downloading" | "ready" | "failed";
  current: string;
  version: string | null;
  size: number | null;
  received: number;
  total: number;
  /** Seconds since 1970. */
  checkedAt: number | null;
  error: "network" | "signature" | "malformed" | "rejected" | "stale" | "corrupt" | "disk" | "install" | "cancelled" | "off" | null;
  /** restart: the app installs and starts again; package: the system's installer opens; page: the release page opens. */
  install: "restart" | "package" | "page";
  releasePage: string | null;
}

/** Download Profiles: presets over the existing settings (null: the user's own setting stays). */
export interface ProfileSettings {
  /** Bytes/s; 0 = no limit. */
  speedLimitBps?: number | null;
  maxActive?: number | null;
  maxConnections?: number | null;
  /** Smart throttle's automatic mode. */
  adaptive?: boolean | null;
}

export interface EffectiveSettings {
  speedLimitBps: number | null;
  maxActive: number;
  maxConnections: number;
  smartOn: boolean;
  adaptive: boolean;
}

export type BuiltInProfile = "default" | "fast" | "balanced" | "lowResource";

export interface ProfileInfo {
  id: string;
  /** Custom profiles only; built-in ones are named in the user's language. */
  name: string | null;
  builtIn: boolean;
  settings: ProfileSettings;
}

export interface Profiles {
  active: string;
  profiles: ProfileInfo[];
  /** The user's own settings (what Default uses, and what a profile leaves alone). */
  base: EffectiveSettings;
  /** What is in force now. */
  effective: EffectiveSettings;
}

export type ProfileAction =
  | { kind: "select"; id: string }
  | { kind: "create"; name: string; settings: ProfileSettings }
  | { kind: "duplicate"; id: string; name: string }
  | { kind: "update"; id: string; name?: string; settings?: ProfileSettings }
  | { kind: "delete"; id: string };

/** A quality of a stream (HLS / DASH). */
export interface StreamOption {
  id: string;
  label: string;
  bandwidth: number | null;
  width: number | null;
  height: number | null;
  codecs: string | null;
  group: string | null;
}

/** An audio or subtitle track of a stream. */
export interface TrackOption {
  id: string;
  label: string;
  language: string | null;
  group: string | null;
  default: boolean;
}

export interface MediaAnalysis {
  /** `site` = a video page read through yt-dlp (YouTube...). */
  kind: "hls" | "dash" | "site";
  title: string;
  durationSecs: number | null;
  /** Best first. */
  streams: StreamOption[];
  audio: TrackOption[];
  subtitles: TrackOption[];
  /** ffmpeg was found, so separate video and audio can be joined into one file. */
  combineAvailable: boolean;
  /** The link is a playlist: its videos (links stay in the app), `streams` holds the qualities for all of them. */
  playlist?: Playlist;
  /** The key `startPlaylist` takes (a playlist only). */
  playlistKey?: string | null;
  /** The link is one video of a playlist: the whole playlist can be read instead. */
  partOfPlaylist?: boolean;
}

export interface Playlist {
  title: string;
  /** How many videos the site says it has (may be more than `entries`). */
  total: number | null;
  entries: PlaylistEntry[];
  /** It has more videos than were read (at most 500). */
  truncated: boolean;
}

export interface PlaylistEntry {
  /** Position in the playlist (1-based): what `startPlaylist` takes. */
  index: number;
  title: string;
  durationSecs: number | null;
  /** False for a private, deleted, members-only or live video. */
  available: boolean;
}

export interface PlaylistRequest {
  key: string;
  items: number[];
  quality?: string;
  format?: string;
  subdir?: string;
  /** A folder picked in the native dialog (`api.pickFolder`): the app gets this token, never a path. */
  folderToken?: number;
  /** With `folderToken`: new files of this kind go to that folder from now on. */
  rememberFor?: FileKind;
  pending?: number;
}

export interface MediaRequest {
  url: string;
  stream?: string;
  /** A track id, `"none"`, or omitted for the default. */
  audio?: string;
  subtitles?: string[];
  subdir?: string;
  /** A folder picked in the native dialog (`api.pickFolder`): the app gets this token, never a path. */
  folderToken?: number;
  /** With `folderToken`: new files of this kind go to that folder from now on. */
  rememberFor?: FileKind;
  filename?: string;
  combine?: boolean;
  /** The file type: "mp4" | "mkv" | "webm", or (video pages) "mp3" | "m4a" | "opus" for only the sound. */
  format?: string;
  /** A video the browser handed over: its link and the browser's headers come from that request. */
  pending?: number;
}

/** `queued`: waiting for a free place (a few video downloads run at once); it starts on its own. */
export type MediaStatus = "queued" | "preparing" | "downloading" | "combining" | "completed" | "failed" | "cancelled" | "paused";

export interface MediaJob {
  id: number;
  title: string;
  host: string;
  status: MediaStatus;
  bytes: number;
  segmentsDone: number;
  segmentsTotal: number;
  percent: number | null;
  folder: string;
  files: string[];
  notes: string[];
  error: string | null;
  /** A stable name for `error` (`media_drm`, `http_404`...): the UI says it in the user's language. */
  errorCode: string | null;
  /** A video page read through yt-dlp: there are no pieces to count, only a percentage. */
  site: boolean;
  speedBps: number;
  etaSecs: number | null;
  /** Paused or failed with its pieces kept: Resume / Retry continues from them. */
  resumable: boolean;
  /** Can be watched now (the part downloaded so far, or the finished file). */
  playable: boolean;
  // ---- the details page (optional: older answers lack them) ----
  /** The video page or stream link. */
  url?: string;
  /** The quality chosen; null = the best. */
  quality?: string | null;
  /** The file type asked for; null = the default. */
  format?: string | null;
  audioOnly?: boolean;
  subtitles?: number;
  startedAtMs?: number;
  /** When it last stopped (finished, failed, cancelled, paused); null while it runs. */
  endedAtMs?: number | null;
  /** Running time before the current run (ms). */
  activeMs?: number;
  /** The current run started at; null when not running. */
  runningSinceMs?: number | null;
  /** Size of the saved file(s), once completed. */
  fileSize?: number | null;
  /** Times the app tried again on its own. */
  retries?: number;
  /** One video of a playlist: its name, its position in it, and how many were chosen with it. */
  playlist?: { title: string; index: number; count: number } | null;
}

/** What a downloaded file is, for sorting it into a folder. */
export type FileKind = "video" | "audio" | "image" | "document" | "archive" | "program" | "other";

export interface FolderName {
  kind: FileKind;
  /** The folder this kind goes into. */
  folder: string;
  defaultFolder: string;
  /** The folder remembered for this kind ("Remember this folder for ..."), if any. */
  remembered: string | null;
  /** That folder can be used now (else the usual place is used meanwhile). */
  rememberedAvailable: boolean;
}

/** Where downloads go and how they are sorted. */
export interface Storage {
  /** The folder new downloads go to. */
  root: string;
  /** The folder the app started with. */
  defaultRoot: string;
  isDefault: boolean;
  /** New files are sorted into a folder per type. */
  organize: boolean;
  folders: FolderName[];
}

/** A folder chosen in the native dialog. The UI keeps the token; the path is for display only. */
export interface PickedFolder {
  token: number;
  path: string;
}

export interface NewDownload {
  url: string;
  /** A folder picked in the native dialog (see `api.pickFolder`). */
  folderToken?: number;
  /** With `folderToken`: new files of this kind go to that folder from now on. */
  rememberFor?: FileKind;
  subdir?: string;
  filename?: string;
  priority?: Priority;
  category?: string;
  speedLimit?: number;
  checksum?: string;
  start?: boolean;
  referrer?: string;
  cookies?: string;
  userAgent?: string;
  username?: string;
  password?: string;
  /** The Smart Download Queue to put it in (default: the main queue). */
  queueId?: number;
  /** Local `YYYY-MM-DDTHH:MM`: added without starting, starts on its own then. */
  startAt?: string;
}

// ------------------------------------------------------------------ Smart Download Queue

/** When a queue may download. `days[0]` is Monday. */
export type QueueWhen =
  | { kind: "anytime" }
  | { kind: "between"; start: string; stop: string; days: boolean[] }
  | { kind: "startAt"; time: string; days: boolean[] };

export type ConnectionRule = "any" | "wifi" | "wired" | "notMobile";
export type ConnectionKind = "wifi" | "wired" | "mobile" | "other";

export interface QueueRules {
  when: QueueWhen;
  onlyWhenIdle: boolean;
  connection: ConnectionRule;
  /** Pause while other traffic is above this (bytes/s). */
  pauseAboveBps: number | null;
  /** Downloads bigger than this (bytes) move to this queue. */
  largeFilesOver: number | null;
}

/** Why a queue starts nothing right now. */
export type QueueGate = "open" | "paused" | "time" | "offline" | "connection" | "notIdle" | "busy";

export interface QueueSpan {
  from: string;
  to: string;
}

export interface QueueInfo {
  id: number;
  /** Empty for the main queue (named in the UI's language). */
  name: string;
  rules: QueueRules;
  paused: boolean;
  gate: QueueGate;
  opensAt: string | null;
  /** "Start queue" was pressed: it runs until it is empty. */
  forced: boolean;
  /** When it may download in the next 24 hours. */
  spans: QueueSpan[];
}

export interface Queues {
  queues: QueueInfo[];
  /** Smart Throttle is slowing downloads: Low-priority ones wait for a free line. */
  givingWay: boolean;
  idleKnown: boolean;
  online: boolean | null;
  connection: ConnectionKind | null;
  /** Local `YYYY-MM-DDTHH:MM` these were worked out at. */
  now: string;
}

export interface SaveQueue {
  id: number | null;
  name: string;
  rules: QueueRules;
}

export type QueueAction =
  | { kind: "start" }
  | { kind: "pause" }
  | { kind: "clearCompleted" }
  | { kind: "moveUp" }
  | { kind: "moveDown" }
  | { kind: "priority"; priority: Priority };

export type StartWhen = { kind: "now" } | { kind: "later" } | { kind: "at"; at: string };
export type QueueStep = "up" | "down" | "top";

export interface PlaceDownload {
  id: number;
  queueId?: number;
  start?: StartWhen;
  step?: QueueStep;
}

export type SpeedTarget =
  | { kind: "download"; id: number }
  | { kind: "global" }
  | { kind: "category"; name: string };

export interface ApiError {
  code: "invalid_input" | "not_found" | "invalid_state" | "engine" | "internal" | "forbidden";
  message: string;
}

/** One helper program for video sites (fetched by VeloxFetch itself). */
export interface ToolStatus {
  installed: boolean;
  fetching: boolean;
  /** Being unpacked from the installer's copy (nothing downloaded). */
  unpacking: boolean;
  canFetch: boolean;
  error: string | null;
  /** While fetching: bytes received and the file's size (0 = not known yet). */
  received: number;
  total: number;
}

export interface VideoTools {
  ytdlp: ToolStatus;
  deno: ToolStatus;
  ffmpeg: ToolStatus;
  /** An update was found: downloaded only if the user accepts (`answerVideoToolsUpdate`). */
  update: ToolsUpdate | null;
}

/** One of the required dependencies. */
export type ToolKey = "ytdlp" | "deno" | "ffmpeg";

/** Updates of the required dependencies offered to the user (crates/download-manager/src/manager/tool_updates.rs). */
export interface ToolsUpdate {
  tools: ToolKey[];
  /** Bytes to download (0: not known). */
  size: number;
}

/** "Use a new link": whether the new link gives the file the download started with (crates/download-manager/src/relink.rs). */
export type NewLinkVerdict = "verifiedSame" | "likelySame" | "differentResource" | "unknown";
export type NewLinkReason =
  | "etagMatch" | "bytesMatch" | "dateMatch" | "nothingToReuse"
  | "webPage" | "sizeChanged" | "etagChanged" | "dateChanged" | "bytesDiffer"
  | "sizeUnknown" | "sizeOnly" | "noRanges" | "noValidator" | "sameSource" | "unreachable";

export interface NewLinkOutcome {
  verdict: NewLinkVerdict;
  reason: NewLinkReason;
  /** Switched to the new link and continuing. Nothing is changed otherwise. */
  applied: boolean;
  /** "Continue anyway" may be offered (likely the same file). */
  canConfirm: boolean;
  httpStatus: number | null;
  /** Bytes already saved, kept whatever the outcome. */
  keptBytes: number;
  download: Download | null;
}
