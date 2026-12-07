import { sizeLabel } from './format.ts';

/**
 * One voice for notices, banners and empty states. Every string a notice, banner or empty state
 * shows lives here, grouped by screen, so scripts/test-copy-voice.js can lint them all.
 * (Native error messages, assistant output and the assistant system prompt are out of scope.)
 *
 * Voice
 *   - Plain, calm, second person. Sentence case. No "!", "Successfully", "Oops", "Uh oh",
 *     "Error:", emoji, ALL CAPS words (acronyms such as VPN, URL, RSS are fine) or ellipses.
 *   - Contractions: "Couldn't", "Can't". Never "Could not", "Cannot", "Please", or a sentence that starts "Unable to" or "Failed to".
 *
 * Notices (toasts)
 *   - Say what happened in the past tense, or what is true now. At most 12 words. Ends with a period.
 *   - An error names the cause in plain words. When the user can do something, the notice carries an
 *     action (Undo, Retry, Open settings), matching AGENTS.md rule 8 (errors) and components/detail/errorActions.ts.
 *     Do not repeat that mapping here.
 *
 * Banners
 *   - A title of at most 8 words with no period, then an optional body of at most 16 words that ends
 *     with a period. At most one action.
 *
 * Empty states
 *   - A title saying what is empty: at most 5 words, no period.
 *   - One line saying how to fill it: at most 16 words, ends with a period.
 *   - At most one primary action. The same structure on every screen.
 *   - A body that comes from the engine at run time (an error message) is passed in by the screen.
 *
 * Glossary: the same word for the same thing everywhere.
 *   - transfer: any item in the Transfers list. The tab, filters and bulk actions say "transfers".
 *   - torrent: an item added from a magnet link or a .torrent file ("Add torrent", the torrent screen).
 *   - download: an item added from a web link ("Add download"), and the act of downloading.
 *   - magnet link: never "magnet URL". folder: never "directory" or "path".
 *   - source: a place Search looks in. Never "provider" or "indexer" on screen.
 *   Known outliers left alone because they come from outside this file: native error messages
 *   ("already in your list") and the assistant ("Already in your downloads").
 */

export const glossary = {
  transfer: { use: 'transfer', avoid: [/\byour list\b/i, /\bqueue item\b/i] },
  torrent: { use: 'torrent', avoid: [/\btorrent url\b/i] },
  magnet: { use: 'magnet link', avoid: [/\bmagnet url\b/i] },
  folder: { use: 'folder', avoid: [/\bdirectory\b/i, /\bfile path\b/i] },
  source: { use: 'source', avoid: [/\bprovider\b/i, /\bindexer\b/i] },
} as const;

/** Words that may be written in capitals. */
export const ACRONYMS = ['VPN', 'URL', 'RSS', 'SD', 'DHT', 'IP', 'ID', 'USB', 'UI', 'OK', 'API', 'VLC', 'HTTP', 'HTTPS', 'UPnP'] as const;

/** Capitalised words that may appear mid-sentence. */
export const PROPER_WORDS = ['Maglev', "Maglev's", 'Android', 'Transfers', 'Wi-Fi', 'Atom', 'Settings', 'Search', 'Feeds', 'Undo', 'Retry', 'Install', 'Remove'] as const;

const toName = (s: string | number) => String(s);

// ---------------------------------------------------------------------------------------------
// Notices
// ---------------------------------------------------------------------------------------------
export const notices = {
  /** Used by more than one screen. */
  common: {
    retryFailed: "Couldn't try again.",
  },
  /** Inline errors set by a screen and shown in a banner or sheet. */
  inline: {
    notTorrentFile: "That isn't a .torrent file.",
    openFileFailed: "Couldn't open that file.",
    clipboardEmpty: 'Your clipboard is empty.',
    startDownloadFailed: "Couldn't start this download.",
    folderPickerFailed: "Couldn't open the folder picker. Try again.",
    folderNotDirect: "Maglev can't save straight into that folder. Pick another one.",
    storageRefused: 'Storage access was refused. Files are saved in app storage instead.',
    readFileFailed: "Couldn't read that file. Pick another one.",
    removeTorrentFailed: "Couldn't remove this torrent. Try again.",
    shareFailed: "Couldn't share. Try again.",
    resumeFailed: "Couldn't resume the torrent.",
    streamFailed: "Couldn't start the stream.",
    noPlayer: 'No video player found. Install VLC or another player.',
    readInfoFailed: "Couldn't read torrent info.",
    apiKeyFailed: "Couldn't save the API key on this device. Try again.",
  },
  /** context/EngineContext.tsx */
  engine: {
    removed: (name: string | number) => `Removed ${toName(name)}.`,
    removedMany: (count: string | number) => `Removed ${toName(count)} transfers.`,
    removeFailed: (name: string | number) => `Couldn't remove ${toName(name)}. Try again.`,
    removeFailedMany: (count: string | number) => `Couldn't remove ${toName(count)} transfers. Try again.`,
    pauseFailed: (label: string | number) => `Couldn't pause ${toName(label)}. Try again.`,
    resumeFailed: (label: string | number) => `Couldn't resume ${toName(label)}. Try again.`,
    pauseAllFailed: "Couldn't pause all. Try again.",
    resumeAllFailed: "Couldn't resume all. Try again.",
    downloadActionFailed: (verb: string | number) => `Couldn't ${toName(verb)}. Try again.`,
  },
  /** Multi-select actions on Transfers. */
  bulk: {
    someFailed: (done: string | number, failed: string | number, verb: string | number) =>
      `${toName(verb)} ${toName(done)}. Couldn't finish ${toName(failed)}.`,
    allFailed: (failed: string | number, verb: string | number) => `Couldn't ${toName(verb)} ${toName(failed)}.`,
  },
  browser: {
    popup: 'Blocked a pop-up.',
    scheme: 'Blocked a link that opens another app.',
    permission: 'Blocked a request for your camera, mic or location.',
    drm: "This video is protected. Maglev can't save it.",
    blob: "This player streams in a way Maglev can't save.",
    linkCopied: 'Link copied.',
    linkCopyFailed: "Couldn't copy the link.",
    addedToTransfers: 'Added to Transfers.',
    /** The summary after a batch. `duplicate` is files already in Transfers. */
    batchDone: (added: string | number, duplicate: string | number, failed: string | number) => {
      const a = Number(added);
      const d = Number(duplicate);
      const f = Number(failed);
      if (a === 0 && d === 0) return `Couldn't add ${f} ${f === 1 ? 'file' : 'files'}.`;
      return [a > 0 ? `Added ${a}.` : '', d > 0 ? `${d} already in Transfers.` : '', f > 0 ? `${f} failed.` : ''].filter(Boolean).join(' ');
    },
    adsAllowed: (site: string | number) => `Blocking off on ${toName(site)}.`,
    adsBlocked: (site: string | number) => `Blocking on for ${toName(site)}.`,
    listAddressAdded: 'List address added.',
    dataCleared: 'Browsing data cleared.',
    dataClearFailed: "Couldn't clear browsing data.",
    historyCleared: 'History cleared.',
    historyClearFailed: "Couldn't clear history.",
    historyRemoved: 'Removed from history.',
    historyHostRemoved: (count: string | number, host: string | number) =>
      `Removed ${toName(count)} ${Number(count) === 1 ? 'page' : 'pages'} from ${toName(host)}.`,
    historyRemoveFailed: "Couldn't remove that page.",
    historyRestoreFailed: "Couldn't bring it back.",
    /** Filter list update errors, keyed by the native error code. Blocking always keeps the lists in use. */
    listError: {
      BLOCKED: 'Blocked by your network settings.',
      INVALID_STATE: 'Blocking is busy. Try again in a moment.',
      OTHER: "Couldn't update the lists. Blocking still uses the copies on your phone.",
    },
  },
  addDownload: {
    duplicate: 'This link is already in Transfers.',
    /** Shown on Add a link above the name of the finished download that has the same link. */
    alreadyDownloaded: 'You already downloaded this.',
  },
  addTorrent: {
    addedWaiting: 'Added. You can choose files once its details arrive.',
    addFailed: 'Something went wrong. Try again.',
  },
  detail: {
    keepOneFile: 'Keep at least one file.',
    skippedSome: (n: number | string) => `Skipped ${n} ${Number(n) === 1 ? 'file' : 'files'}. Finished files can't be skipped. Use Remove.`,
    finishedCantSkip: "Finished files can't be skipped. Use Remove to delete them.",
    priorityFailed: "Couldn't change the file priority.",
    lookingForPeers: 'Looking for more peers.',
    retryIn: (seconds: string | number) => `Try again in ${toName(seconds)} s.`,
    peersFailed: "Couldn't ask for more peers.",
    magnetCopied: 'Magnet link copied.',
    magnetCopyFailed: "Couldn't copy the magnet link.",
    magnetShareFailed: "Couldn't share the magnet link.",
    torrentSaveFailed: "Couldn't save the .torrent file.",
    limitFailed: "Couldn't change the speed limit.",
    moving: 'Moving files.',
    checking: 'Checking files.',
    openFolderFailed: "Couldn't open the folder.",
    stateFailed: "Couldn't change the torrent state.",
    resumedToStream: 'Resumed to stream.',
  },
} as const;

