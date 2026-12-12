use ir::{Length, Stock};
use serde::Deserialize;

use crate::FormatError;

/// Job handling requested for a named ZPL II device. Supported pairs are
/// declared by the station operator, with the installed options in mind.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZplMedia {
    pub device: String,
    pub supported: Vec<ZplMediaMode>,
    pub request: ZplMediaMode,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ZplMediaMode {
    pub sensor: ZplSensor,
    pub finishing: ZplFinishing,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ZplSensor {
    Continuous,
    GapWeb,
    BlackMark,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ZplFinishing {
    TearOff,
    Cutter,
    PeelOff,
    Rewind,
}

impl ZplMedia {
    pub(super) fn commands(&self, stock: &Stock) -> Result<String, FormatError> {
        let error = |detail| FormatError::render("thermal profile media", detail);
        if self.device.trim().is_empty() || self.device.chars().any(char::is_control) {
            return Err(error("a named ZPL II device is required"));
        }
        if !self.supported.contains(&self.request) {
            return Err(error(
                "the device does not declare the requested sensor and finishing pair",
            ));
        }
        if self.request.sensor == ZplSensor::Continuous && stock.gap != Length::ZERO {
            return Err(error("continuous stock requires a zero template gap"));
        }
        let tracking = match self.request.sensor {
            ZplSensor::Continuous => "^MNN",
            ZplSensor::GapWeb => "^MNY",
            ZplSensor::BlackMark => "^MNM,0",
        };
        let handling = match self.request.finishing {
            ZplFinishing::TearOff => "^MMT",
            ZplFinishing::Cutter => "^MMC",
            ZplFinishing::PeelOff => "^MMP",
            ZplFinishing::Rewind => "^MMR",
        };
        Ok(format!("{tracking}{handling}\n"))
    }
}
