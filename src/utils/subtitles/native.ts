import { maglevBridge } from '../../engine/tauriBridge.ts';
import type { SubtitleHashResult, SubtitleSaveResult, SubtitleZipEntry } from '../../engine/MaglevEngine.types.ts';

export const subtitleNative = {
  hash: (path: string): Promise<SubtitleHashResult> => maglevBridge.subtitleHash(path),
  save: (videoPath: string, fileName: string, base64: string, replace: boolean): Promise<SubtitleSaveResult> =>
    maglevBridge.saveSubtitle(videoPath, fileName, base64, replace),
  unzip: (base64: string): Promise<SubtitleZipEntry[]> => maglevBridge.unzipSubtitles(base64),
};