// ---------------------------------------------------------------------------------------------
// Banners (inline notices with a title, an optional body and at most one action)
// ---------------------------------------------------------------------------------------------
export const banners = {
  settings: {
    notificationsOff: { title: 'Notifications are off', body: 'Downloads may stop in the background.' },
    batteryRestricted: { title: 'Android may stop downloads to save battery' },
    legacyStorageDenied: { title: 'Storage access denied', body: 'Files are saved in app storage instead.' },
  },
  storage: {
    folderAccessLost: { title: 'Folder access lost', body: 'Maglev can no longer write to your chosen folder.' },
    appStorageFallback: { title: 'Files are saved in app storage', body: "The download folder isn't available right now." },
  },
  browser: {
    installer: { title: 'This is an app installer', body: 'Only download it if you trust the site.' },
    sslRefused: { title: "Couldn't open this page securely", body: "The site's certificate isn't trusted, so Maglev stopped." },
    localRefused: { title: 'Blocked a device on your network', body: "Pages can't send you there. Type the address yourself if you trust it." },
    streamProtected: { title: 'This video is protected' },
    streamLive: { title: 'This is a live stream' },
    streamUnsupported: { title: "Maglev can't save this kind of stream" },
    streamFailed: { title: "Couldn't read this stream" },
  },
  addDownload: {
    notEnoughSpace: { title: 'Not enough space', body: 'Free up some storage, then try again.' },
  },
  addTorrent: {
    addFailed: { title: "Couldn't add this torrent" },
  },
  feeds: {
    loadFailed: (name: string | number) => ({ title: `Couldn't load ${toName(name)}` }),
  },
  transfers: {
    magnetInClipboard: { title: 'Add the magnet you copied?' },
    torrentLinkInClipboard: { title: 'Add the torrent link you copied?' },
    linkInClipboard: { title: 'Add the link you copied?' },
  },
  detail: {
    updatesPaused: { title: 'Updates paused' },
    torrentProblem: { title: 'This torrent has a problem' },
    deleteFailed: { title: "Couldn't delete" },
    removeFailed: { title: "Couldn't remove" },
    shareFailed: { title: "Couldn't share" },
    actionFailed: { title: "Couldn't do that" },
    moveFailed: { title: "Couldn't move" },
  },
  sources: {
    unsafe: { title: 'Unsafe source' },
  },
} as const;

// ---------------------------------------------------------------------------------------------
// Empty states: a title (what is empty) and a body (how to fill it)
// ---------------------------------------------------------------------------------------------
/** Prompt shown when switched-off sources could have answered. */
export const SEARCH_TURN_ON_MORE = 'Turn on more sources';
export const offSourcesSentence = (k: number): string => (k === 1 ? '1 more source is off.' : `${k} more sources are off.`);

export const empty = {
  transfers: {
    none: { title: 'Nothing downloading', body: 'Paste a link to a video, file, magnet or torrent, or find something.' },
    /** Under the finder tiles: the Share route, which the screen's buttons don't cover. */
    shareHint: 'In another app, tap "Share", then Maglev.',
    noMatch: { title: 'No matching transfers', body: 'Try a different search.' },
    noneInFilter: (filter: string | number) => ({
      title: `No ${toName(filter).toLowerCase()} transfers`,
      body: 'Pick another filter to see more.',
    }),
  },
  search: {
    unavailable: { title: 'Search is unavailable right now', body: 'Check your connection and try again.' },
    noSource: { title: 'No source covers this category', body: 'Turn on a source that searches it.' },
    idle: (sources: number | string) => ({
      title: `Search ${toName(sources)} ${Number(sources) === 1 ? 'source' : 'sources'} at once`,
      body: 'Tap the box to see your recent searches.',
    }),
    noAnswer: { title: 'No source answered', body: 'Check your connection or try other sources.' },
    /** `off`: the sources that are switched off and could have answered. */
    noResults: (query: string | number, off = 0) => ({
      title: 'No results',
      body: `Nothing matches "${toName(query)}". Try fewer words or another category.${off > 0 ? ` ${offSourcesSentence(off)}` : ''}`,
    }),
  },
  feeds: {
    none: { title: 'No feeds yet', body: 'Follow a feed to see new releases here.' },
    nothingNew: { title: 'Nothing new yet', body: 'Pull down to check for new releases.' },
  },
  addTorrent: {
    noFiles: { title: 'No files listed', body: 'This torrent has no files to choose from.' },
    noMatchingFiles: { title: 'No files match', body: 'Try a different search or clear the filter.' },
    duplicate: { title: 'Already in Transfers', body: 'This torrent is already added.' },
    timedOut: { title: "Couldn't find torrent info" },
    timedOutMagnet: 'No peers answered in time. Retry, or add it anyway and Maglev keeps looking.',
    timedOutFile: 'No peers answered in time.',
    readFailed: { title: "Couldn't read this torrent" },
  },
  addDownload: {
    waitingForNetwork: { title: 'Waiting for Wi-Fi' },
    deviceOnNetwork: { title: 'A device on your network' },
    badLink: { title: "Couldn't use this link" },
  },
  detail: {
    notFound: { title: 'Torrent not found', body: 'It may have been removed.' },
    /** The page of a link download whose id is not in the list (removed, or a stale link). */
    downloadNotFound: { title: 'Download not found', body: 'It may have been removed.' },
    loadFailed: { title: "Couldn't load this torrent" },
    noFiles: { title: 'No files yet', body: 'File info appears once the torrent has its metadata.' },
    noMatchingFiles: { title: 'No files match', body: 'Try a different search or clear the filter.' },
    peersUnavailable: (connected: string | number) => ({
      title: "Peer details aren't available yet",
      body: `${toName(connected)} connected. The list fills in shortly.`,
    }),
    noPeers: { title: 'No peers connected', body: 'Peers show up while the torrent is running.' },
    noTrackers: { title: 'No trackers', body: 'Peers can still be found without one. Add a tracker to look for more.' },
  },
  browser: {
    start: { title: 'Nothing open yet', body: 'Type an address or search for something above.' },
    crashed: { title: 'This page stopped working', body: 'Reload to try it again.' },
    noFiles: { title: 'No files found yet', body: 'Play a video or open a page with files. Maglev lists what it finds here.' },
    noAllowedSites: { title: 'No allowed sites', body: 'Sites where you turn blocking off show up here.' },
    historyEmpty: { title: 'No history yet', body: 'Pages you open in the browser show up here.' },
    historyOff: { title: 'History is off', body: 'Turn it on in the browser settings to keep pages you open.' },
    historyNoResults: { title: 'No matches', body: 'Try another word or part of an address.' },
    historyFailed: { title: "History isn't available", body: "Maglev couldn't open it. Try again." },
  },
  engineError: {
    title: "The downloader didn't start",
  },
  /** utils/addErrorNotice.ts, app/add-torrent.tsx, app/engine-error.tsx */
  engineStopped: {
    title: 'The downloader stopped',
    noReason: "It couldn't be started again.",
  },
} as const;

/**
 * The Filter files box on Add torrent and on a torrent's Files tab, and the buttons that act on the files that match.
 * Short labels and button names, not sentences.
 */
export const addTorrentFilterCopy = {
  placeholder: 'Filter files',
  clear: 'Clear file filter',
  label: 'Filter files by name',
  clearButton: 'Clear filter',
  match: 'match',
  matches: 'matches',
  selectAllMatching: 'Select all matching files',
  selectAll: 'Select all files',
  deselectAllMatching: 'Deselect all matching files',
  deselectAll: 'Deselect all files',
  /** Files tab: starts selecting with every matching file ticked, so First, Normal, Skip or Remove act on them. */
  selectThese: 'Select these',
} as const;

/** The selection card on Add torrent: how many files are ticked and whether they fit on the phone. */
export const addTorrentSpaceCopy = {
  selected: (n: number, of: number) => `${n} of ${of} selected`,
  fits: (leaves: string, afterOthers: boolean) => `Fits. Leaves ${leaves} free${afterOthers ? ' after your other downloads finish' : ''}.`,
  tight: (leaves: string, afterOthers: boolean) => `Tight fit. Leaves ${leaves} free${afterOthers ? ' after your other downloads finish' : ''}.`,
  over: (over: string, othersUseRest: boolean) =>
    `${over} over the line. Untick files to fit.${othersUseRest ? ' Your other downloads are using the rest.' : ''}`,
  picked: (size: string) => `${size} picked`,
  roomFor: (size: string) => `Room for ${size}`,
  biggestFirst: 'Biggest first',
  biggestFirstHint: 'Untick the largest files until the rest fits',
  skipToFit: 'Untick this and it fits',
  stagingMaglev: 'Maglev storage',
  stagingTarget: 'Target folder',
  stagingFree: (size: string) => `${size} free`,
  stagingNote: 'Files wait in Maglev storage before they move, so room there counts twice.',
  barLabel: (picked: string, room: string, over: boolean) =>
    `${picked} picked. Room for ${room}.${over ? ' Over the room.' : ''}`,
} as const;

/** Labels for browser history: the screen, the suggestions, the clear sheet and its settings. */
/** The full-screen address surface while the address bar is being edited. */
export const addressCopy = {
  back: 'Back',
  clear: 'Clear',
  thisPage: 'This page',
  copyLink: 'Copy link',
  share: 'Share',
  edit: 'Edit address',
  bookmarks: 'Bookmarks',
  recent: 'Recent',
  surfaceLabel: 'Address suggestions',
  searchFor: (engine: string, text: string) => `Search ${engine} for \u201c${text}\u201d`,
  goTo: (address: string) => `Go to ${address}`,
  addMagnet: 'Add this magnet link',
  copiedLink: 'Link you copied',
  copiedMagnet: 'Magnet link you copied',
  copiedText: 'Search for text you copied',
  fill: (title: string) => `Put ${title} in the address bar`,
} as const;

