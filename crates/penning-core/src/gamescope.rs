use std::ffi::OsString;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::paths::tool;

/// Anything unset is left to gamescope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gamescope {
    /// The other settings are kept while this is off.
    pub enabled: bool,
    pub fullscreen: bool,
    pub adaptive_sync: bool,
    /// Lets programs paste text that was copied on the desktop. Left out while
    /// off, because versions without this setting refuse to read it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paste: bool,
    /// Window size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Size>,
    /// Resolution that programs see. It's scaled to the window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render: Option<Size>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<Filter>,
    /// 0 is the sharpest, 20 the softest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Filter {
    Linear,
    Nearest,
    Fsr,
    Nis,
}

impl Filter {
    fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Nearest => "nearest",
            Self::Fsr => "fsr",
            Self::Nis => "nis",
        }
    }
}

/// Written as `2560x1440`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

impl FromStr for Size {
    type Err = String;

    fn from_str(text: &str) -> std::result::Result<Self, String> {
        let number = |text: &str| text.trim().parse().ok().filter(|&n| n > 0);
        text.split_once(['x', '×'])
            .and_then(|(width, height)| {
                Some(Self {
                    width: number(width)?,
                    height: number(height)?,
                })
            })
            .ok_or_else(|| "expected a size such as 2560x1440".into())
    }
}

impl TryFrom<String> for Size {
    type Error = String;

    fn try_from(text: String) -> std::result::Result<Self, String> {
        text.parse()
    }
}

impl From<Size> for String {
    fn from(size: Size) -> Self {
        size.to_string()
    }
}

impl Gamescope {
    /// Up to and including the `--` before gamescope's child.
    pub(crate) fn command(&self) -> Result<Vec<OsString>> {
        let mut argv = vec![tool("gamescope")?.into()];
        argv.extend(self.arguments().into_iter().map(OsString::from));
        argv.push("--".into());
        Ok(argv)
    }

    fn arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        let mut add = |option: &str, value: Option<String>| {
            if let Some(value) = value {
                arguments.extend([option.to_string(), value]);
            }
        };
        add("-W", self.output.map(|size| size.width.to_string()));
        add("-H", self.output.map(|size| size.height.to_string()));
        add("-w", self.render.map(|size| size.width.to_string()));
        add("-h", self.render.map(|size| size.height.to_string()));
        add("-F", self.filter.map(|filter| filter.name().into()));
        add("--sharpness", self.sharpness.map(|n| n.to_string()));
        add("--framerate-limit", self.frame_limit.map(|n| n.to_string()));
        if self.fullscreen {
            arguments.push("-f".into());
        }
        if self.adaptive_sync {
            arguments.push("--adaptive-sync".into());
        }
        arguments
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_and_written() {
        let size: Size = "2560x1440".parse().unwrap();
        assert_eq!((size.width, size.height), (2560, 1440));
        assert_eq!("2560 × 1440".parse(), Ok(size));
        assert_eq!(size.to_string(), "2560x1440");
        for wrong in ["", "2560", "0x1440", "axb", "1x2x3"] {
            assert!(wrong.parse::<Size>().is_err(), "{wrong:?} was accepted");
        }
    }

    #[test]
    fn only_what_is_set_is_passed_on() {
        assert!(Gamescope::default().arguments().is_empty());
        let gamescope = Gamescope {
            render: "1280x720".parse().ok(),
            filter: Some(Filter::Fsr),
            fullscreen: true,
            ..Gamescope::default()
        };
        assert_eq!(gamescope.arguments().join(" "), "-w 1280 -h 720 -F fsr -f");
    }
}
