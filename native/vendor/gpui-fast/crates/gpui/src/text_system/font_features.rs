use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use schemars::{JsonSchema, json_schema};

/// An OpenType feature tag: four ASCII letters or digits, such as `calt`.
#[derive(Clone, Copy, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct FontFeatureTag([u8; 4]);

impl FontFeatureTag {
    /// Contextual alternates, which many programming fonts draw ligatures with.
    pub const CALT: Self = Self::expect_valid(*b"calt");

    /// Parses `tag`, returning `None` unless it is four ASCII letters or digits.
    pub const fn new(tag: [u8; 4]) -> Option<Self> {
        let [a, b, c, d] = tag;
        if a.is_ascii_alphanumeric()
            && b.is_ascii_alphanumeric()
            && c.is_ascii_alphanumeric()
            && d.is_ascii_alphanumeric()
        {
            Some(Self(tag))
        } else {
            None
        }
    }

    /// Parses a tag known at compile time, failing to compile if it is invalid.
    pub const fn expect_valid(tag: [u8; 4]) -> Self {
        match Self::new(tag) {
            Some(tag) => tag,
            None => panic!("an OpenType feature tag is four ASCII letters or digits"),
        }
    }

    /// The tag's four bytes, in the order they are written.
    pub const fn to_bytes(self) -> [u8; 4] {
        self.0
    }
}

impl AsRef<str> for FontFeatureTag {
    fn as_ref(&self) -> &str {
        // SAFETY: every constructor checks that the tag is ASCII.
        unsafe { str::from_utf8_unchecked(&self.0) }
    }
}

impl fmt::Display for FontFeatureTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_ref())
    }
}

impl fmt::Debug for FontFeatureTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_ref(), f)
    }
}

/// The error returned when a string is not an OpenType feature tag.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvalidFontFeatureTag(String);

impl fmt::Display for InvalidFontFeatureTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not an OpenType feature tag of four ASCII letters or digits",
            self.0
        )
    }
}

impl std::error::Error for InvalidFontFeatureTag {}

impl FromStr for FontFeatureTag {
    type Err = InvalidFontFeatureTag;

    fn from_str(tag: &str) -> Result<Self, Self::Err> {
        tag.as_bytes()
            .try_into()
            .ok()
            .and_then(Self::new)
            .ok_or_else(|| InvalidFontFeatureTag(tag.to_owned()))
    }
}

/// The OpenType features that can be configured for a given font.
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct FontFeatures(Arc<[(FontFeatureTag, u32)]>);

impl Default for FontFeatures {
    /// Shares one empty list, since a default `TextStyle` is built many times per frame.
    fn default() -> Self {
        static EMPTY: std::sync::LazyLock<Arc<[(FontFeatureTag, u32)]>> =
            std::sync::LazyLock::new(|| Arc::new([]));
        Self(EMPTY.clone())
    }
}

impl FontFeatures {
    /// Sets each feature to its value, such as 0 to disable it and 1 to enable it.
    pub fn new(features: impl IntoIterator<Item = (FontFeatureTag, u32)>) -> Self {
        Self(features.into_iter().collect())
    }

    /// Disables `calt`.
    pub fn disable_ligatures() -> Self {
        Self::new([(FontFeatureTag::CALT, 0)])
    }

    /// Get the tag name list of the font OpenType features
    /// only enabled or disabled features are returned
    pub fn tag_value_list(&self) -> &[(FontFeatureTag, u32)] {
        &self.0
    }

    /// Returns whether the `calt` feature is enabled.
    ///
    /// Returns `None` if the feature is not present.
    pub fn is_calt_enabled(&self) -> Option<bool> {
        self.0
            .iter()
            .find(|(feature, _)| *feature == FontFeatureTag::CALT)
            .map(|(_, value)| *value == 1)
    }
}

impl fmt::Debug for FontFeatures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("FontFeatures");
        for (tag, value) in self.tag_value_list() {
            debug.field(tag.as_ref(), value);
        }

        debug.finish()
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum FeatureValue {
    Bool(bool),
    Number(serde_json::Number),
}

impl<'de> serde::Deserialize<'de> for FontFeatures {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{MapAccess, Visitor};

        struct FontFeaturesVisitor;

        impl<'de> Visitor<'de> for FontFeaturesVisitor {
            type Value = FontFeatures;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a map of font features")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut feature_list = Vec::new();

                while let Some((key, value)) =
                    access.next_entry::<String, Option<FeatureValue>>()?
                {
                    let tag = match key.parse::<FontFeatureTag>() {
                        Ok(tag) => tag,
                        Err(error) => {
                            log::error!("Incorrect font feature tag: {error}");
                            continue;
                        }
                    };
                    let Some(value) = value else { continue };
                    match value {
                        FeatureValue::Bool(enable) => feature_list.push((tag, u32::from(enable))),
                        FeatureValue::Number(value) => {
                            let Some(value) = value.as_u64() else {
                                log::error!(
                                    "Incorrect font feature value {value} for feature tag {tag}"
                                );
                                continue;
                            };
                            feature_list.push((tag, value as u32));
                        }
                    }
                }

                Ok(FontFeatures::new(feature_list))
            }
        }

        let features = deserializer.deserialize_map(FontFeaturesVisitor)?;
        Ok(features)
    }
}

impl serde::Serialize for FontFeatures {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(None)?;

        for (tag, value) in self.tag_value_list() {
            map.serialize_entry(tag.as_ref(), value)?;
        }

        map.end()
    }
}

impl JsonSchema for FontFeatures {
    fn schema_name() -> Cow<'static, str> {
        "FontFeatures".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        json_schema!({
            "type": "object",
            "patternProperties": {
                "[0-9a-zA-Z]{4}$": {
                    "type": ["boolean", "integer"],
                    "minimum": 0,
                    "multipleOf": 1
                }
            },
            "additionalProperties": false
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_tags_are_four_ascii_letters_or_digits() {
        assert_eq!("ss01".parse(), Ok(FontFeatureTag(*b"ss01")));
        for invalid in ["", "cal", "calt ", "cal-", "caltt", "ca\u{e9}"] {
            assert!(invalid.parse::<FontFeatureTag>().is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn deserializing_skips_invalid_tags() {
        let features: FontFeatures =
            serde_json::from_str(r#"{"calt": false, "cal-": true, "ss01": 2}"#).unwrap();
        assert_eq!(
            features.tag_value_list(),
            [(FontFeatureTag::CALT, 0), (FontFeatureTag(*b"ss01"), 2)]
        );
        assert_eq!(
            serde_json::to_string(&features).unwrap(),
            r#"{"calt":0,"ss01":2}"#
        );
    }
}