export const historyCopy = {
  title: 'History',
  menuRow: 'History',
  searchPlaceholder: 'Search history',
  searchLabel: 'Search history',
  clear: 'Clear history',
  clearLabel: 'Clear history',
  today: 'Today',
  yesterday: 'Yesterday',
  rowMenuLabel: (title: string | number) => `Options for ${title}`,
  remove: 'Remove',
  removeHost: (host: string | number) => `Remove all from ${host}`,
  loadMore: 'Loading more',
  retry: 'Retry',
  suggestionsLabel: 'Suggestions from history',
  bookmarkHint: 'Bookmark',
  /** The ⋮ sheet title: with a page open, and on a blank tab. */
  menuTitlePage: 'This page',
  menuTitleBlank: 'Browser',
  /** "Recent" on the new-tab page. */
  recent: { title: 'Recent', label: 'Recent pages', seeAll: 'See all', seeAllLabel: 'See all history' },
  settings: {
    section: 'History',
    private: 'Private browsing',
    privateSubtitle: "Don't keep history or open tabs, and clear cookies and cached pages from sites you visit when you leave the browser. Site storage and third-party cookies can stay.",
    privateIndicator: 'Private browsing is on',
    keepSiteChoices: 'Keep pop-up and ad choices from private tabs',
    keepSiteChoicesSubtitle:
      'Off: sites you allow or block in a private tab go back to normal when you leave private browsing.',
    save: 'Save history',
    saveSubtitle: 'Keeps the pages you open on this phone.',
    suggest: 'Suggest from history',
    suggestSubtitle: 'Shows matching pages while you type an address.',
    clearOnClose: 'Clear history when Maglev closes',
    clearOnCloseSubtitle: 'Clears history when you close Maglev, and again when it next starts.',
    open: 'History',
    clear: 'Clear history',
  },
  sheet: {
    rangeTitle: 'Clear history',
    rangeSubtitle: 'Removes pages you opened in the browser.',
    dataTitle: 'Clear browsing data',
    dataSubtitle: 'Cookies sign you out of sites. Clearing them also resets the checks Search passed with Cloudflare.',
    ranges: { hour: 'Last hour', today: 'Today', week: 'Last 7 days', all: 'All time' },
    history: 'History',
    cookies: 'Cookies and site data',
    cache: 'Cache',
    clear: 'Clear',
    cancel: 'Cancel',
    retry: 'Retry',
    clearing: 'Clearing',
  },
} as const;

/** Labels for browser tabs, the link menu and pop-ups. */
export const browserTabs = {
  tabButtonLabel: (count: number | string) => `Tabs, ${count} open`,
  /** Shown in the tab button above 99. */
  tabButtonMany: ':D',
  switcher: {
    title: 'Tabs',
    newTab: 'New tab',
    menuLabel: 'Tab options',
    closeAll: 'Close all tabs',
    closeTabLabel: (title: string | number) => `Close ${title}`,
    blankTitle: 'New tab',
  },
  closedTab: 'Tab closed.',
  closedAll: 'All tabs closed.',
  undo: 'Undo',
  capNotice: 'You have 50 tabs open. Close some to open more.',
  longPress: {
    openNewTab: 'Open in new tab',
    openBackground: 'Open in background tab',
    copyLink: 'Copy link',
    downloadLink: 'Download link',
    shareLink: 'Share link',
    openImageNewTab: 'Open image in new tab',
    downloadImage: 'Download image',
    copyImageLink: 'Copy image link',
    shareImageLink: 'Share image link',
    addTorrent: 'Add torrent',
  },
  openedInNewTab: 'Opened in a new tab.',
  switchTo: 'Switch',
  popup: {
    windowTitle: 'This page wants to open a pop-up',
    redirectTitle: 'This page wants to take you to another site',
    appTitle: 'This link wants to open another app',
    open: 'Open',
    block: 'Block',
    alwaysAllow: (host: string | number) => `Always allow on ${host}`,
    moreBlocked: (n: number | string) => `and ${n} more blocked`,
    noApp: 'No app can open this link.',
  },
  thisPage: {
    popupsRow: 'Pop-ups',
    blockedOnPage: (n: number | string) => `${n} blocked on this page`,
    clearSiteRow: "Clear this site's data",
    clearSiteTitle: "Clear this site's data?",
    clearSiteBody: (host: string) => `You'll be signed out of ${host}.`,
    clearSiteAction: 'Clear',
    clearSiteDone: "Cleared this site's data",
  },
  settings: {
    section: 'Pop-ups and redirects',
    ask: 'Ask me',
    block: 'Always block',
    allow: 'Always allow',
    allowedSites: 'Sites allowed to open pop-ups',
    remove: 'Remove',
    darkPages: 'Dark pages',
    darkPagesSubtitle: 'Darken pages that only have a light look, when Maglev is dark.',
  },
} as const;

/** Labels on the browser's found-files list. Short field names, not notices. */
export const foundTray = {
  title: 'Files',
  count: (n: string | number) => `${n} found on this page`,
  clear: 'Clear',
  clearLabel: 'Clear the list of found files',
  remove: (name: string | number) => `Remove ${name} from the list`,
  hideSmall: 'Hide small files',
  hidden: (n: string | number) => `${n} hidden`,
  showHidden: (n: string | number) => `Show ${n} hidden small files`,
  hideAgain: 'Hide small files again',
  inTransfers: 'In Transfers',
  view: 'View',
  downloading: (n: string | number) => `${n} downloading`,
  downloadingLabel: (text: string) => `${text}. Open Transfers`,
  selectAll: 'Select all',
  selectNone: 'Select none',
  cancelSelect: 'Cancel',
  downloadN: (n: string | number) => `Download (${n})`,
  copyLink: 'Copy link',
  selectedLabel: (n: string | number) => `${n} selected`,
  capNote: (n: string | number) => `Up to ${n} files at once.`,
  batchTitle: (n: string | number) => `Download ${n} files`,
  batchKnown: (size: string) => `${size} in total`,
  unknownSizes: (n: string | number) => (Number(n) === 1 ? '1 file has no known size, so it is not counted.' : `${n} files have no known size, so they are not counted.`),
  scanAgain: 'Scan again',
  scanAgainLabel: 'Forget this list and scan the page again',
  undo: 'Undo',
  removed: (name: string | number) => `Removed ${name}.`,
  cleared: (n: string | number) => `Cleared ${n} files.`,
} as const;

/** Labels for the one-download folder choice in the browser's download sheet. Short field names. */
export const saveTo = {
  title: 'Save to',
  defaultFolder: 'Default folder',
  subfolder: 'Subfolder',
  namePlaceholder: 'Folder name',
  onlyThis: 'Only for this download.',
  nameNeeded: 'Type a folder name to continue.',
} as const;

/** Labels on the browser's stream sheet. Not linted as notices; they are short field names. */
export const streamSheet = {
  title: 'Video stream',
  reading: 'Reading the stream',
  quality: 'Quality',
  audio: 'Audio',
  name: 'Name',
} as const;

// ---------------------------------------------------------------------------------------------
// Onboarding: what each step says. Plain, concrete, no hype.
// ---------------------------------------------------------------------------------------------
export const onboarding = {
  welcome: {
    title: 'Download almost any link',
    body: 'Share it to Maglev, or paste it here. Torrents work too.',
    detail: 'Search many sources at once, find videos in the browser, and follow feeds for new releases.',
  },
  notifications: {
    title: 'Know when it is done',
    body: 'Maglev tells you when a download finishes, and shows progress while it runs in the background.',
  },
  folder: {
    title: 'Download folder',
    body: 'Finished files are saved here. You can change it later in Settings.',
  },
  background: {
    title: 'Keep running',
    body: 'Android may stop downloads to save battery. Allow Maglev to keep running?',
  },
  mobileData: {
    title: 'Download on mobile data?',
    body: 'Large downloads can use a lot of your data plan.',
  },
};
/** The + button's menu (components/add/AddMenuSheet.tsx). */
export const addMenu = {
  title: 'Add',
  magnet: 'Magnet link',
  copyFirst: 'Copy a link first',
  typeHint: 'Enter any link, including a magnet link',
  fileHint: 'Pick one from your phone',
  searchHint: 'Look in your sources',
  browseHint: 'Find a file or video on a web page',
} as const;

// ---------------------------------------------------------------------------------------------
// Mobile data note on the add screens (one quiet line; the size is formatted at run time)
// ---------------------------------------------------------------------------------------------
/**
 * The one line the add screens show under the size. Null when there is nothing to say: not on mobile data,
 * or on mobile data with Wi-Fi only off and no known size. With Wi-Fi only on the download waits, so the
 * size doesn't matter.
 */
export function mobileDataLine(onMetered: boolean, wifiOnly: boolean, sizeBytes: number | null, exact = true): string | null {
  if (!onMetered) return null;
  if (wifiOnly) return 'This waits for Wi-Fi.';
  if (sizeBytes == null || !(sizeBytes > 0)) return null;
  return `You're on mobile data. This is ${sizeLabel(sizeBytes, exact)}.`;
}
/**
 * Settings > Interface > Font. Each description is linted by scripts/test-copy-voice.js like a
 * banner body: at most 16 words, ends with a period. The sample is a made-up file shown in each style.
 */
export const fontStyleCopy = {
  label: 'Font',
  hint: 'Applies as soon as you pick it.',
  sampleName: 'Big Buck Bunny 1080p',
  sampleSize: '691 MB',
  options: [
    { value: 'clean', title: 'Clean', description: 'Easy to read. Inter for titles, names and numbers.' },
    { value: 'retro', title: 'Retro', description: 'Pixel titles and fixed-width numbers, like an old terminal.' },
    { value: 'mono', title: 'Mono', description: 'Fixed-width titles, names and numbers. Labels and text stay easy to read.' },
  ],
} as const;

/** Settings > Interface > Tabs. */
export const tabsCopy = {
  label: 'Tabs',
  hint: 'Choose which tabs show and their order. Applies as soon as you change it.',
  reorderHint: 'Hold a tab and drag to reorder.',
  alwaysShown: 'Always shown',
  assistantNote: 'Turn the Assistant on in Settings to add its tab here.',
  names: {
    index: 'Transfers',
    search: 'Search',
    feeds: 'Feeds',
    assistant: 'Assistant',
    browse: 'Browser',
    settings: 'Settings',
  },
} as const;

