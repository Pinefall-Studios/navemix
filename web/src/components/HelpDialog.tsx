interface Props {
  onClose: () => void;
}

export function HelpDialog({ onClose }: Props) {
  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <h3>How NaveMix Works</h3>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
            Done
          </button>
        </div>

        <p className="muted-copy">
          Start with what you hear in the room. NaveMix can suggest changes to your mix or help you make them yourself.
        </p>

        <div className="help-steps">
          <div className="help-step">
            <div className="help-num">1</div>
            <div>
              <strong>Describe what you hear in plain English</strong>
              <p>
                Type things like &ldquo;Lead vocal is buried&rdquo;, &ldquo;Acoustic sounds harsh&rdquo;, or
                &ldquo;Move Click to the band in-ears&rdquo;.
              </p>
            </div>
          </div>

          <div className="help-step">
            <div className="help-num">2</div>
            <div>
              <strong>Review the Change Slip</strong>
              <p>
                Check each suggestion and press{" "}
                <strong>Apply</strong> when ready — or press <strong>Undo</strong> anytime.
              </p>
            </div>
          </div>

          <div className="help-step">
            <div className="help-num">3</div>
            <div>
              <strong>Tap any colored channel label to tweak it</strong>
              <p>
                Open any channel to switch it between Main Speakers and In-Ears, turn a live mic on, use one-tap Tone
                fixes, or adjust room reverb.
              </p>
            </div>
          </div>

          <div className="help-step">
            <div className="help-num">4</div>
            <div>
              <strong>Run Auto-Fix Whole Mix</strong>
              <p>
                Auto-Fix applies changes immediately. You can restore the previous mix under{" "}
                <strong>Snapshots</strong>.
              </p>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
