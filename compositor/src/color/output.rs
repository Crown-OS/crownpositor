//! The colour state of one output: what the CRTC's gamma ramp does to it,
//! the depth it is scanned out at, and what its display can take.
//!
//! On SDR the night light and the dim are a gamma ramp after encoding, so
//! they change no description. The HDR follow-up changes
//! [`OutputColor::description`] and moves both into the shader pass.

use protocols::{
    color_management::{
        math::named,
        record::{
            DescriptionKind, Luminances, NamedPrimaries, NamedTransferFunction,
            ParametricDescription, PrimariesSpec, TransferFunction,
        },
    },
    gamma_control::GammaRamps,
};
use smithay::backend::allocator::Fourcc;

use super::{
    night_light,
    pipeline::{OutputEncoding, output_encoding},
};

/// Bits per colour channel in the buffers an output scans out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScanoutDepth {
    #[default]
    Eight,
    Ten,
}

impl ScanoutDepth {
    pub fn of_format(format: Fourcc) -> Self {
        match format {
            Fourcc::Abgr2101010
            | Fourcc::Xbgr2101010
            | Fourcc::Argb2101010
            | Fourcc::Xrgb2101010 => Self::Ten,
            _ => Self::Eight,
        }
    }

    pub const fn bits(self) -> u32 {
        match self {
            Self::Eight => 8,
            Self::Ten => 10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputColor {
    /// Night light, from 0.0 (neutral) to 1.0 (warmest).
    pub warmth: f64,
    /// The share of full brightness the output keeps; 1.0 is not dimmed.
    pub dim: f64,
    pub depth: ScanoutDepth,
    /// The EDID claims a PQ or HLG transfer function.
    pub hdr_capable: bool,
    /// HDR output is on: the framebuffer scans out BT.2020 PQ.
    hdr: bool,
    /// The cd/m² SDR white maps to in HDR mode. BT.2408 says 203.
    sdr_reference: f64,
    /// The panel's peak and black level in HDR mode, from its EDID.
    peak: f64,
    min: f64,
}

impl OutputColor {
    pub fn new(hdr_capable: bool) -> Self {
        Self {
            warmth: 0.0,
            dim: 1.0,
            depth: ScanoutDepth::default(),
            hdr_capable,
            hdr: false,
            sdr_reference: 203.0,
            peak: 1_000.0,
            min: 0.0,
        }
    }

    /// The luminances HDR mode drives the panel at. `true` when that changes
    /// what the output describes, so its clients can hear of it.
    pub fn set_hdr(&mut self, sdr_reference: f64, peak: f64, min: f64) -> bool {
        let changed = !self.hdr
            || self.sdr_reference != sdr_reference
            || self.peak != peak
            || self.min != min;
        self.hdr = true;
        self.sdr_reference = sdr_reference;
        self.peak = peak;
        self.min = min;
        changed
    }

    /// Turns HDR output off. `true` when that changes anything.
    pub fn set_sdr(&mut self) -> bool {
        std::mem::replace(&mut self.hdr, false)
    }

    /// Whether the framebuffer scans out BT.2020 PQ.
    pub fn hdr(&self) -> bool {
        self.hdr
    }

    /// How the framebuffer is encoded.
    pub fn encoding(&self) -> OutputEncoding {
        if self.hdr {
            OutputEncoding::hdr(self.sdr_reference as f32, self.peak as f32, self.min as f32)
        } else {
            OutputEncoding::sdr()
        }
    }

    /// What the output scans out, and so what its surfaces should render
    /// into.
    pub fn description(&self) -> DescriptionKind {
        if !self.hdr {
            return output_encoding();
        }
        let luminances = Luminances {
            min_scaled: (self.min * 10_000.0).round() as u32,
            max: 10_000,
            reference: self.sdr_reference.round().max(1.0) as u32,
        };
        DescriptionKind::Parametric(ParametricDescription {
            primaries: PrimariesSpec::Named(NamedPrimaries::Bt2020),
            transfer: TransferFunction::Named(NamedTransferFunction::St2084Pq),
            luminances,
            target_primaries: named::BT2020,
            target_luminance: (luminances.min_scaled, self.peak.round() as u32),
            max_cll: Some(self.peak.round() as u32),
            max_fall: None,
        })
    }

    /// Whether clients watching the output must hear of a new description.
    pub fn describes_differently(&self, other: &Self) -> bool {
        self.description() != other.description()
    }

    /// The gamma ramps of `size` entries for this output, or `None` when it
    /// asks for nothing and a gamma client may keep the output. A ramp is a
    /// curve over the scanout signal, which would distort PQ, so HDR outputs
    /// take none.
    pub fn ramps(&self, size: u32) -> Option<GammaRamps> {
        if self.hdr {
            return None;
        }
        night_light::ramps(size, self.warmth, self.dim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_bit_formats_scan_out_at_ten_bits() {
        assert_eq!(ScanoutDepth::of_format(Fourcc::Xbgr2101010).bits(), 10);
        assert_eq!(ScanoutDepth::of_format(Fourcc::Abgr2101010).bits(), 10);
        assert_eq!(ScanoutDepth::of_format(Fourcc::Abgr8888).bits(), 8);
        assert_eq!(ScanoutDepth::of_format(Fourcc::Argb8888).bits(), 8);
    }

    #[test]
    fn night_light_and_dim_change_no_sdr_description() {
        let neutral = OutputColor::new(false);
        let evening = OutputColor {
            warmth: 0.6,
            dim: 0.5,
            depth: ScanoutDepth::Ten,
            ..neutral
        };
        assert!(!evening.describes_differently(&neutral));
    }

    #[test]
    fn a_neutral_output_asks_for_no_ramp() {
        assert!(OutputColor::new(true).ramps(256).is_none());
    }
}