/** Settings > Appearance > App icon. The hint is linted like a banner body: at most 16 words, ends with a period. */
export const appIconCopy = {
  label: 'App icon',
  hint: 'Changes when you leave Maglev. Your home screen may take a moment to update.',
  /** "Teal app icon, selected" */
  a11y: (name: string, selected: boolean) => `${name} app icon${selected ? ', selected' : ''}`,
} as const;

/** The screen shown when a screen crashes, and the crash log row in Settings > About. */
export const errorScreenCopy = {
  title: 'Something went wrong',
  body: 'Maglev hit a problem on this screen. Reload to try again.',
  reload: 'Reload',
  copy: 'Copy crash report',
  copied: 'Report copied',
  copyFailed: 'Couldn\'t copy the report',
  about: {
    title: 'Crash report',
    subtitle: 'Saved on this phone only. Nothing is sent.',
    clear: 'Clear crash log',
  },
} as const;

// ---------------------------------------------------------------------------------------------
// play (0.19: Play while downloading)
// ---------------------------------------------------------------------------------------------
export const playCopy = {
  label: 'Play',
  a11y: (name: string) => `Play ${name}`,
  needsResume: 'Resume the download first.',
  storageFull: 'Phone storage is full. Free up space to keep downloading.',
  noFile: "There's nothing to play in this torrent yet.",
  failed: "Couldn't start playing.",
  resumedToPlay: 'Resumed so it can play.',
} as const;

// ---------------------------------------------------------------------------------------------
// storage (0.19: low-storage protection and the Free up space screen)
// ---------------------------------------------------------------------------------------------
export const storageCopy = {
  /** Same words as the notification: StorageGuard.PAUSED_TITLE / PAUSED_TEXT. */
  pausedTitle: 'Paused: phone storage is almost full',
  freeUp: 'Free up space',
  screenTitle: 'Free up space',
  freeLabel: 'Free now',
  reserveLabel: 'Kept free for your phone',
  unknown: '—',
  listTitle: 'Finished downloads, largest first',
  emptyTitle: 'Nothing finished to remove',
  emptyBody: 'Finished torrents and downloads show up here, largest first.',
  removeAction: 'Remove and delete files',
  removeSelected: (n: number) => `Remove and delete ${n} ${n === 1 ? 'item' : 'items'}`,
  confirmTitle: 'Delete files from your phone?',
  confirmBody: (count: number, size: string) =>
    `This removes ${count} ${count === 1 ? 'item' : 'items'} and deletes ${size} from your phone. There is no undo.`,
  removed: (count: number) => `Removed ${count} ${count === 1 ? 'item' : 'items'}.`,
  removeFailed: "Couldn't remove everything. Try again.",
  selectNone: 'Select none',
  selectAll: 'Select all',
} as const;

export const sortByTypeCopy = {
  toggle: {
    title: 'Sort by type',
    subtitle: 'New downloads go into a folder for their type, like Videos or Music.',
  },
  section: {
    title: 'Type folders',
    caption: 'Only new downloads are sorted. Files you already have stay where they are. A folder you pick for one download is used as it is.',
    captionOff: 'Turn on Sort by type to rename these.',
  },
  subtitles: {
    videos: 'Films, episodes, clips and subtitles',
    music: 'Songs, albums, audio-only downloads',
    documents: 'PDFs, books, text and office files',
    archives: 'Zip, RAR, 7z and disc images',
    apps: 'APK files',
    images: 'Photos and pictures',
    other: 'Anything else',
  },
  examples: {
    videos: 'Goes here: mp4, mkv, avi, mov and more.',
    music: 'Goes here: mp3, flac, m4a, opus and more.',
    documents: 'Goes here: pdf, epub, docx, txt and more.',
    archives: 'Goes here: zip, rar, 7z, iso and more.',
    apps: 'Goes here: apk, xapk, apks, aab and more.',
    images: 'Goes here: jpg, png, webp, heic and more.',
    other: 'Goes here: bin, cue and anything else.',
  },
  unwritableBanner: {
    title: (folderName: string) => `${folderName} folder can't be used`,
    body: (rootName: string) =>
      `New downloads for this type go straight into ${rootName} instead. Rename the folder or check it in Files.`,
    action: 'Rename',
  },
  renameSheet: {
    title: (folderName: string) => `Rename the ${folderName} folder`,
    label: 'Folder name',
    help: 'Files already in the old folder stay there.',
    rename: 'Rename',
    useDefault: (def: string) => `Use "${def}"`,
    cancel: 'Cancel',
    emptyError: 'Enter a folder name.',
    takenError: (otherName: string) => `${otherName} already uses this name.`,
  },
  preview: {
    sortedByType: 'Sorted by type',
    pickedAsIs: 'A folder you pick is used as it is.',
    sortedCopiedWhenDone: 'Sorted by type. Copied here when the download finishes.',
    torrentLargestDecides: (fileName: string) => `Sorted by type. The largest file you ticked decides: ${fileName}.`,
    pickedWhenItStarts: 'Folder: picked when it starts',
    batchSaveTo: (root: string) => `Save to ${root}, each file in its type folder.`,
    unwritableFallback: (folderName: string, rootName: string) =>
      `The ${folderName} folder can't be used, so this goes to ${rootName}.`,
  },
  transferRow: {
    savedToRoot: (rootName: string) => `Done · Saved to the ${rootName} folder`,
  },
  detailBanner: {
    title: (rootName: string) => `Saved to the ${rootName} folder`,
    body: (folderName: string) => `Maglev couldn't write to ${folderName}, so it saved here.`,
  },
} as const;

// ---- backup (Settings > Backup and restore) ----
export const backupCopy = {
  title: 'Backup and restore',
  export: { title: 'Export backup', subtitle: 'Save your settings, bookmarks and lists to one file.' },
  restore: { title: 'Restore from backup', subtitle: 'Pick a backup file from this phone.' },
  includeStats: { title: 'Include stats', restore: 'Stats', note: 'Stats include the names of what you downloaded.' },
  last: (when: string) => `Last backup ${when}`,
  never: 'No backup yet',
  secrets: 'Passwords, API keys and tokens are never saved in a backup.',
  notIncluded: 'Downloaded files, browsing history, chat history and the crash log are not included.',
  exportDone: (name: string) => `Saved ${name}`,
  exportFailed: "Couldn't save the backup",
  readFailed: "Couldn't read that file",
  previewTitle: 'Restore this backup',
  partsHeader: 'What to restore',
  parts: {
    settings: 'Settings',
    search: 'Search sources',
    feeds: 'Feeds and rules',
    schedule: 'Schedule',
    assistant: 'Assistant',
    torrents: 'Torrents',
    downloads: 'Downloads',
  },
  torrentsNote: 'Torrents and downloads are added paused. Files are not in the backup, so Maglev checks the saved folder first.',
  settingsConfirm: {
    title: 'Replace your settings?',
    body: 'The settings in this backup replace the ones on this phone. Bookmarks are added to yours.',
    action: 'Replace and restore',
  },
  restoreAction: 'Restore',
  restoring: 'Restoring',
  doneTitle: 'Restore finished',
  added: (n: number) => `${n} added`,
  skipped: (n: number) => `${n} already here, skipped`,
  failed: (n: number) => `${n} couldn't be added`,
  defaultFolder: (n: number) => `${n} saved to the default folder, because the old folder isn't on this phone`,
  sortFoldersReset: (defaults: string[]) =>
    defaults.length === 1
      ? `Restored. One folder name wasn't valid, so ${defaults[0]} went back to its default.`
      : `Restored. Some folder names weren't valid, so ${defaults.join(', ')} went back to their defaults.`,
  restartNote: 'Some changes show after you restart Maglev.',
  startAll: 'Start all',
  started: (n: number) => `Started ${n}`,
  done: 'Done',
} as const;

