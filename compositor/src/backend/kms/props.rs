//! Connector properties DRM exposes but smithay does not wrap.
//!
//! `DrmSurface` covers the properties it needs to drive a modeset; everything
//! a compositor wants to *know* about a connector — its EDID, whether it can
//! do adaptive sync, how many bits per channel it will accept — is reachable
//! only by walking the property list by name. That walk is the same every
//! time, so it lives here once.

use std::ops::RangeInclusive;

use smithay::reexports::drm::control::{
    Device as ControlDevice, ResourceHandle, connector,
    property::{self, Value, ValueType},
};

use crate::utils::edid::{self, EdidInfo};

/// A property's type and current raw value, found by name.
///
/// The type comes back owned rather than as a `Value`, because
/// `ValueType::convert_value` borrows from it for enum properties — so the
/// caller has to hold it while the converted value is alive.
fn find(
    device: &impl ControlDevice,
    connector: connector::Handle,
    name: &str,
) -> Option<(ValueType, property::RawValue)> {
    let properties = device.get_properties(connector).ok()?;
    properties.iter().find_map(|(handle, raw)| {
        let info = device.get_property(*handle).ok()?;
        (info.name().to_str() == Ok(name)).then(|| (info.value_type(), *raw))
    })
}

/// The handle of any DRM object's property, found by name.
pub fn property_handle(
    device: &impl ControlDevice,
    object: impl ResourceHandle,
    name: &str,
) -> Option<property::Handle> {
    let properties = device.get_properties(object).ok()?;
    properties.iter().find_map(|(handle, _)| {
        let info = device.get_property(*handle).ok()?;
        (info.name().to_str() == Ok(name)).then_some(*handle)
    })
}

/// Reads a property that is either a boolean or an unsigned range, which is
/// how drivers disagree about spelling a flag.
fn flag(device: &impl ControlDevice, connector: connector::Handle, name: &str) -> bool {
    let Some((kind, raw)) = find(device, connector, name) else {
        return false;
    };
    match kind.convert_value(raw) {
        Value::Boolean(set) => set,
        Value::UnsignedRange(value) => value != 0,
        _ => false,
    }
}

/// The connector's EDID, parsed.
///
/// `None` covers every failure the same way — no property, an unreadable blob,
/// or bytes that are not an EDID — because the caller's response to all three
/// is identical: fall back to the connector name for identity.
pub fn edid(device: &impl ControlDevice, connector: connector::Handle) -> Option<EdidInfo> {
    let (kind, raw) = find(device, connector, "EDID")?;
    let blob = kind.convert_value(raw).as_blob()?;
    let bytes = device.get_property_blob(blob).ok()?;
    edid::parse(&bytes)
}

/// The `max bpc` property: what it is set to now, and what it will accept.
///
/// Driving 10 bits per channel is a precondition for HDR, and the range is
/// what makes a configured `max_bpc` testable before it is applied.
pub fn max_bpc(
    device: &impl ControlDevice,
    connector: connector::Handle,
) -> Option<(u64, RangeInclusive<u64>)> {
    let (kind, raw) = find(device, connector, "max bpc")?;
    let ValueType::UnsignedRange(low, high) = kind else {
        return None;
    };
    let current = kind.convert_value(raw).as_unsigned_range()?;
    Some((current, low..=high))
}

/// Whether the connector can do adaptive sync at all.
///
/// Read from the connector rather than from `DrmSurface::vrr_supported`
/// because a *disabled* head has no surface, and the head list has to report
/// its capability anyway.
pub fn vrr_capable(device: &impl ControlDevice, connector: connector::Handle) -> bool {
    flag(device, connector, "vrr_capable")
}

/// Whether the kernel marks this connector as not part of the desktop.
///
/// VR headsets set this. Such a connector must never be lit as an output and
/// must stay out of the CRTC pool, so it can be leased to a client instead.
pub fn non_desktop(device: &impl ControlDevice, connector: connector::Handle) -> bool {
    flag(device, connector, "non-desktop")
}

