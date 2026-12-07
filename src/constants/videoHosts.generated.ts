// generated — run node scripts/gen-video-hosts.js (source: constants/videoHosts.json)
/* eslint-disable */
export interface VideoHostRule {
  host: string;
  name: string;
  /** A regular expression on the path (no query) that one video's page matches. */
  path: string;
}

export const VIDEO_HOST_RULES: readonly VideoHostRule[] = [
  { host: "youtube.com", name: "YouTube", path: "^/(?:watch/?$|shorts/[\\w-]+|live/[\\w-]+|playlist/?$)" },
  { host: "youtu.be", name: "YouTube", path: "^/[\\w-]{6,}" },
  { host: "x.com", name: "X", path: "^/[^/]+/status/\\d+" },
  { host: "twitter.com", name: "X", path: "^/[^/]+/status/\\d+" },
  { host: "instagram.com", name: "Instagram", path: "^/(?:[^/]+/)?(?:reels?|p|tv)/[\\w-]+" },
  { host: "reddit.com", name: "Reddit", path: "^/r/[^/]+/comments/\\w+" },
  { host: "vimeo.com", name: "Vimeo", path: "^/(?:[^/]+/)*\\d{5,}" },
  { host: "tiktok.com", name: "TikTok", path: "^/@[^/]+/video/\\d+" },
  { host: "facebook.com", name: "Facebook", path: "^/(?:watch/?$|reel/\\d+|share/[vr]/[\\w-]+|[^/]+/videos/(?:[^/]+/)?\\d+|video\\.php$)" },
  { host: "fb.watch", name: "Facebook", path: "^/[\\w-]+" },
  { host: "clips.twitch.tv", name: "Twitch", path: "^/[\\w-]+" },
  { host: "twitch.tv", name: "Twitch", path: "^/[^/]+/clip/[\\w-]+" },
  { host: "streamable.com", name: "Streamable", path: "^/(?:e/)?[A-Za-z0-9]+/?$" },
  { host: "tumblr.com", name: "Tumblr", path: "^/(?:post/\\d+|[\\w-]+/\\d+)" },
  { host: "linkedin.com", name: "LinkedIn", path: "^/(?:posts/[^/]+|feed/update/[^/]+)" },
  { host: "rumble.com", name: "Rumble", path: "^/(?:v[A-Za-z0-9]+-[^/]*\\.html$|embed/[\\w.-]+)" },
  { host: "bilibili.com", name: "Bilibili", path: "^/video/(?:BV\\w+|av\\d+)" },
  { host: "b23.tv", name: "Bilibili", path: "^/[\\w-]+" },
];