// region quick share
/** The card that floats over the app you shared from. Mirrored in share/QuickShareText.kt; scripts/test-quick-share.js keeps them equal. */
export const quickShareCopy = {
  setting: {
    title: 'Add without asking',
    subtitle: 'Shared magnets, torrent files and file links start at once. Web pages still show the card.',
  },
  gettingDetails: 'Getting details…',
  magnetName: 'Magnet link',
  torrentName: 'Torrent file',
  adding: 'Adding…',
  sizeUnknown: 'Size unknown',
  savesTo: 'Saves to',
  download: 'Download',
  downloadAnyway: 'Download anyway',
  openInMaglev: 'Open in Maglev',
  freeUpSpace: 'Free up space',
  findVideos: 'Find videos on this page',
  close: 'Close',
  webPage: 'This is a web page, not a file',
  /** A link whose name doesn't say what it is, while the card asks its server (at most 5 s). */
  checking: 'Checking the link…',
  /** The server answered 429 or 503 when the card asked what the link is. */
  serverBusy: 'The server is busy',
  /** The card got no usable answer (no network, an error, or 5 s passed). It is not a claim that the link is a page. */
  couldNotCheck: "Couldn't check this link",
  tryAgain: 'Try again',
  noLink: 'No link in what you shared',
  copyDetails: 'Copy details',
  detailsCopied: 'Copied. Paste it into your bug report.',
  alreadyIn: 'Already in Maglev',
  added: 'Added to Maglev',
  addedServiceLater: 'Added to Maglev. It starts when you open the app.',
  couldNotAdd: "Couldn't add that. Try again.",
  /** A magnet sent to the default debrid service without the card. The service gets it a few seconds later, so this
   * says it is on its way, not that it arrived. Mirrored in share/QuickShareText.kt sendingTo. */
  sendingTo: (service: string) => `Sending to ${service}`,
  engineFailed: "Maglev couldn't start. Open the app and try again.",
  /** The low-space line. Same wording as freeUpLine in utils/admissionCopy.ts; mirrored in QuickShareText.kt notEnoughSpace. */
  notEnoughSpace: (shortfall: string, othersPending: boolean) =>
    `Not enough space. Free up ${shortfall} to download this.${othersPending ? ' Your other downloads are using the rest.' : ''}`,
  /** Mirrored in share/QuickShareText.kt someKept. */
  someKept: (kept: number, total: number) => `Added ${kept} of ${total} files. The rest couldn't be read.`,
  /** The Quick card for a video link (share/QuickVideoFlow.kt) and its background job's notices (VideoJobs.kt). */
  video: {
    experimental: 'Experimental',
    readingVideo: 'Reading the video…',
    lookingForVideo: 'Looking for a video on this page…',
    readingPlaylist: 'Reading the playlist…',
    stillReading: 'Still reading. Some sites take a while.',
    gettingReady: 'Getting video support ready…',
    moreOptions: 'More options',
    pickQuality: 'Pick a quality',
    readThisVideo: 'Read this video',
    pageLinkTitle: 'A link to a video page',
    partOfPlaylist: 'Part of a playlist',
    getPlaylist: 'Get the playlist',
    chooseVideos: 'Choose videos',
    openInBrowser: "Open in Maglev's browser",
    updateNow: 'Update now',
    addingToMaglev: 'Adding to Maglev',
    slowTitle: 'This site is taking too long',
    slowBody: "Maglev keeps trying for a little longer. You can also open it in Maglev's browser.",
    playlistTitle: 'This link is a playlist',
    playlistBody: 'Choose which videos to download.',
    tooLongBody: "Try again, or open it in Maglev's browser.",
    noSpaceTitle: 'Not enough space for this video',
    alreadyBody: "It's in Transfers.",
    upTo: (quality: string) => `Up to ${quality === '720p' ? '720p' : '1080p'}`,
    postVideos: (n: number) => `This post has ${n} videos. Maglev saves the first.`,
    tooLong: (host: string) => `${host} took too long to answer`,
    freeUp: (size: string) => `Free up ${size} to download it.`,
    /** Error titles, banner style. The bodies are VIDEO_SITE_MESSAGES' wording. */
    errorTitles: {
      SITE_NOT_SUPPORTED: 'No video Maglev can read here',
      SITE_STREAM_ONLY: "Save this one from Maglev's browser",
      SITE_NO_FORMAT: "Maglev can't save this video",
      SITE_PROTECTED: 'This video is locked',
      SITE_UNAVAILABLE: "This video isn't available",
      SITE_NEEDS_LOGIN: 'Needs your account',
      SITE_SIGN_IN_REFUSED: "Your account can't watch this",
      SITE_BLOCKED_WITH_SIGN_IN: 'YouTube blocked it',
      SITE_RATE_LIMITED: 'Too many videos for now',
      SIGN_IN_PRIVATE: 'Private browsing is on',
      SIGN_IN_BROWSER_UNSUPPORTED: "Can't use Maglev's browser",
      SIGN_IN_MISSING: 'Needs your account',
      /** `SIGN_IN_MISSING` from your cookies file. */
      SIGN_IN_MISSING_FILE: 'Not in your cookies file',
      SIGN_IN_FILE_UNREADABLE: 'Import your cookies file again',
      SIGN_IN_UNAVAILABLE: "Couldn't use your account",
      SITE_NO_VIDEO: 'No video in this post',
      STREAM_LIVE: 'This is a live stream',
      SITE_UPCOMING: "This video hasn't started yet",
      NETWORK: "You're offline",
      VIDEO_SITES_OUTDATED: 'Video support needs an update',
      PLAYLIST_EMPTY: 'Nothing to download in this playlist',
      LAN_ADDRESS: 'This address is on your own network',
      SITE_FAILED: "Couldn't read this video",
    },
  },
} as const;
// endregion quick share

// region watch
/** Watch for a title. Screens: Settings > Watches, the Watch button on Search. */
export const watchCopy = {
  title: 'Watches',
  rowTitle: 'Watches',
  rowValue: (n: number) => (n === 0 ? 'None' : n === 1 ? '1 title' : `${n} titles`),
  intro: 'Maglev checks for new copies of a title in the background and tells you when one shows up.',
  empty: 'You are not watching anything yet. Search for a title and tap Watch.',
  watchButton: 'Watch',
  watchHint: 'Watch this search',
  watching: (q: string) => `Watching "${q}"`,
  watchingBody: 'You will get a notification when a new copy shows up. Change it in Settings, Watches.',
  capNotice: 'You can watch up to 20 titles. Delete one first.',
  alreadyNotice: 'You are already watching that.',
  mobileData: 'Use mobile data',
  mobileDataHint: 'Off means Wi-Fi only.',
  pause: 'Pause',
  resume: 'Resume',
  paused: 'Paused',
  delete: 'Delete',
  deleteTitle: 'Delete this watch?',
  deleteBody: 'You will stop getting notifications for it.',
  lastNew: (name: string) => `Last new: ${name}`,
  noneNew: 'Nothing new yet',
  every: 'Check every',
  backgroundNote: 'Android decides the exact time, so a check can come later than you chose. It does not run after you force-stop Maglev, until you open it again.',
  riskyRow: 'Download from risky sources',
  riskyHint: 'Off: a new copy only on a source known for fakes or malware opens Search, where you see the warning.',
  riskyHintNoWarnings: 'Turn on "Warn about risky sources" in Settings, Search sources first.',
  /** The Add screen banner for a copy a watch found only on risky sources. Same words as the Search row. */
  riskyBanner: (names: string) => `Risky source: ${names}`,
} as const;
// endregion watch

// region updates
/** In-app updates and Report a bug. Screens: Settings > About. */
export const updateCopy = {
  versionBadge: 'Update available',
  check: {
    title: 'Check for updates',
    checking: 'Checking…',
    upToDate: "You're up to date",
    failed: "Couldn't check. Try again.",
    /** GitHub's rate limit, and github.com's own address couldn't answer either. `time` is local, like 14:20. */
    busy: (time: string | null) => (time ? `GitHub is busy right now. Try again after ${time}.` : 'GitHub is busy right now. Try again later.'),
    unverified: "Couldn't verify the update information",
    noKey: "This build can't check for updates",
  },
  /** The newest release needs a newer Android than this phone has. */
  newerAndroid: (version: string, needs: string, stays: string, here: string) =>
    `Maglev ${version} needs Android ${needs}. This phone stays on ${stays}, the last version for Android ${here}.`,
  /** Settings > Updates: the manual check that reads GitHub's tags and digests, not the signed update information. */
  unsigned: {
    title: 'Check for updates another way',
    subtitle: 'Use this only if the usual check fails. Maglev will ask first.',
    dialogTitle: 'Check without the signature?',
    dialogBody:
      "Maglev normally offers only releases whose update information is signed. This check reads GitHub's release list instead. Maglev and Android still check that the file is ours and newer before it installs. It won't install on its own, and nothing it finds is remembered.",
    confirm: 'Check GitHub',
    cancel: 'Cancel',
  },
  available: (version: string) => `Maglev ${version} is available`,
  managedBy: (by: 'fdroid' | 'obtainium' | 'play' | 'accrescent' | 'store') =>
    by === 'accrescent'
      ? 'Updates come from Accrescent.'
      : by === 'store'
        ? 'Updates come from the app store you installed Maglev from.'
        : `Updates come from ${by === 'fdroid' ? 'F-Droid' : by === 'obtainium' ? 'Obtainium' : 'Google Play'}.`,
  updatesRow: { title: 'Updates', autoCheck: 'Check automatically', autoCheckHint: 'Once a day, Maglev asks GitHub for the latest version.' },
  modes: [
    { value: 'ask', title: 'Tell me', description: 'Get a notification when a new version is out.' },
    { value: 'download', title: 'Download on Wi-Fi, then ask', description: 'The file downloads on Wi-Fi. You choose when to install.' },
    { value: 'auto', title: 'Install automatically', description: 'Downloads on Wi-Fi, then installs when nothing is transferring.' },
  ],
  card: {
    title: (version: string) => `Maglev ${version}`,
    whatsNew: "What's new",
    noNotes: 'No release notes.',
    download: 'Download',
    downloadSize: (size: string) => `Download · ${size}`,
    unsigned: "Found without the update signature. Maglev still checks the file before it installs, and you'll confirm the install.",
    later: 'Later',
    openNetwork: 'Open network settings',
    skip: 'Skip this version',
    checkAgain: 'Check again',
    stillNewest: 'This is still the newest version.',
    checkAgainFailed: "Couldn't check. Try again later.",
    install: 'Install',
    retry: 'Try again',
    allowInstalls: 'Allow installs',
    downloading: 'Downloading',
    waitingForWifi: 'Waiting for Wi-Fi',
    /** A tapped Download while Wi-Fi only is on and the phone is on mobile data. */
    waitingForWifiRule: 'Waiting for Wi-Fi. Wi-Fi only is on in Settings → Network.',
    installing: 'Installing',
    confirm: 'Confirm on the screen Android shows.',
    ready: (version: string) => `Maglev ${version} is ready`,
  },
  /** Two-sentence status lines on the card; they name the setting and the way out, so they run past the notice length. */
  blockedBy: {
    wifi: 'Wi-Fi only is on, so this waits for Wi-Fi. Connect to Wi-Fi, or change it in Settings → Network.',
    vpn: 'VPN only is on, so this waits for a VPN. Turn on your VPN, or change it in Settings → Network.',
  },
  /** Why a file failed its checks, one short line under the notice. The keys are the engine's reason strings. */
  refusals: {
    'missing file': 'The download was damaged.',
    'size mismatch': 'The download was damaged.',
    'sha256 mismatch': 'The download was damaged.',
    'unreadable package': 'The download was damaged.',
    'installed app unreadable': "Maglev couldn't read the installed app.",
    'installed signer unreadable': "Maglev couldn't read the installed app.",
    'not a release copy': "This copy of Maglev can't update itself. Install the release from GitHub.",
    'wrong package': "It isn't a Maglev update.",
    'different signer': "It wasn't signed by Maglev.",
    'signer unreadable': "It wasn't signed by Maglev.",
    "versionCode not the manifest's": "It doesn't match the release that was announced.",
    "versionCode not the tag's": "It doesn't match the release that was announced.",
    pulled: 'This release was withdrawn.',
    'not newer': "It isn't newer than this version.",
    'needs a newer Android': 'It needs a newer version of Android.',
    "no code for this phone's ABI": "It isn't built for this phone.",
    'too large': "It's too large.",
    'unexpected address': 'It came from an unexpected address.',
  } as Record<string, string>,
  notices: {
    invalid: "This update didn't pass Maglev's checks, so it wasn't installed.",
    needsPermission: 'To install updates, allow Maglev to install apps.',
    restartWarning: 'Maglev restarts to finish. Downloads pick up where they left off.',
    downloadFailed: "Couldn't download the update. Try again.",
    blocked: "Can't download right now. Check your connection, then try again.",
    storageFull: "There isn't enough space for the update.",
    installFailed: "Android didn't install the update. Try again.",
    cantInstallHere: "This update can't install on this phone.",
    notOffered: 'This update is no longer offered. Checking again.',
    androidBlocked: 'Android blocked the update. Tap to try again.',
    checkFirst: "Couldn't check the update again. Try again later.",
    checkFirstAt: (time: string) => `Couldn't check the update again. Try again after ${time}.`,
    /** The install never reported back, so the file is still here and Install tries again. */
    installDidntFinish: "The install didn't finish. Tap Install to try again.",
  },
  hints: {
    firstUpdate: 'Android asks you to confirm the first update. After that, updates can install on their own.',
  },
  /** A copy signed with another key than the releases: Android refuses every update over it. */
  foreign: {
    body: "This copy of Maglev was built by someone else, so it can't update itself. Install the version from GitHub once, and updates work from then on.",
    button: 'Open GitHub',
    devBuild: "This is a debug build, so it doesn't update itself.",
  },
  report: {
    title: 'Report a bug',
    subtitle: 'Opens GitHub',
  },
} as const;
// endregion updates

