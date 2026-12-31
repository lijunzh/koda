//! The lines the program reads and writes, one JSON object each. A dictation goes by
//! the number its server gave it, which is never used again. It is in English, and
//! what is said after eleven minutes is left out. A number that isn't open gets no
//! answer.

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// What it is told.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Told {
    /// A dictation begins; its sound follows. It may hold these names: its
    /// folder's and its parts', in this order, what its project is called in Koda, its
    /// branch's, and its files', without their folders.
    Start {
        id: u64,
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        project: Option<String>,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        files: Vec<String>,
    },
    /// What was heard next: base64 of 16-bit samples, 16 kHz, one channel.
    Audio { id: u64, pcm: String },
    /// Everything was said: its text follows.
    Finish { id: u64 },
    /// Nothing more is wanted of it.
    Cancel { id: u64 },
}

/// What it says.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Said {
    /// All the words so far, each time. `settled` ones seldom change, but may: a name
    /// is written right once all of it was said, and a long dictation is read again in
    /// parts. The `guess` after them often does.
    Partial {
        id: u64,
        settled: String,
        guess: String,
    },
    /// The whole text; the dictation is over.
    Final { id: u64, text: String },
    /// It couldn't be turned into text; the dictation is over.
    Error { id: u64 },
}

/// The samples in `pcm`; `None` when it isn't base64 of whole samples.
pub fn samples(pcm: &str) -> Option<Vec<f32>> {
    let bytes = base64::prelude::BASE64_STANDARD.decode(pcm).ok()?;
    let (pairs, []) = bytes.as_chunks::<2>() else {
        return None;
    };
    Some(
        pairs
            .iter()
            .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_the_lines_the_server_has() {
        let told: Told =
            serde_json::from_str(r#"{"id":3,"type":"start","names":["Koda"]}"#).unwrap();
        assert_eq!(
            told,
            Told::Start {
                id: 3,
                names: vec!["Koda".into()],
                project: None,
                branch: None,
                files: Vec::new(),
            }
        );
        let said = Said::Partial {
            id: 3,
            settled: "Open the".into(),
            guess: "file".into(),
        };
        assert_eq!(
            serde_json::to_string(&said).unwrap(),
            r#"{"type":"partial","id":3,"settled":"Open the","guess":"file"}"#
        );
    }

    #[test]
    fn samples_are_whole_and_between_one_and_minus_one() {
        let encode = |bytes: &[u8]| base64::prelude::BASE64_STANDARD.encode(bytes);
        assert_eq!(
            samples(&encode(&[0, 0, 0, 0x80, 0, 0x40])),
            Some(vec![0.0, -1.0, 0.5])
        );
        assert_eq!(samples(&encode(&[0, 0, 0])), None, "half a sample");
        assert_eq!(samples("?"), None, "not base64");
    }
}
