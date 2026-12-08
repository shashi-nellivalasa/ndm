import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'preact/hooks';
import { useEngine } from '../context/EngineContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import { secretGet } from '../engine/kv.ts';
import { subscribeTauriEvent } from '../engine/tauriBridge.ts';
import { createStreamParser, requestExtras, type AssistantToolCall } from '../utils/assistant/sse.ts';
import { TOOLS } from '../utils/assistant/tools.ts';
import { kvGet, kvSet } from '../engine/kv.ts';
import { searchAll } from '../utils/search/aggregate.ts';
import { useSearchPrefs } from '../utils/prefs/search.ts';
import { PixelIcon } from '../components/PixelIcon.tsx';

interface ChatMsg {
  id: string;
  role: 'user' | 'assistant' | 'proposal';
  text: string;
  proposal?: {
    toolName: string;
    args: Record<string, unknown>;
    status: 'pending' | 'approved' | 'dismissed';
  };
}

export const ASSISTANT_PREFS_KEY = 'maglev.assistant.ui.v1';

export interface AssistantUiPrefs {
  enabled: boolean;
  baseUrl: string;
  model: string;
}

export function loadAssistantUiPrefs(): AssistantUiPrefs {
  try {
    const raw = kvGet(ASSISTANT_PREFS_KEY);
    if (raw) {
      const p = JSON.parse(raw) as Partial<AssistantUiPrefs>;
      return {
        enabled: p.enabled !== false,
        baseUrl: p.baseUrl || 'https://openrouter.ai/api/v1',
        model: p.model || 'openrouter/free',
      };
    }
  } catch {
    // defaults
  }
  return { enabled: true, baseUrl: 'https://openrouter.ai/api/v1', model: 'openrouter/free' };
}

export function saveAssistantUiPrefs(prefs: AssistantUiPrefs): void {
  kvSet(ASSISTANT_PREFS_KEY, JSON.stringify(prefs));
}