// region self-updating lists
export const listsCopy = {
  autoUpdate: 'Update lists automatically',
  checkNow: 'Check now',
  checking: 'Checking',
  adList: {
    title: 'Filter lists',
    updated: (when: string) => `Updated ${when}`,
  },
  sources: {
    title: 'Search sources and trackers',
    updated: (when: string) => `Updated ${when}`,
    builtIn: 'Built in',
  },
  /** Short results shown in the row value. */
  values: {
    upToDate: 'Up to date',
    updated: 'Updated',
    updatedSources: (n: number | string) => `Updated. ${n} sources changed`,
    failed: "Couldn't check. Try again.",
  },
  /** Sentences shown under a row. */
  hints: {
    autoUpdateSubtitle: 'Filter lists, search sources and trackers, once a day.',
    rejected: "The list didn't pass Maglev's checks, so it wasn't used.",
    blocked: 'Your network settings block this download right now.',
  },
  providers: {
    turnedOff: 'Turned off by Maglev',
    turnedOffWithNote: (note: string) => `Turned off by Maglev. ${note}`,
  },
  browser: {
    upToDate: 'The block list is already up to date.',
  },
} as const;
// endregion self-updating lists

// region browser find and text size
export const findCopy = {
  menuRow: 'Find in page',
  placeholder: 'Find in page',
  noMatches: 'No matches',
  count: (n: number | string, total: number | string) => `${n}/${total}`,
  matchLabel: (n: number | string, total: number | string) => `Match ${n} of ${total}`,
  previous: 'Previous match',
  next: 'Next match',
  close: 'Close find',
} as const;

export const textSizeCopy = {
  menuRow: 'Text size',
  title: 'Text size',
  settingsLabel: 'Text size',
  value: (percent: number | string) => `${percent}%`,
  smaller: 'Smaller text',
  larger: 'Larger text',
  reset: 'Reset',
} as const;
// endregion browser find and text size

// region long names: a transfer's whole name on its detail screen and above the selection bar
export const longNameCopy = {
  more: 'Show more',
  less: 'Show less',
} as const;
// endregion long names

// region star prompt
export const starCopy = {
  title: 'Enjoying Maglev?',
  body: 'A star on GitHub helps other people find it.',
  star: 'Star on GitHub',
  notNow: 'Not now',
  never: "Don't ask again",
} as const;
// endregion star prompt

// region subtitle settings. Strings shared with the sheet live in utils/subtitles/copy.ts.
export const subtitleSettingsCopy = {
  languages: {
    title: 'Languages',
    caption: 'Maglev looks for the first language on the list, then the next. Leave it empty to follow your phone.',
    yours: 'Your languages',
    all: 'All languages',
    search: 'Search languages',
    followsPhone: 'Follows your phone until you pick a language.',
    noMatch: (query: string) => `No language matches "${query}".`,
    moveUp: (name: string) => `Move ${name} up`,
    moveDown: (name: string) => `Move ${name} down`,
    remove: (name: string) => `Remove ${name}`,
  },
  hearing: {
    title: 'Hearing impaired',
    caption: 'Subtitles that also describe sounds. Show both lists them next to the others.',
  },
  sources: {
    title: 'Subtitle sources',
    pageTitle: 'Subtitle sources',
    caption: 'Maglev asks the sources you turn on when you tap Find subtitles.',
    empty: 'No sources yet',
    emptyBody: 'Sources arrive with app and list updates.',
    on: (n: number) => `On · ${n}`,
    off: 'Off',
    nothingOn: 'Nothing is on. Turn on a source below.',
    footer: "Maglev doesn't host any subtitles. Sources are third-party websites.",
    listLine: (when: string) => `Source list: ${when}`,
    toggle: (name: string) => `Use ${name} for subtitles`,
    matchesBy: 'Finds subtitles',
    spokenLanguages: 'Languages',
    website: 'Website',
  },
  account: {
    title: 'OpenSubtitles account',
    subtitle: 'Sign in to raise your daily limit',
  },
  opensubtitles: {
    addTitle: 'Add OpenSubtitles',
    addSubtitle: 'Needs a free API key',
    title: 'OpenSubtitles',
    pageTitle: 'OpenSubtitles',
    enableTitle: 'Use OpenSubtitles',
    enableSubtitle: 'Searches by file fingerprint and title',
    enableNeedKey: 'Add an API key below first',
    keySection: 'API key',
    keyHelp: 'Create a free key under API Consumers on opensubtitles.com. Kept in secure storage.',
    testAndSave: 'Test & save key',
    recheck: 'Re-check',
    removeKey: 'Remove key',
    testing: 'Testing',
    accountSection: 'Account',
    modeKeyOnly: 'Key only · 5/day',
    modeAccount: 'Free account · 20/day',
    anonNote: 'Without signing in, OpenSubtitles allows 5 downloads every 24 hours per IP.',
    passwordNote: 'Exchanged once for a 24-hour token. Your password is never saved.',
    signIn: 'Sign in',
    signingIn: 'Signing in',
    signOut: 'Sign out',
    quotaSection: "Today's allowance",
    useForAutoTitle: 'Use for automatic subtitles',
    useForAutoSubtitle: 'Downloads exact matches up to your daily limit.',
    privacyCaption:
      'Searching sends file names and a 64 KB fingerprint of finished videos to OpenSubtitles. Typed names never send a fingerprint.',
    banners: {
      rejectedTitle: "OpenSubtitles didn't accept this key",
      rejectedBody: 'Paste it again or make a new consumer key on opensubtitles.com.',
      badCredentialsTitle: "Couldn't sign in",
      badCredentialsBody: 'Check your OpenSubtitles username and password and try again.',
      exhaustedTitle: "You've used today's OpenSubtitles downloads",
      exhaustedBody: (time: string) => `More at ${time}. Search still works without downloading.`,
      offlineTitle: "Couldn't reach OpenSubtitles",
      offlineBody: 'Check your connection, then test again.',
      tokenExpiredTitle: 'OpenSubtitles sign-in expired',
      tokenExpiredBody: 'Sign in again to use your 20 daily downloads.',
      saveFailedTitle: "Couldn't save the key on this phone",
      saveFailedBody: 'Try again.',
    },
    sheet: {
      rejectedTitle: "OpenSubtitles didn't accept this key",
      quotaUsedUp: (time: string) => `You've used today's OpenSubtitles downloads. More at ${time}.`,
      openSettings: 'Open settings',
      quotaLeft: (remaining: number, limit: number) => `OpenSubtitles · ${remaining} of ${limit} left today`,
    },
  },
} as const;
// endregion subtitle settings

// region new-feature highlight
export const highlightCopy = {
  notNow: 'Not now',
  allNotes: 'All release notes',
  footer: 'You can turn these off in Settings → Updates',
  settingTitle: 'Show new features after updates',
  settingSubtitle: 'A short card after an update, when it has a headline feature.',
} as const;
// endregion new-feature highlight

// region network advanced
/** app/settings/network.tsx, app/settings/network-advanced.tsx, components/settings/NetworkRestartBanner.tsx, utils/networkStatus.ts */
export const networkAdvancedCopy = {
  rowTitle: 'Advanced',
  rowSubtitle: 'Port, peer finding, proxy and block list.',
  pageTitle: 'Advanced network',
  restartTitle: 'Restart the downloader to apply these changes',
  restartAction: 'Restart',
  restarting: 'Restarting\u2026',
  restarted: 'The downloader restarted.',
  restartFailed: "Couldn't restart the downloader. Try again.",
  noFile: 'No file chosen',
  unreadable: "Couldn't read the block list",
  rules: (count: number) => (count === 1 ? '1 rule' : `${toName(count)} rules`),
} as const;
// endregion network advanced

