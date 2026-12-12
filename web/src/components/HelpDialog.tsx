interface Props {
  onClose: () => void;
}

export function HelpDialog({ onClose }: Props) {
  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <h3>How HolySound Works</h3>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
            Done
          </button>
        </div>

        <p className="muted-copy">
          Designed for volunteers running church sound with zero sound-engineering training.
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
              <strong>Review the paper Change Slip</strong>
              <p>
                Nothing reaches the sanctuary speakers automatically. Check the plain-English list and press{" "}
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
              <strong>Use Auto-Fix Mix for a full checkup</strong>
              <p>
                Saves a &ldquo;Before&rdquo; snapshot automatically so you can flip back and forth anytime under{" "}
                <strong>Snapshots</strong>.
              </p>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
