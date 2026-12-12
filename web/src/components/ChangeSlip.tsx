import type { ProposalRecord } from "../types";

interface Props {
  proposal: ProposalRecord;
  applyingStates?: string[];
  connected: boolean;
  onApply: (id: string) => void;
  onDismiss: (id: string) => void;
  docked?: boolean;
}

export function ChangeSlip({ proposal, applyingStates, connected, onApply, onDismiss, docked = false }: Props) {
  const isPending = proposal.status === "pending";
  const isApplying = proposal.status === "applying";
  const n = proposal.steps.length;
  const doneCount = proposal.steps.filter((s) => s.status === "done").length;

  const heading = isPending
    ? `Review ${n} ${n === 1 ? "change" : "changes"}`
    : isApplying
      ? `Applying ${n} ${n === 1 ? "change" : "changes"}…`
      : proposal.status === "incomplete"
        ? `Check mix · ${doneCount} of ${n} confirmed`
      : proposal.status === "applied"
        ? `Applied ${doneCount} of ${n} ${n === 1 ? "change" : "changes"}`
        : proposal.status === "dismissed"
          ? `Skipped ${n} ${n === 1 ? "change" : "changes"}`
          : proposal.status === "exported"
            ? "Saved as Ableton file (.als)"
            : "Expired without applying";

  if (!docked && !isPending && !isApplying) {
    return (
      <details className="change-slip settled" open={proposal.status === "incomplete"}>
        <summary className="slip-head" style={{ cursor: "pointer" }}>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
            <span
              className={`lamp ${
                proposal.status === "applied" ? "green" : proposal.status === "dismissed" ? "" : "amber"
              }`}
            />
            {heading}
          </span>
          <span style={{ fontSize: 11.5, color: "var(--ink-muted)", fontWeight: 500 }}>Details</span>
        </summary>
        <ol className="slip-steps" style={{ marginTop: 8 }}>
          {proposal.steps.map((s) => (
            <li key={s.index} className="slip-step">
              <span className={`step-badge ${s.status}`}>
                {s.status === "waiting" ? "Skipped" : s.status}
              </span>
              <span>{s.result_text || s.text}</span>
            </li>
          ))}
        </ol>
      </details>
    );
  }

  return (
    <div className={`change-slip ${isApplying ? "applying" : ""}`} role="region" aria-label="Change slip">
      <div className="slip-head">
        <span>{heading}</span>
        {proposal.agent && <span style={{ fontSize: 11.5, opacity: 0.65 }}>{proposal.agent === "demo" ? "Built-in AI" : proposal.agent}</span>}
      </div>

      <ol className="slip-steps">
        {proposal.steps.map((s, i) => {
          const liveSt = applyingStates?.[i] ?? s.status;
          return (
            <li key={s.index} className="slip-step">
              {isApplying || !isPending ? (
                <span className={`step-badge ${liveSt}`}>{liveSt}</span>
              ) : s.destructive ? (
                <span className="step-badge destructive">Removes</span>
              ) : s.audible ? (
                <span className="step-badge audible">Sound</span>
              ) : (
                <span className="mono" style={{ opacity: 0.55, minWidth: 16 }}>
                  {i + 1}.
                </span>
              )}
              <span>
                {s.result_text || s.text}
                {isPending && s.audible && (
                  <span className="slip-warning-line audible">May affect live audio when applied.</span>
                )}
                {isPending && s.destructive && (
                  <span className="slip-warning-line destructive">
                    Removes this item. Verify your backup first.
                  </span>
                )}
              </span>
            </li>
          );
        })}
      </ol>

      {isPending && (
        <div className="slip-actions">
          <button
            type="button"
            className="btn-apply-paper"
            disabled={!connected}
            onClick={() => onApply(proposal.id)}
          >
            {connected ? `Apply ${n} ${n === 1 ? "change" : "changes"}` : "Rig is offline"}
          </button>
          <button type="button" className="btn-dismiss-paper" onClick={() => onDismiss(proposal.id)}>
            Not now
          </button>
          {proposal.exportable && (
            <a
              className="btn-dismiss-paper"
              href={`/api/proposals/${proposal.id}/export`}
              style={{ textDecoration: "none" }}
            >
              Download .als file
            </a>
          )}
        </div>
      )}
    </div>
  );
}
