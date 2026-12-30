//! Bytes in stored JSON, for `#[serde(with = "tuskdb_common::base64")]`. An array of numbers
//! would take two and a half times the room.

use std::borrow::Cow;

use base64::Engine;
use base64::display::Base64Display;
use base64::engine::general_purpose::STANDARD;
use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A `with` attribute reaches only a whole field, so an optional one wraps its value in this.
#[derive(Serialize, Deserialize)]
#[serde(bound(serialize = "T: AsRef<[u8]>", deserialize = "T: TryFrom<Vec<u8>>"))]
struct Encoded<T>(#[serde(with = "self")] T);

/// Write bytes as text.
///
/// # Errors
///
/// Returns the serializer's error.
pub fn serialize<S: Serializer>(bytes: &impl AsRef<[u8]>, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(&Base64Display::new(bytes.as_ref(), &STANDARD))
}

/// Read such text.
///
/// # Errors
///
/// Returns an error for text that is not base64 or that has the wrong length.
pub fn deserialize<'de, T: TryFrom<Vec<u8>>, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    #[derive(Deserialize)]
    struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

    let Text(text) = Text::deserialize(from)?;
    let bytes = STANDARD.decode(text.as_ref()).map_err(D::Error::custom)?;
    T::try_from(bytes).map_err(|_| D::Error::custom("wrong number of bytes"))
}

/// The same for bytes that can be absent.
pub mod optional {
    use super::{Deserialize, Deserializer, Encoded, Serialize, Serializer};

    /// Write bytes as text, or null.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn serialize<S: Serializer>(
        bytes: &Option<impl AsRef<[u8]>>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        let bytes = bytes.as_ref().map(|bytes| Encoded(bytes.as_ref()));
        bytes.serialize(to)
    }

    /// Read such text, or null.
    ///
    /// # Errors
    ///
    /// Returns an error for text that is not base64 or that has the wrong length.
    pub fn deserialize<'de, T: TryFrom<Vec<u8>>, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Option<T>, D::Error> {
        let bytes = Option::<Encoded<T>>::deserialize(from)?;
        Ok(bytes.map(|bytes| bytes.0))
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Hashes {
        #[serde(with = "super")]
        one: [u8; 4],
        #[serde(with = "super::optional")]
        other: Option<[u8; 4]>,
    }

    #[test]
    fn bytes_are_text() {
        let one = [0, 1, 254, 255];
        for (other, text) in [(None, json!(null)), (Some([7; 4]), json!("BwcHBw=="))] {
            let hashes = Hashes { one, other };
            let stored = json!({"one": "AAH+/w==", "other": text});
            assert_eq!(serde_json::to_value(&hashes).expect("write"), stored);
            assert_eq!(
                serde_json::from_value::<Hashes>(stored).expect("read"),
                hashes
            );
        }
    }

    #[test]
    fn other_text_is_refused() {
        for one in ["AAH+", "AAH+/w", "not base64", ""] {
            let stored = json!({"one": one, "other": null});
            assert!(serde_json::from_value::<Hashes>(stored).is_err(), "{one}");
        }
    }
}
