import { useEffect, useRef, useState } from "react";
import type { AppStatePayload, DiagnosticItem, ProposalRecord } from "../types";
import { ChangeSlip } from "./ChangeSlip";
import { RichText } from "./RichText";

interface Props {
  state: AppStatePayload;
  streamingText: string;
  streamingThinking: string;
  streamingTool: string;
  sending: boolean;
  onSend: (msg: string) => void;
  onApply: (id: string) => void;
  onDismiss: (id: string) => void;
  onAutoFix: (goal: string) => void;
  onOpenImport: () => void;
  onOpenAISettings: () => void;
  onReset: () => void;
}

const STARTERS = [
  "The lead vocal is getting buried",
  "The acoustic guitar sounds harsh and boxy",
  "Transpose Goodness of God down 2 half steps",
];

function summarizeDiagnostics(items: DiagnosticItem[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const d of items) {
    const key = `${d.code}:${d.track}`;
    if (seen.has(key)) continue;
    seen.add(key);
    if (d.code === "click_on_main") {
      out.push(`${d.track} is going to the Main speakers (the room will hear it).`);
    } else if (d.code === "live_mic_silent") {
      out.push(`${d.track} is turned off — turn monitoring on so the mic works.`);
    } else if (d.code === "eq_problem") {
      out.push(`${d.track} has an uneven EQ curve that needs smoothing.`);
    } else {
      out.push(d.message);
    }
  }
  return out;
}

