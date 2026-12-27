use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Unset options fall back to the chamber's, and from there to Proton's
/// defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_latency: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vkbasalt: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct3d: Option<Direct3d>,
    /// Replace a game's FSR 3.1 with FSR 4.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fsr4: Option<bool>,
    /// Replace a game's XeSS with the newest version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xess: Option<bool>,
    /// Put OptiScaler between a game and its upscaler.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optiscaler: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mangohud: Option<bool>,
    /// Use the host's GameMode. There's no variable for this, so Penning takes
    /// care of it when it starts the program.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamemode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ntsync: Option<bool>,
    /// Run 32-bit programs without 32-bit Linux libraries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wow64: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdl_input: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direct3d {
    Dxvk,
    Wined3d,
}

impl Options {
    pub fn or(&self, defaults: &Self) -> Self {
        Self {
            hdr: self.hdr.or(defaults.hdr),
            low_latency: self.low_latency.or(defaults.low_latency),
            vkbasalt: self.vkbasalt.or(defaults.vkbasalt),
            direct3d: self.direct3d.or(defaults.direct3d),
            fsr4: self.fsr4.or(defaults.fsr4),
            xess: self.xess.or(defaults.xess),
            optiscaler: self.optiscaler.or(defaults.optiscaler),
            mangohud: self.mangohud.or(defaults.mangohud),
            gamemode: self.gamemode.or(defaults.gamemode),
            ntsync: self.ntsync.or(defaults.ntsync),
            wow64: self.wow64.or(defaults.wow64),
            sdl_input: self.sdl_input.or(defaults.sdl_input),
            log: self.log.or(defaults.log),
        }
    }

    pub fn variables(&self) -> BTreeMap<String, String> {
        let wined3d = self.direct3d.map(|d| d == Direct3d::Wined3d);
        [
            ("PROTON_ENABLE_HDR", self.hdr),
            ("LOW_LATENCY_LAYER", self.low_latency),
            ("ENABLE_VKBASALT", self.vkbasalt),
            ("PROTON_USE_WINED3D", wined3d),
            ("PROTON_FSR4_UPGRADE", self.fsr4),
            ("PROTON_XESS_UPGRADE", self.xess),
            ("PROTON_USE_OPTISCALER", self.optiscaler),
            ("MANGOHUD", self.mangohud),
            ("PROTON_NO_NTSYNC", self.ntsync.map(|on| !on)),
            ("PROTON_USE_WOW64", self.wow64),
            ("PROTON_USE_SDL", self.sdl_input),
            ("PROTON_LOG", self.log),
        ]
        .into_iter()
        .filter_map(|(name, on)| Some((name.into(), if on? { "1" } else { "0" }.into())))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_differ_only_where_they_say_so() {
        let chamber = Options {
            hdr: Some(true),
            log: Some(true),
            ..Options::default()
        };
        let program = Options {
            log: Some(false),
            ntsync: Some(true),
            direct3d: Some(Direct3d::Wined3d),
            ..Options::default()
        };
        let variables = program.or(&chamber).variables();
        let variables: Vec<_> = variables
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            variables,
            [
                ("PROTON_ENABLE_HDR", "1"),
                ("PROTON_LOG", "0"),
                ("PROTON_NO_NTSYNC", "0"),
                ("PROTON_USE_WINED3D", "1"),
            ]
        );
    }
}
