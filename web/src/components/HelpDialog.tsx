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
                <strong>Apply</strong> when ready. Select <strong>Not now</strong> to skip the changes.
              </p>
            </div>
          </div>

          <div className="help-step">
            <div className="help-num">3</div>
            <div>
              <strong>Find and adjust a channel</strong>
              <p>
                Press <kbd>/</kbd> to search by name or number, or use Page Up and Page Down to switch banks.
                Tap a name for routing and tone. Tap the level, type a value from −70 to +6 dB, and press Enter.
                With a fader focused, arrows adjust 0.1 dB and Shift + arrows adjust 1 dB.
              </p>
            </div>
          </div>

          <div className="help-step">
            <div className="help-num">4</div>
            <div>
              <strong>Run Auto-Fix Whole Mix</strong>
              <p>
                Confirm Auto-Fix to apply changes immediately. <strong>Snapshots</strong> can restore levels, pan, mute, sends and EQ. Verify routing and monitoring separately.
              </p>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
