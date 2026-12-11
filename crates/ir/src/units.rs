use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Invalid;

const NM_PER_MM: f64 = 1_000_000.0;
const MAX_MM: f64 = 100_000.0;

/// Physical distance, rounded to a nanometre. JSON uses decimal millimetres.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Length(i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Mm,
    In,
    Dots(Dpi),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Dpi(u16);

impl Dpi {
    pub const THERMAL: Self = Self(203);
    pub const CSS: Self = Self(96);

    pub const fn get(self) -> u16 {
        self.0
    }
}

impl TryFrom<u16> for Dpi {
    type Error = Invalid;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if (1..=4800).contains(&value) {
            Ok(Self(value))
        } else {
            Err(Invalid::Dpi(value))
        }
    }
}

impl From<Dpi> for u16 {
    fn from(value: Dpi) -> Self {
        value.get()
    }
}

impl Length {
    pub const ZERO: Self = Self(0);

    pub fn new(value: f64, unit: Unit) -> Result<Self, Invalid> {
        let mm = match unit {
            Unit::Mm => value,
            Unit::In => value * 25.4,
            Unit::Dots(dpi) => value * 25.4 / f64::from(dpi.get()),
        };
        if !mm.is_finite() || mm.abs() > MAX_MM {
            return Err(Invalid::Length);
        }
        Ok(Self((mm * NM_PER_MM).round() as i64))
    }

    pub fn mm(self) -> f64 {
        self.0 as f64 / NM_PER_MM
    }

    pub fn in_unit(self, unit: Unit) -> f64 {
        match unit {
            Unit::Mm => self.mm(),
            Unit::In => self.mm() / 25.4,
            Unit::Dots(dpi) => self.mm() * f64::from(dpi.get()) / 25.4,
        }
    }

    pub fn dots(self, dpi: Dpi) -> i32 {
        self.in_unit(Unit::Dots(dpi)).round() as i32
    }

    pub(crate) fn advance(self, pitch: Self, steps: u16) -> Result<Self, Invalid> {
        let offset = self.0 + pitch.0 * i64::from(steps);
        if offset.unsigned_abs() > (MAX_MM * NM_PER_MM) as u64 {
            return Err(Invalid::Length);
        }
        Ok(Self(offset))
    }
}

impl Serialize for Length {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.mm())
    }
}

impl<'de> Deserialize<'de> for Length {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(f64::deserialize(deserializer)?, Unit::Mm).map_err(serde::de::Error::custom)
    }
}