/** The browser's ⋮ page menu: icon-row labels and the Site settings row. */
export const pageMenuCopy = {
  back: 'Back',
  forward: 'Forward',
  reload: 'Reload',
  stop: 'Stop',
  bookmark: 'Bookmark',
  share: 'Share',
  desktopSite: 'Desktop site',
  siteSettings: 'Site settings',
  browserSettings: 'Browser settings',
  closeBrowser: 'Close browser',
  adsBlocked: 'Blocking on',
  adsAllowed: 'Blocking off',
  /** "Reload without blocking": this visit only. */
  reloadWithout: 'Reload without blocking',
  reloadWithoutLine: 'For when this page looks broken.',
  reloadWith: 'Reload with blocking',
  reloadWithLine: 'Blocking is off for this visit.',
  /** The note at the bottom of an exempt page. */
  visitOff: 'Blocking is off for this visit',
  visitOn: 'Turn it back on',
  popupsSummary: (mode: 'Ask' | 'Allow' | 'Block') => `Pop-ups: ${mode}`,
  blockedHere: (n: number | string) => `${n} blocked here`,
} as const;

/** The Site settings sheet: opens from the ⋮ menu and from the padlock in the address bar. */
export const siteSheetCopy = {
  title: 'Site settings',
  secure: 'Secure connection',
  notSecure: 'Not secure',
  adsSection: 'Ads and trackers',
  adsToggle: 'Blocking on this site',
  adsOff: 'Off. Ads and trackers load here.',
  popupsSection: 'Pop-ups and redirects',
  blockedOnPage: (n: number | string) => `${n} blocked on this page`,
  ask: 'Ask',
  allow: 'Allow',
  block: 'Block',
  askHint: 'A card asks before a pop-up opens.',
  allowHint: 'Pop-ups from this site open in a new tab.',
  blockHint: 'Pop-ups from this site never open.',
  clear: 'Clear data for this site',
  padlockLabel: 'Site settings',
} as const;

/**
 * The browser's blocked page: a filter list blocks the whole address (a scam site, a tracking redirect), or the first
 * filter engine never came. What was stopped, why in one plain sentence, and two ways out.
 */
export const blockedPageCopy = {
  siteTitle: 'Maglev stopped this site',
  linkTitle: 'Maglev stopped this link',
  /** Lists of trackers: the page is a tracking link on the way somewhere else. */
  trackerBody: (host: string, list: string) => `This link goes through ${host}, which is on ${list}, a list of sites that track you.`,
  scamBody: (host: string, list: string) => `${host} is on ${list}, a list of sites known for scams and malware.`,
  adBody: (host: string, list: string) => `${host} is on ${list}, a list of ad and tracker addresses.`,
  unknownBody: (host: string) => `${host} is on one of your filter lists.`,
  openOnce: "If you know it's safe, you can open it this once.",
  goBack: 'Go back',
  openAnyway: 'Open anyway',
  couldntStartTitle: "Blocking couldn't start",
  couldntStartBody: "Maglev couldn't get ad blocking ready, so it didn't open this page without it.",
  tryAgain: 'Try again',
} as const;

/** Detail screens: when a download was added and when it finished. Unknown times hide their row. */
export const timeRowsCopy = {
  started: 'Started',
  finished: 'Finished',
} as const;

/** Search: the Custom size sheet under the size slider. */
export const customSizeCopy = {
  button: 'Custom size',
  title: 'Custom size',
  subtitle: 'Files of unknown size always show.',
  smallest: 'Smallest',
  largest: 'Largest',
  noMinimum: 'No minimum',
  noMaximum: 'No maximum',
  clearSmallest: 'Clear smallest',
  clearLargest: 'Clear largest',
  smallestUnit: 'Smallest unit',
  largestUnit: 'Largest unit',
  apply: 'Apply',
  cancel: 'Cancel',
  removeChip: 'Remove size filter',
  errors: {
    bad: 'Enter a number, like 1.5',
    over: "That's more than 1024 TB",
    zero: 'Largest must be more than 0',
    order: 'Smallest must be less than largest',
  },
} as const;

/** Playlists: the Choose videos screen, its result list and the lines on Transfers. */
export const PLAYLIST_COPY = {
  title: 'Choose videos',
  reading: 'Reading the playlist…',
  readFailedTitle: "Couldn't read this playlist",
  tryAgain: 'Try again',
  back: 'Back',
  picked: (n: number, total: number) => `${n} of ${total} picked`,
  showingFirst: (shown: number, total: number) => `Showing the first ${shown} of ${total}`,
  selectAll: 'Select all',
  clear: 'Clear',
  pickRange: 'Pick a range',
  rangeTitle: 'Pick a range',
  from: 'From',
  to: 'To',
  pickThese: 'Pick these',
  rangeHelper: "Adds to what's already picked.",
  rangeError: (total: number) => `Use numbers from 1 to ${total}, with From first.`,
  loadMore: 'Load 100 more',
  loadingMore: 'Loading…',
  qualityLabel: 'Quality for all',
  qualities: { best: 'Best', '720p': '720p', '480p': '480p', audio: 'Audio only' },
  unavailable: "Can't be downloaded",
  pickAtLeastOne: 'Pick at least one video',
  download: (n: number) => `Download ${n} ${n === 1 ? 'video' : 'videos'}`,
  /** One add takes this many videos (the engine keeps the same cap), so a long playlist goes in several adds. */
  addLimit: 500,
  /** Shown under the picks when more than `addLimit` are picked: the first ones go in, the rest wait for another add. */
  capNote: (limit: number, picked: number) =>
    `Only the first ${limit.toLocaleString('en-US')} of ${picked.toLocaleString('en-US')} videos are added at once. Pick the rest again afterwards.`,
  starting: 'Starting…',
  startFailed: "Couldn't start the list. Try again.",
  /** A queue that is running: `at` is the video being added. */
  adding: (at: number, total: number) => `Adding ${at} of ${total}…`,
  stopAdding: 'Stop adding',
  stopping: 'Stopping…',
  resultsTitle: 'Results',
  done: 'Done',
  gone: "This list isn't here any more.",
  results: {
    added: 'Added',
    duplicate: 'Already in Maglev',
    timeout: 'Took too long',
    no_space: 'Not added: storage full',
    stopped: 'Not added: you stopped',
    /** An entry that never ran because the list stopped itself. The queue card's line is `signInCopy.queueListStoppedLine`. */
    listStopped: 'The list stopped',
    waiting: 'Waiting',
    reading: 'Reading…',
    adding: 'Adding…',
  },
  /** The line on Transfers and the top of the result list once a queue has ended. */
  summary: {
    done: (added: number, total: number, notAdded: number) =>
      notAdded > 0
        ? `Added ${added} of ${total}. ${notAdded} couldn't be downloaded.`
        : `Added ${added} of ${total}.`,
    full: (added: number, total: number) => `Storage full. Added ${added} of ${total}.`,
    stopped: (added: number, total: number) => `Stopped. Added ${added} of ${total}.`,
  },
  showDetails: 'Show details',
  dismiss: 'Dismiss',
  openJob: 'Open',
  jobWaiting: 'Waiting to start…',
  jobReading: 'Reading the video…',
  jobAdding: 'Adding to Maglev',
  jobFailedTitle: "Couldn't add the video",
} as const;

// region sign-in
/**
 * Sign-in for video sites: every word a screen shows about it. Built from codes only (never an engine message or a
 * code string); the card's and the notifications' copy is `share/QuickShareText.kt`, mirrored in
 * `quickShareCopy.video.errorTitles`. `{site}` in the spec is the `site` argument, `{n}` a count.
 */
