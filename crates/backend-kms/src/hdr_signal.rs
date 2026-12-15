//! The connector properties that tell an HDR panel what it receives:
//! `HDR_OUTPUT_METADATA`, from which the kernel builds the HDR infoframe, and
//! `Colorspace`.

use smithay::reexports::drm::control::{
    Device as ControlDevice, connector,
    property::{Value, ValueType},
};

use super::props::{find, property_handle};
use crownpositor_core::edid::EdidInfo;

/// The cd/m² SDR white maps to on an HDR output, when the output setting
/// names none. BT.2408 says 203.
pub const DEFAULT_SDR_REFERENCE: u32 = 203;
/// The peak a panel is driven at when its EDID names none.
const DEFAULT_PEAK: f32 = 1_000.0;

/// The panel's peak and black level in cd/m², from its EDID.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelLuminance {
    pub peak: f32,
    pub black: f32,
}

/// The luminance the panel's EDID claims, or a common HDR panel's.
pub fn panel_luminance(edid: Option<&EdidInfo>) -> PanelLuminance {
    let metadata = edid.and_then(|edid| edid.hdr);
    PanelLuminance {
        peak: metadata
            .and_then(|hdr| hdr.max_luminance)
            .unwrap_or(DEFAULT_PEAK),
        black: metadata.and_then(|hdr| hdr.min_luminance).unwrap_or(0.0),
    }
}

/// Drives the connector in BT.2100 PQ at the panel's luminance, or back to
/// plain SDR with `None`. A refusal leaves the output as it was, so a panel
/// that cannot do either property stays in SDR. An SDR connector whose
/// properties already say SDR is not touched.
pub fn set_hdr_signal(
    device: &impl ControlDevice,
    connector: connector::Handle,
    luminance: Option<PanelLuminance>,
) {
    set_metadata(device, connector, luminance);
    let colorspace = match luminance {
        Some(_) => "BT2020_RGB",
        None => "Default",
    };
    set_colorspace(device, connector, colorspace);
}

fn set_metadata(
    device: &impl ControlDevice,
    connector: connector::Handle,
    luminance: Option<PanelLuminance>,
) {
    let Some((_, current)) = find(device, connector, "HDR_OUTPUT_METADATA") else {
        return;
    };
    let Some(handle) = property_handle(device, connector, "HDR_OUTPUT_METADATA") else {
        return;
    };
    let Some(luminance) = luminance else {
        if current != 0
            && let Err(error) = device.set_property(connector, handle, 0)
        {
            tracing::warn!(%error, "the HDR metadata was not cleared");
        }
        return;
    };
    let blob = match device.create_property_blob(&metadata_blob(luminance)) {
        Ok(Value::Blob(id)) => id,
        Ok(_) => return,
        Err(error) => {
            tracing::warn!(%error, "the HDR metadata blob was refused");
            return;
        }
    };
    if let Err(error) = device.set_property(connector, handle, blob) {
        tracing::warn!(%error, "the HDR metadata did not stick");
    }
    // The connector state holds its own reference to the blob.
    let _ = device.destroy_property_blob(blob);
}

fn set_colorspace(device: &impl ControlDevice, connector: connector::Handle, name: &str) {
    let Some((ValueType::Enum(values), current)) = find(device, connector, "Colorspace") else {
        return;
    };
    let Some(wanted) = values
        .values()
        .1
        .iter()
        .find(|value| value.name().to_bytes() == name.as_bytes())
        .map(|value| value.value())
    else {
        return;
    };
    if wanted == current {
        return;
    }
    let Some(handle) = property_handle(device, connector, "Colorspace") else {
        return;
    };
    if let Err(error) = device.set_property(connector, handle, wanted) {
        tracing::warn!(%error, colorspace = name, "the colorspace did not stick");
    }
}

/// The kernel's `struct hdr_output_metadata` with an HDMI static metadata
/// type 1 infoframe: PQ over BT.2020 primaries with a D65 white, at the
/// panel's peak and black level. 32 bytes, little endian, the size the
/// kernel checks the blob against.
fn metadata_blob(luminance: PanelLuminance) -> [u8; 32] {
    /// BT.2020's red, green and blue primaries and D65's white point, in the
    /// kernel's 0.00002-unit xy.
    const CHROMATICITIES: [[u16; 2]; 4] =
        [[35400, 14600], [8500, 39850], [6550, 2300], [15635, 16450]];
    const STATIC_METADATA_TYPE_1: u8 = 0;
    const EOTF_SMPTE_ST2084: u8 = 2;
    /// The black level's unit is 0.0001 cd/m².
    const BLACK_SCALE: f32 = 10_000.0;

    let peak = luminance.peak.round().clamp(1.0, f32::from(u16::MAX)) as u16;
    let black = (luminance.black * BLACK_SCALE)
        .round()
        .clamp(0.0, f32::from(u16::MAX)) as u16;
    let mut blob = [0u8; 32];
    blob[..4].copy_from_slice(&u32::from(STATIC_METADATA_TYPE_1).to_le_bytes());
    blob[4] = EOTF_SMPTE_ST2084;
    blob[5] = STATIC_METADATA_TYPE_1;
    let words = CHROMATICITIES
        .into_iter()
        .flatten()
        .chain([peak, black, peak, peak]);
    for (at, word) in (6..).step_by(2).zip(words) {
        blob[at..at + 2].copy_from_slice(&word.to_le_bytes());
    }
    blob
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_metadata_blob_is_the_kernel_struct_byte_for_byte() {
        let blob = metadata_blob(PanelLuminance {
            peak: 1_000.0,
            black: 0.0005,
        });
        let half = |at: usize| u16::from_le_bytes([blob[at], blob[at + 1]]);
        assert_eq!(&blob[..4], &[0, 0, 0, 0], "metadata_type: static type 1");
        assert_eq!(blob[4], 2, "eotf: SMPTE ST 2084");
        assert_eq!(blob[5], 0, "infoframe metadata_type: static type 1");
        assert_eq!((half(6), half(8)), (35400, 14600), "BT.2020 red");
        assert_eq!((half(10), half(12)), (8500, 39850), "BT.2020 green");
        assert_eq!((half(14), half(16)), (6550, 2300), "BT.2020 blue");
        assert_eq!((half(18), half(20)), (15635, 16450), "D65 white");
        assert_eq!(half(22), 1_000, "max mastering luminance in cd/m²");
        assert_eq!(half(24), 5, "min mastering luminance in 0.0001 cd/m²");
        assert_eq!(half(26), 1_000, "max CLL");
        assert_eq!(half(28), 1_000, "max FALL");
        assert_eq!(&blob[30..], &[0, 0], "padding to the struct's size");
    }

    #[test]
    fn luminances_out_of_range_are_clamped_to_the_fields() {
        let blob = metadata_blob(PanelLuminance {
            peak: 100_000.0,
            black: 50.0,
        });
        assert_eq!(u16::from_le_bytes([blob[22], blob[23]]), u16::MAX);
        assert_eq!(u16::from_le_bytes([blob[24], blob[25]]), u16::MAX);
    }
}