/// Drives the connector in BT.2100 PQ at the panel's peak and black level,
/// or back to plain SDR with `None`: the infoframe the kernel builds from
/// `HDR_OUTPUT_METADATA`, and the `Colorspace` property. A refusal leaves the
/// output as it was, so a panel that cannot do either property simply stays
/// in SDR.
pub fn set_hdr(device: &impl ControlDevice, connector: connector::Handle, hdr: Option<(f32, f32)>) {
    let blob = hdr.and_then(|(peak, min)| {
        let bytes = hdr_metadata_blob(peak, min);
        match device.create_property_blob(&bytes) {
            Ok(Value::Blob(id)) => Some(id),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error, "the HDR metadata blob was refused");
                None
            }
        }
    });
    if let Some(handle) = property_handle(device, connector, "HDR_OUTPUT_METADATA") {
        if let Err(error) = device.set_property(connector, handle, blob.unwrap_or(0)) {
            tracing::warn!(%error, "the HDR metadata did not stick");
        }
    }
    if let Some(id) = blob {
        let _ = device.destroy_property_blob(id);
    }

    let colorspace = if hdr.is_some() { "BT2020_RGB" } else { "Default" };
    let Some(handle) = property_handle(device, connector, "Colorspace") else {
        return;
    };
    let Ok(info) = device.get_property(handle) else {
        return;
    };
    let ValueType::Enum(values) = info.value_type() else {
        return;
    };
    let Some(value) = values
        .values()
        .1
        .iter()
        .find(|value| value.name().to_bytes() == colorspace.as_bytes())
        .map(|value| value.value())
    else {
        return;
    };
    let _ = device.set_property(connector, handle, value);
}

/// The kernel's `hdmi_drm_metadata`, byte for byte: static metadata type 1,
/// PQ over BT.2020 primaries with a D65 white, at the panel's peak and black
/// level.
fn hdr_metadata_blob(peak: f32, min: f32) -> [u8; 40] {
    /// BT.2020's primaries and D65's white point, in the kernel's
    /// 0.00002-unit xy.
    const PRIMARIES: [[u16; 2]; 3] = [[35400, 14600], [8500, 39850], [6550, 2300]];
    const D65: [u16; 2] = [15635, 16450];
    const EOTF_PQ: u32 = 2;
    const STATIC_METADATA_TYPE_1: u32 = 0;

    let peak = peak.round().max(1.0) as u32;
    let min = (min * 10_000.0).round() as u32;
    let mut words = [0u32; 10];
    words[0] = EOTF_PQ;
    words[1] = STATIC_METADATA_TYPE_1;
    let mut at = 2;
    for [x, y] in PRIMARIES.into_iter().chain([D65]) {
        words[at] = u32::from(x) | (u32::from(y) << 16);
        at += 1;
    }
    words[6] = peak;
    words[7] = min;
    words[8] = peak;
    words[9] = peak;
    let mut blob = [0u8; 40];
    for (bytes, word) in blob.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    blob
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_metadata_blob_is_the_kernel_struct_byte_for_byte() {
        let blob = hdr_metadata_blob(1_000.0, 0.0005);
        let word = |at: usize| u32::from_le_bytes(blob[at..at + 4].try_into().unwrap());
        let pair = |at: usize| {
            (
                u16::from_le_bytes(blob[at..at + 2].try_into().unwrap()),
                u16::from_le_bytes(blob[at + 2..at + 4].try_into().unwrap()),
            )
        };
        assert_eq!(word(0), 2, "eotf: BT.2100 PQ");
        assert_eq!(word(4), 0, "static metadata type 1");
        assert_eq!(pair(8), (35400, 14600), "BT.2020 red");
        assert_eq!(pair(12), (8500, 39850), "BT.2020 green");
        assert_eq!(pair(16), (6550, 2300), "BT.2020 blue");
        assert_eq!(pair(20), (15635, 16450), "D65 white");
        assert_eq!(word(24), 1_000, "peak in cd/m²");
        assert_eq!(word(28), 5, "black level in 0.0001 cd/m²");
        assert_eq!(word(32), 1_000, "max CLL");
        assert_eq!(word(36), 1_000, "max FALL");
    }
}