export function ChatPane({
  state,
  streamingText,
  streamingThinking,
  streamingTool,
  sending,
  onSend,
  onApply,
  onDismiss,
  onAutoFix,
  onOpenImport,
  onOpenAISettings,
  onReset,
}: Props) {
  const [draft, setDraft] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);
  const logRef = useRef<HTMLDivElement>(null);

  const dockedProposal: ProposalRecord | undefined = [...state.proposal_order]
    .reverse()
    .map((id) => state.proposals[id])
    .find((p) => p && (p.status === "pending" || p.status === "applying"));

  const diagSummary = summarizeDiagnostics(state.diagnostics);
  const hasCritical = state.diagnostics.some((d) => d.severity === "critical");

  useEffect(() => {
    if (logRef.current && (state.chat.length || streamingText || dockedProposal)) {
      logRef.current.scrollTop = logRef.current.scrollHeight;
    }
  }, [state.chat.length, streamingText, dockedProposal?.id]);

  const submit = () => {
    const clean = draft.trim();
    if (!clean || sending || state.busy) return;
    setDraft("");
    onSend(clean);
  };

  return (
    <section className="chat-pane" aria-label="NaveMix assistant">
      <div className="chat-top">
        <button
          type="button"
          className="ai-switcher-btn"
          onClick={onOpenAISettings}
          title={state.ai.note || "Switch between Claude, ChatGPT, Google subscriptions, or API keys"}
        >
          <span className={`lamp ${state.ai.ready ? (state.ai.is_demo ? "amber" : "green") : "red"}`} />
          <span style={{ fontWeight: 600 }}>
            {state.ai.is_demo
              ? "Built-in AI"
              : state.ai.label ||
                (state.ai.provider === "claude-subscription"
                  ? "Claude Subscription"
                  : state.ai.provider === "chatgpt-subscription"
                    ? "ChatGPT Subscription"
                    : state.ai.provider === "google-subscription"
                      ? "Google Subscription"
                      : state.ai.provider)}
          </span>
          <span className="ai-switch-pill">Switch ▾</span>
        </button>

        {state.chat.length > 0 &&
          (confirmClear ? (
            <div style={{ display: "flex", gap: 4 }}>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  setConfirmClear(false);
                  onReset();
                }}
              >
                Clear
              </button>
              <button type="button" className="btn btn-ghost btn-sm" onClick={() => setConfirmClear(false)}>
                Cancel
              </button>
            </div>
          ) : (
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => setConfirmClear(true)}>
              Clear chat
            </button>
          ))}
      </div>

      {diagSummary.length > 0 && !dockedProposal && (
        <div className={`sunday-check-card ${hasCritical ? "critical" : ""}`}>
          <div className="sunday-check-head">
            <span>
              {hasCritical ? "⚠ Before Sunday starts" : "Sunday sound check"} ({diagSummary.length})
            </span>
          </div>
          <ul className="sunday-check-list">
            {diagSummary.slice(0, 3).map((line, i) => (
              <li key={i}>{line}</li>
            ))}
          </ul>
          <div className="sunday-check-actions">
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={sending || state.busy}
              onClick={() => onSend("Check the set for Sunday problems and fix anything unsafe")}
            >
              Suggest fixes
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={sending || state.busy || !state.live.connected}
              onClick={() => onAutoFix("Fix all Sunday safety issues, vocal balance, and harsh EQ")}
            >
              Auto-Fix all
            </button>
          </div>
        </div>
      )}

      <div className="chat-log" ref={logRef}>
        {state.chat.length === 0 && !sending && (
          <div className="welcome-card">
            <h2>What do you hear?</h2>
            <p>
              Tell NaveMix what sounds off. Review the suggested changes, then press <strong>Apply</strong> when you’re ready.
            </p>
            <div className="starter-list">
              {STARTERS.map((prompt) => (
                <button
                  key={prompt}
                  type="button"
                  className="starter-btn"
                  onClick={() => onSend(prompt)}
                >
                  <span>&ldquo;{prompt}&rdquo;</span>
                  <span className="starter-arrow">→</span>
                </button>
              ))}
              <button type="button" className="starter-btn" onClick={onOpenImport}>
                <span>Import song stems from a folder…</span>
                <span className="starter-arrow">→</span>
              </button>
            </div>
          </div>
        )}

        {state.chat.map((entry) => {
          const prop = entry.proposal_id ? state.proposals[entry.proposal_id] : undefined;
          const isDocked = prop && dockedProposal?.id === prop.id;
          return (
            <div key={entry.id} className={`turn ${entry.role}`}>
              <div className="turn-meta">
                {entry.role === "user"
                  ? "You"
                  : entry.role === "expert"
                    ? entry.agent || "Auto-Fix Crew"
                    : entry.role === "note"
                      ? "Saved to Room"
                      : entry.role === "heard"
                        ? "Listened to Files"
                        : "NaveMix"}
              </div>
              <div className="turn-body">
                <RichText text={entry.text} />
              </div>
              {entry.thinking && (
                <details className="thinking-details">
                  <summary>How I worked this out</summary>
                  <pre>{entry.thinking}</pre>
                </details>
              )}
              {prop && !isDocked && (
                <ChangeSlip
                  proposal={prop}
                  connected={state.live.connected}
                  onApply={onApply}
                  onDismiss={onDismiss}
                />
              )}
            </div>
          );
        })}

        {(sending || state.busy) && (
          <div className="turn assistant">
            <div className="turn-meta">
              <span className="lamp amber" />
              {streamingTool === "propose_changes"
                ? "Writing up your Change Slip…"
                : streamingTool === "remember"
                  ? "Saving to Room Memory…"
                  : "Thinking…"}
            </div>
            {streamingText && (
              <div className="turn-body">
                <RichText text={streamingText} />
              </div>
            )}
            {streamingThinking && (
              <details className="thinking-details" open>
                <summary>Working it out…</summary>
                <pre>{streamingThinking}</pre>
              </details>
            )}
          </div>
        )}
      </div>

      {dockedProposal && (
        <div className="slip-dock">
          <ChangeSlip
            docked
            proposal={dockedProposal}
            applyingStates={
              state.applying?.proposal_id === dockedProposal.id ? state.applying.states : undefined
            }
            connected={state.live.connected}
            onApply={onApply}
            onDismiss={onDismiss}
          />
        </div>
      )}

      <div className="composer">
        <div className="composer-row">
          <textarea
            placeholder="Ask about a channel or song…"
            value={draft}
            disabled={sending || state.busy}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                submit();
              }
            }}
          />
          <button
            type="button"
            className="btn btn-primary"
            disabled={sending || state.busy || !draft.trim()}
            onClick={submit}
          >
            Send
          </button>
        </div>

        <div className="composer-tools">
          <button
            type="button"
            className="btn btn-sm"
            disabled={sending || state.busy}
            onClick={onOpenImport}
          >
            + Import Stems
          </button>
          <button
            type="button"
            className="btn btn-sm btn-autofix"
            disabled={sending || state.busy || !state.live.connected}
            onClick={() => {
              const goal = draft.trim();
              setDraft("");
              onAutoFix(goal);
            }}
            title="Balances all channels safely in one pass and saves Before/After snapshots so you can undo anytime"
          >
            ✦ Auto-Fix Whole Mix
          </button>
        </div>
      </div>
    </section>
  );
}