export const signInCopy = {
  needsTitle: 'This video needs your account',
  needsTitleShort: 'Needs your account',
  needsBody: (site: string) => `${site} only shows this video to people who are signed in.`,
  signInTo: (site: string) => `Sign in to ${site}`,
  signInToCaption: "Opens Maglev's browser. Come back here when you're done.",
  tryWithAccount: 'Try again with my account',
  signedInTo: (site: string) => `Signed in to ${site}`,
  anotherAccount: 'Sign in with another account',
  otherWays: 'Use a cookies file',
  otherWaysCaption: "For sites that won't sign in here",
  askNextTime: (site: string) => `Use your account on ${site} automatically next time?`,
  yes: 'Yes',
  no: 'No',
  ytRisk: 'Using your account for lots of downloads can get it limited or banned by YouTube.',
  optionsRow: 'Your account',
  optionsDontUse: "Don't use",
  optionsUse: 'Use my account',
  checkingAgain: 'Checking the video again…',
  tabBar: 'Signed in? Back to the video',
  tabNotPrivate: "This tab isn't private, so you stay signed in. Your private tabs stay private.",
  privateSignInTitle: 'Private browsing is on',
  privateSignInBody: 'On this phone, signing in only lasts until you leave the browser.',
  openSettings: 'Open settings',
  close: 'Close',
  tryAgain: 'Try again',
  openCookiesFile: 'Open cookies file',
  queueUseAccount: (n: number) => `Use my account for these ${n} videos`,
  queueNextTime: (site: string) => `Also use it on ${site} next time`,
  queueTryWithAccount: 'Try these with my account',
  queueListStopped: 'The list stopped',
  queueListStoppedLine: (reason: string) => `The list stopped. ${reason}`,
  queueNeedAccount: (n: number) => `${n} need your account`,
  queueRetryFailed: "Couldn't run these again.",
  queueStopAccount: 'Stop using my account',
  /** Why a queue stopped itself, by the code that stopped it (`VideoQueue.listStoppedBy`). */
  listStoppedReasons: {
    SITE_RATE_LIMITED: 'YouTube is limiting your account for up to an hour.',
    SIGN_IN_PRIVATE: 'Private browsing is on.',
    SIGN_IN_FILE_UNREADABLE: 'Import your cookies file again.',
    SIGN_IN_BROWSER_UNSUPPORTED: "Maglev's browser can't share its sign-in on this phone.",
  },
  listStoppedNotSignedIn: (site: string) => `Maglev isn't signed in to ${site}.`,
  settingsRow: 'Sites that use your account',
  settingsRowNone: 'None yet',
  settingsRowMore: (site: string, n: number) => `${site} and ${n} more`,
  pageIntro:
    "When a video needs it, Maglev uses your account for that site only. It gives the downloader a copy of that site's sign-in for one download, then deletes the copy.",
  /** The status word of a site's row (`SignInStatusWord`). */
  status: {
    signedIn: 'Signed in',
    notSignedIn: 'Not signed in',
    signedInHere: 'Signed in here',
    notSignedInYet: 'Not signed in yet',
    file: 'Uses your cookies file',
    private: 'Turn off private browsing to use it',
  },
  addSite: 'Add a site',
  siteField: 'Site',
  add: 'Add',
  siteBad: "That isn't a site Maglev can use your account on. Try something like youtube.com.",
  stopUsing: 'Stop using my account',
  removeTitle: (site: string) => `Stop using your account on ${site}?`,
  removeKeep: 'Stop, stay signed in',
  removeSignOut: 'Stop and sign out',
  cancel: 'Cancel',
  removeSignOutCaption: (site: string) => `Also signs you out of ${site} in Maglev's browser.`,
  removeSignOutCaptionGoogle: "Also signs you out of YouTube and Google (Gmail too) in Maglev's browser.",
  otherIntro:
    "If a site won't let you sign in in Maglev's browser, you can bring your sign-in from a computer as a cookies file.",
  otherStep1: 'On a computer, sign in to the site in Chrome or Firefox.',
  otherStep2: 'Use a browser add-on that saves a "cookies.txt" file.',
  otherStep3: 'Send the file to your phone and tap Import here.',
  importRow: 'Import a cookies file',
  importCaption: 'Maglev keeps it encrypted on this phone and never backs it up.',
  fileRow: 'Cookies file',
  /** `list` is up to three sites joined with commas and "and", then "and {n} more"; `date` is the short date (2 Dec). */
  fileCovers: (list: string, date: string) => `Covers ${list}. Imported ${date}.`,
  fileUnreadable: 'Import your cookies file again',
  imported: (n: number) => `Imported cookies for ${n} ${n === 1 ? 'site' : 'sites'}.`,
  /** The inline line under Import, by the code Kotlin answered. */
  importErrors: {
    COOKIES_FILE_UNREADABLE: "Maglev couldn't open that file.",
    COOKIES_FILE_TOO_BIG: 'That file is too big for a cookies file.',
    COOKIES_FILE_JSON: 'This is a JSON cookies file. Export it as cookies.txt (Netscape format) instead.',
    COOKIES_FILE_NOT_NETSCAPE: "This isn't a cookies.txt file. Export it in Netscape format.",
    COOKIES_FILE_EMPTY: 'That file has no cookies Maglev can use. They may have run out.',
    /** The engine could not save a good file just now, or answered a code this screen doesn't know. */
    SAVE_FAILED: "Maglev couldn't save it just now. Try again.",
  },
  replace: 'Replace',
  removeFile: 'Remove',
  ytRotation:
    'For YouTube, export from a private window: sign in, go to youtube.com/robots.txt in the same tab, export, then close the window. Otherwise YouTube signs the copy out.',
  privateOffTitle: 'Turn off private browsing?',
  privateOffBody:
    "On this phone, turning it off signs you out of every site in Maglev's browser. You'll need to sign in again to use your account.",
  privateOffYes: 'Turn off and sign out',
  privateOffNo: 'Keep it on',
  /** A title by code, for the screens (the card's shorter ones are `quickShareCopy.video.errorTitles`). */
  titles: {
    SITE_NEEDS_LOGIN: 'This video needs your account',
    SITE_SIGN_IN_REFUSED: "Your account can't watch this",
    SITE_BLOCKED_WITH_SIGN_IN: 'YouTube blocked it',
    SITE_RATE_LIMITED: 'Too many videos for now',
    SIGN_IN_PRIVATE: 'Private browsing is on',
    SIGN_IN_BROWSER_UNSUPPORTED: "Can't use Maglev's browser",
    SIGN_IN_MISSING: 'This video needs your account',
    SIGN_IN_FILE_UNREADABLE: 'Import your cookies file again',
    SIGN_IN_UNAVAILABLE: "Couldn't use your account",
  },
  notInCookiesFile: 'Not in your cookies file',
} as const;
// endregion sign-in

/**
 * The title of the error card when reading a video's options fails, by what went wrong: a slow site is not an
 * unusable link, and a missing video is not an outdated reader. Other codes get the general title.
 */
export function videoReadErrorTitle(code: string | null | undefined): string {
  switch (code) {
    case 'READ_TIMEOUT':
      return 'The site took too long';
    case 'SITE_UNAVAILABLE':
      return "This video isn't available";
    case 'SITE_NEEDS_LOGIN':
      return signInCopy.needsTitle;
    case 'SITE_SIGN_IN_REFUSED':
    case 'SITE_BLOCKED_WITH_SIGN_IN':
    case 'SITE_RATE_LIMITED':
    case 'SIGN_IN_PRIVATE':
    case 'SIGN_IN_BROWSER_UNSUPPORTED':
    case 'SIGN_IN_FILE_UNREADABLE':
    case 'SIGN_IN_UNAVAILABLE':
      return signInCopy.titles[code];
    case 'SIGN_IN_MISSING':
      return signInCopy.needsTitle;
    case 'SITE_PROTECTED':
      return "Maglev can't save this video";
    case 'SITE_UPCOMING':
    case 'STREAM_LIVE':
      return "This video isn't ready yet";
    case 'SITE_NO_VIDEO':
      return 'No video here';
    case 'SITE_NO_FORMAT':
    case 'SITE_STREAM_ONLY':
    case 'SITE_NOT_SUPPORTED':
      return "Maglev can't save this one yet";
    case 'VIDEO_SITES_OUTDATED':
    case 'OUTDATED':
      return 'Video support needs an update';
    case 'VIDEO_SITES_UNAVAILABLE':
      return "Video sites aren't available";
    case 'LAN_ADDRESS':
      return empty.addDownload.badLink.title;
    default:
      return "Couldn't read this video";
  }
}

/** Giving a link download a new link: the row, the Change link sheet, the choice and the browser's hand-off (`specs/link-downloads`). */
export const RELINK = {
  rowTitle: 'Link',
  change: 'Change',
  copy: 'Copy',
  slowHint: 'Slow? Try another link.',
  sheetTitle: 'Change link',
  pausedWhile: 'Paused while you change the link',
  currentLink: 'Current link',
  copyLink: 'Copy link',
  newLink: 'New link',
  checking: 'Checking the link…',
  use: 'Use this link',
  openSettings: 'Open settings',
  fromPage: 'Find it on the page',
  fieldLabel: 'Paste a new link to the same file',
  pasteLabel: 'Paste',
  notALink: "That isn't a link.",
  clipboardEmpty: 'Your clipboard is empty.',
  waitingBanner: (name: string) => `Tap the file you want. Maglev will use its link for ${name}.`,
  useForThis: 'Use this link for this download',
  heldWifi: 'Waits until Wi-Fi only allows downloads.',
  heldVpn: 'Waits until VPN only allows downloads.',
  updated: 'Link updated.',
  keepOld: 'Keep the old link',
  startOver: 'Start over with this link',
  choiceBody: 'Keep the old link, or start over from 0 with this one. Starting over deletes what this download has so far.',
  differentFile: 'That link is a different file.',
  failed: "Couldn't use that link.",
  blocked: "Maglev can't check a link while your Wi-Fi-only or VPN setting blocks downloads. Try again on Wi-Fi, or change it in Settings.",
} as const;

/** Audio defaults (Settings › Video sites) and the Audio section of Download options. Codec names stay; nothing else is jargon. */
export const audioCopy = {
  qualityLabel: 'Audio quality',
  qualityCaption: 'Maglev takes this bitrate, or the closest one below it.',
  qualities: {
    best: 'Best',
    '160': 'Up to 160 kbps',
    '128': 'Up to 128 kbps',
    '96': 'Up to 96 kbps',
    '64': 'Up to 64 kbps',
    smallest: 'Smallest',
  },
  formatLabel: 'Audio format',
  formatCaption: "Best quality takes the best sound the site has and saves it as it is. Original keeps the site's file. Opus is the best sound for its size. M4A and MP3 play everywhere.",
  formats: { best: 'Best quality', original: 'Original', opus: 'Opus', m4a: 'M4A', mp3: 'MP3' },
  mp3Label: 'MP3 bitrate',
  mp3Caption: 'Variable adapts to the sound. A fixed bitrate above the source makes a bigger file, not a better one.',
  mp3Rates: { variable: 'Variable', '320': '320 kbps', '256': '256 kbps', '192': '192 kbps', '128': '128 kbps', '96': '96 kbps' },
  /** Download options: the section titles above the ladder, the format chips and the MP3 chips. */
  soundQuality: 'Sound quality',
  format: 'Format',
  mp3Bitrate: 'MP3 bitrate',
  /** The lead of a Transfers row while the sound is being converted. */
  makingMp3: 'Making MP3…',
  makingOpus: 'Making the Opus file…',
  /** The MP3 is set above what the site's sound has, so it only gets bigger. */
  mp3Above: (kbps: number) => `Higher than the source (${kbps} kbps): bigger, not better`,
} as const;