export function AssistantScreen() {
  const { colors } = useTheme();
  const { torrents, downloads, showNotice, pauseTorrent, resumeTorrent, removeTorrent, refreshNow } = useEngine();
  const [searchPrefs] = useSearchPrefs();

  const [prefs] = useState(() => loadAssistantUiPrefs());
  const [messages, setMessages] = useState<ChatMsg[]>([]);
  const [input, setInput] = useState('');
  const [streaming, setStreaming] = useState(false);
  const [hasKey, setHasKey] = useState<boolean | null>(null);
  const activeStreamId = useRef<string | null>(null);

  useEffect(() => {
    void secretGet('assistant.apiKey').then((k) => setHasKey(Boolean(k && k.trim())));
  }, []);

  async function executeReadTool(tc: AssistantToolCall): Promise<string> {
    if (tc.name === 'list_transfers') {
      return JSON.stringify({
        torrents: torrents.map((t) => ({
          id: t.id,
          name: t.name,
          state: t.state,
          progress: Math.round(t.progressPercent),
          sizeBytes: t.totalSizeBytes,
        })),
        downloads: downloads.map((d) => ({
          id: d.id,
          name: d.name,
          state: d.state,
          downloaded: d.downloaded,
          size: d.size,
        })),
      });
    }
    if (tc.name === 'search_torrents') {
      const q = String(tc.arguments.query ?? '');
      const fin = await searchAll(q, 'all', {
        enabled: searchPrefs.enabled,
        adult: searchPrefs.adult,
        limit: 10,
        waitSeconds: 6,
      });
      return JSON.stringify(
        fin.results.slice(0, 8).map((r) => ({
          name: r.name,
          magnet: r.magnet,
          sizeBytes: r.sizeBytes,
          seeders: r.seeders,
          sources: r.sources,
        })),
      );
    }
    return JSON.stringify({ note: `Tool ${tc.name} requires user confirmation.` });
  }

  async function runTurn(userPrompt: string) {
    const apiKey = (await secretGet('assistant.apiKey'))?.trim() ?? '';
    if (!apiKey) {
      showNotice('Add an OpenRouter or API key in Settings -> Assistant first.', { tone: 'warning' });
      return;
    }

    const userMsg: ChatMsg = { id: `u-${Date.now()}`, role: 'user', text: userPrompt };
    const assistantMsgId = `a-${Date.now() + 1}`;
    const nextHistory = [...messages, userMsg];
    setMessages([...nextHistory, { id: assistantMsgId, role: 'assistant', text: '' }]);
    setStreaming(true);

    const streamId = `asst-${Date.now()}`;
    activeStreamId.current = streamId;
    const parser = createStreamParser();
    const pendingTools: AssistantToolCall[] = [];

    await new Promise<void>((resolve) => {
      const unsub = subscribeTauriEvent<{ streamId: string; kind: string; line?: string; message?: string }>(
        'maglev://assistant-sse',
        (ev) => {
          if (ev.streamId !== streamId) return;
          if (ev.kind === 'line' && ev.line) {
            const events = parser.push(ev.line + '\n\n');
            for (const se of events) {
              if (se.type === 'text') {
                setMessages((prev) =>
                  prev.map((m) => (m.id === assistantMsgId ? { ...m, text: m.text + se.delta } : m)),
                );
              }
            }
          } else if (ev.kind === 'done' || ev.kind === 'error' || ev.kind === 'aborted') {
            unsub();
            if (ev.kind === 'error') {
              setMessages((prev) =>
                prev.map((m) =>
                  m.id === assistantMsgId ? { ...m, text: ev.message || 'Assistant request failed.' } : m,
                ),
              );
            } else {
              const out = parser.finish();
              if (out.ok) pendingTools.push(...out.toolCalls);
            }
            resolve();
          }
        },
      );

      const endpoint = `${prefs.baseUrl.replace(/\/+$/, '')}/chat/completions`;
      void invoke('openrouter_stream', {
        streamId,
        url: endpoint,
        apiKey,
        payload: {
          model: prefs.model,
          stream: true,
          ...requestExtras(),
          tools: TOOLS,
          messages: [
            {
              role: 'system',
              content:
                'You are Maglev Assistant. Keep replies concise and helpful. Always propose transfer changes via tool calls instead of guessing.',
            },
            ...nextHistory
              .filter((m) => m.role === 'user' || m.role === 'assistant')
              .map((m) => ({ role: m.role, content: m.text })),
          ],
        },
      });
    });

    for (const tc of pendingTools) {
      if (tc.name === 'list_transfers' || tc.name === 'search_torrents') {
        const resultSummary = await executeReadTool(tc);
        setMessages((prev) => [
          ...prev,
          { id: `tr-${Date.now()}-${tc.id}`, role: 'assistant', text: `${tc.name}: ${resultSummary.slice(0, 500)}` },
        ]);
      } else {
        setMessages((prev) => [
          ...prev,
          {
            id: `prop-${Date.now()}-${tc.id}`,
            role: 'proposal',
            text: `Proposed action: ${tc.name}`,
            proposal: { toolName: tc.name, args: tc.arguments, status: 'pending' },
          },
        ]);
      }
    }

    activeStreamId.current = null;
    setStreaming(false);
  }

  async function confirmProposal(msgId: string) {
    const msg = messages.find((m) => m.id === msgId);
    if (!msg?.proposal) return;
    const { toolName, args } = msg.proposal;

    if (toolName === 'propose_add' && typeof args.magnet === 'string') {
      await invoke('add_torrent', { source: args.magnet, optionsJson: '{}' });
      await refreshNow();
      showNotice('Added proposed torrent.', { tone: 'success' });
    } else if (toolName === 'propose_change') {
      const id = String(args.id ?? '');
      const action = String(args.action ?? '');
      if (action === 'pause') await pauseTorrent(id);
      else if (action === 'resume') await resumeTorrent(id);
      else if (action === 'delete') await removeTorrent(id, false);
    }

    setMessages((prev) =>
      prev.map((m) =>
        m.id === msgId && m.proposal ? { ...m, proposal: { ...m.proposal, status: 'approved' } } : m,
      ),
    );
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 0, gap: 12 }}>
      {hasKey === false && (
        <div class="banner" style={{ borderColor: colors.warning }}>
          <PixelIcon name="assistant" size={20} color={colors.warning} />
          <div style={{ flex: 1, fontSize: 13 }}>
            Add your OpenRouter or provider API key in <strong>Settings → Assistant</strong> to start chatting.
          </div>
        </div>
      )}

      <div class="card stack-sm" style={{ flex: 1, minHeight: 0, overflowY: 'auto' }}>
        {messages.length === 0 ? (
          <div style={{ color: colors.textMuted, textAlign: 'center', margin: 'auto', maxWidth: 380 }}>
            Ask Assistant to find Linux ISOs, inspect stalled transfers, or propose actions. Nothing runs without your confirmation.
          </div>
        ) : (
          messages.map((m) => (
            <div
              key={m.id}
              class="card-compact"
              style={{
                alignSelf: m.role === 'user' ? 'flex-end' : 'flex-start',
                maxWidth: '88%',
                background: m.role === 'user' ? colors.selBg : colors.surfaceRaised,
                borderColor: m.role === 'user' ? colors.selBorder : colors.border,
              }}
            >
              <div style={{ whiteSpace: 'pre-wrap', fontSize: 13 }}>{m.text || '…'}</div>
              {m.proposal && (
                <div class="stack-sm" style={{ marginTop: 8 }}>
                  <pre class="mono" style={{ fontSize: 12, color: colors.textMuted, overflowX: 'auto' }}>
                    {JSON.stringify(m.proposal.args, null, 2)}
                  </pre>
                  {m.proposal.status === 'pending' ? (
                    <div class="row">
                      <button class="btn btn-primary btn-sm" onClick={() => void confirmProposal(m.id)}>Approve</button>
                      <button
                        class="btn btn-ghost btn-sm"
                        onClick={() =>
                          setMessages((prev) =>
                            prev.map((x) =>
                              x.id === m.id && x.proposal
                                ? { ...x, proposal: { ...x.proposal, status: 'dismissed' } }
                                : x,
                            ),
                          )
                        }
                      >
                        Dismiss
                      </button>
                    </div>
                  ) : (
                    <div class="mono" style={{ fontSize: 12, color: colors.accentText }}>
                      {m.proposal.status.charAt(0).toUpperCase() + m.proposal.status.slice(1)}
                    </div>
                  )}
                </div>
              )}
            </div>
          ))
        )}
      </div>

      <div class="row" style={{ flexWrap: 'nowrap' }}>
        <input
          class="field"
          style={{ flex: 1 }}
          placeholder="Ask Assistant"
          value={input}
          onInput={(e) => setInput((e.target as HTMLInputElement).value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && input.trim() && !streaming) {
              const q = input.trim();
              setInput('');
              void runTurn(q);
            }
          }}
        />
        {streaming ? (
          <button
            class="btn btn-danger"
            onClick={() => {
              if (activeStreamId.current) void invoke('openrouter_cancel', { streamId: activeStreamId.current });
            }}
          >
            Stop
          </button>
        ) : (
          <button
            class="btn btn-primary"
            disabled={!input.trim()}
            onClick={() => {
              const q = input.trim();
              setInput('');
              void runTurn(q);
            }}
          >
            Send
          </button>
        )}
      </div>
    </div>
  );
}
