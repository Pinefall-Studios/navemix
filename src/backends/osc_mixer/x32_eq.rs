use super::{OscArg, X32OscBackend};
use crate::eq::{EqBandUpdate, merge_eq};
use crate::error::{NaveMixError, Result};
use crate::models::{EqFilterType, EqState};

// X32 raw frequencies and Q are logarithmic, with the Q scale reversed.
fn log_position(value: f64, start: f64, end: f64) -> f32 {
    ((value / start).ln() / (end / start).ln()).clamp(0.0, 1.0) as f32
}

impl X32OscBackend {
    pub(super) fn apply_x32_eq(
        &self,
        prefix: &str,
        eq: &mut EqState,
        mut patch: EqBandUpdate,
    ) -> Result<()> {
        let index = patch.band;
        if !(1..=4).contains(&index) {
            return Err(NaveMixError::Validation(
                "X32 channel EQ has bands 1–4. Choose an available band.".into(),
            ));
        }
        // Editing a band without an explicit bypass flag enables it, like a preset.
        patch.on.get_or_insert(true);
        let previous = &eq.bands[index as usize - 1];
        let mut next = merge_eq(Some(eq), std::slice::from_ref(&patch), false);
        next.bands.truncate(4);
        let band = &mut next.bands[index as usize - 1];
        let kind = match band.filter_type {
            EqFilterType::LowCut => 0,
            EqFilterType::LowShelf => 1,
            EqFilterType::Bell => 2,
            EqFilterType::HighShelf => 4,
            EqFilterType::HighCut => 5,
            _ => {
                return Err(NaveMixError::Validation(
                    "This filter type is unavailable on X32 channel EQ.".into(),
                ));
            }
        };
        let send = |key: &str, arg| {
            self.send_osc(&format!("{prefix}/{key}"), &[arg], false)
                .map(|_| ())
        };
        let param = |key: &str, arg| send(&format!("eq/{index}/{key}"), arg);
        let has_hpf = prefix.starts_with("/ch/") && index == 1;
        if has_hpf && band.filter_type == EqFilterType::LowCut {
            band.freq_hz = band.freq_hz.min(400.0);
            if band.on {
                if previous.on && previous.filter_type != EqFilterType::LowCut {
                    param("g", OscArg::Float(0.5))?;
                    param("type", OscArg::Int(2))?;
                }
                send(
                    "preamp/hpf",
                    OscArg::Float(log_position(band.freq_hz, 20.0, 400.0)),
                )?;
            }
            send("preamp/hpon", OscArg::Int(i32::from(band.on)))?;
        } else if !band.on {
            // There is only a global EQ bypass. Neutralize this band without
            // disabling the other three, and retain its settings for re-enable.
            param("g", OscArg::Float(0.5))?;
            param("type", OscArg::Int(2))?;
        } else {
            if has_hpf && previous.on && previous.filter_type == EqFilterType::LowCut {
                send("preamp/hpon", OscArg::Int(0))?;
            }
            let enable = !previous.on || previous.filter_type != band.filter_type;
            band.q = band.q.clamp(0.3, 10.0);
            if enable || patch.filter_type.is_some() {
                param("type", OscArg::Int(kind))?;
            }
            if enable || patch.freq_hz.is_some() {
                param(
                    "f",
                    OscArg::Float(log_position(band.freq_hz, 20.0, 20000.0)),
                )?;
            }
            if enable || patch.q.is_some() {
                param("q", OscArg::Float(log_position(band.q, 10.0, 0.3)))?;
            }
            if enable || patch.gain_db.is_some() {
                param("g", OscArg::Float(((band.gain_db + 15.0) / 30.0) as f32))?;
            }
            send("eq/on", OscArg::Int(1))?;
        }
        *eq = next;
        Ok(())
    }
}
