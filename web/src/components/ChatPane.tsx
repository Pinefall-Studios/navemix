import { useEffect, useRef, useState } from "react";
import type { AppStatePayload, ProposalRecord } from "../types";
import { soundCheck } from "../mixer";
import { ChangeSlip } from "./ChangeSlip";
import { RichText } from "./RichText";

interface Props {
  state: AppStatePayload;
  streamingText: string;
  streamingTool: string;
  sending: boolean;
  onSend: (msg: string) => Promise<boolean>;
  onShowIssues: () => void;
  onApply: (id: string) => void;
  onDismiss: (id: string) => void;
  onAutoFix: (goal: string) => void;
  onOpenImport: () => void;
  onOpenAISettings: () => void;
  onReset: () => void;
}

const STARTERS = [
  "The lead vocal is getting buried",
  "Is the drum gain too high?",
  "Transpose Goodness of God down 2 half steps",
];

export function ChatPane({
  state,
  streamingText,
  streamingTool,
  sending,
  onSend,
  onShowIssues,
  onApply,
  onDismiss,
  onAutoFix,
  onOpenImport,
  onOpenAISettings,
  onReset,
}: Props) {
  const [draft, setDraft] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const autoFix = useRef<HTMLDialogElement>(null);
  const composer = useRef<HTMLTextAreaElement>(null);
  const logRef = useRef<HTMLDivElement>(null);

  const dockedProposal: ProposalRecord | undefined = [...state.proposal_order]
    .reverse()
    .map((id) => state.proposals[id])
    .find((p) => p && (p.status === "pending" || p.status === "applying"));

  const diagSummary = soundCheck(state.diagnostics);
  const needsProvider = state.ai.is_demo && state.live.backend !== "simulated";
  const hasCritical = state.diagnostics.some((d) => d.severity === "critical");

  useEffect(() => {
    if (logRef.current && (state.chat.length || streamingText || dockedProposal)) {
      logRef.current.scrollTop = logRef.current.scrollHeight;
    }
  }, [state.chat.length, streamingText, dockedProposal?.id]);

  const submit = async () => {
    const clean = draft.trim();
    if (!clean || sending || state.busy) return;
    if (await onSend(clean)) setDraft("");
    requestAnimationFrame(() => {
      if (document.activeElement === document.body) composer.current?.focus();
    });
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

        {state.chat.length > 0 && !sending && !state.busy && !state.applying &&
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
            <span>{hasCritical ? "Check before playback" : "Sound check"}</span>
            <button type="button" className="check-toggle" aria-expanded={showAll}
              onClick={() => setShowAll(!showAll)}>
              {showAll ? "Show less" : `All issues (${diagSummary.length})`}
            </button>
          </div>
          <ul className="sunday-check-list">
            {diagSummary.slice(0, showAll ? undefined : 1).map((line, i) => <li key={i}>{line}</li>)}
          </ul>
          <div className="sunday-check-actions">
            <button type="button" className="btn btn-sm" onClick={onShowIssues}>Show channels</button>
            <button type="button" className="btn btn-primary btn-sm" disabled={sending || state.busy}
              onClick={() => onSend("Check the set for Sunday problems and propose targeted fixes for the flagged channels.")}>
              Suggest fixes
            </button>
          </div>
        </div>
      )}

      <div className="chat-log" ref={logRef} role="log" aria-label="Mix conversation">
        {state.chat.length === 0 && !sending && (
          <div className="welcome-card">
            <h2>What do you hear?</h2>
            <p>
              {state.ai.is_demo ? "Offline practice uses built-in rules. Ask about a channel or request a fader move." : "Ask about a channel or describe what you hear."} Review changes before you press <strong>Apply</strong>.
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
                        ? "Audio check"
                        : "NaveMix"}
              </div>
              <div className="turn-body">
                <RichText text={entry.text} />
              </div>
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
                : streamingTool === "listen_to_live_inputs" || streamingTool === "listen_to_stems"
                  ? "Checking audio measurements…"
                : streamingTool === "remember"
                  ? "Saving to Room Memory…"
                  : "Thinking…"}
            </div>
            {streamingText && (
              <div className="turn-body">
                <RichText text={streamingText} />
              </div>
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
            ref={composer}
            aria-label="Ask about a channel or song"
            placeholder="Ask about a channel or song…"
            value={draft}
            disabled={sending || state.busy}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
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
            disabled={sending || state.busy || !state.live.connected || !!dockedProposal}
            onClick={() => needsProvider ? onOpenAISettings() : autoFix.current?.showModal()}
            title={dockedProposal ? "Finish reviewing the current slip first" : "Review how Auto-Fix changes the whole mix"}
          >
            {needsProvider ? "Connect AI for Auto-Fix" : "Auto-Fix Whole Mix…"}
          </button>
        </div>
      </div>
      <dialog ref={autoFix} className="modal-card auto-fix-dialog" aria-labelledby="auto-fix-title">
        <h3 id="auto-fix-title">Apply Auto-Fix to the whole mix?</h3>
        <p>This can change live levels, EQ, monitoring and routing immediately, without a Change Slip.</p>
        <p>A snapshot saves levels, pan, mute, sends and EQ. It cannot restore routing or monitoring.</p>
        <form method="dialog">
          <button type="submit" className="btn">Cancel</button>
          <button type="button" className="btn btn-primary" disabled={sending || state.busy || !state.live.connected || !!dockedProposal}
            onClick={() => { autoFix.current?.close(); onAutoFix(""); }}>Apply Auto-Fix now</button>
        </form>
      </dialog>
    </section>
  );
}
