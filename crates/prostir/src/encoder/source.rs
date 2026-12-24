//! Where an encoder's frames come from, as data. A platform says which source it has;
//! only this module turns that into GStreamer's text for the start of the pipeline, so
//! no platform writes a part of a pipeline, and an encoder without GStreamer can read
//! the same data its own way.

use anyhow::Result;

/// The GStreamer element that shows a fake monitor (see `platform/fake/screen.rs`, which
/// registers it).
#[cfg(any(test, feature = "fake-desktop"))]
pub const FAKE_SCREEN: &str = "prostirfakescreen";

/// What the encoder reads its frames from. A new way for frames to come (a source the
/// encoder has to open itself) is a new variant here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceSpec {
    /// The platform captures and pushes each frame itself (see
    /// [`super::Encoder::appsrc`]), saying their size and format with the first. Every
    /// real desktop does so: which screen it captures is its own to know.
    #[cfg_attr(
        all(feature = "fake-desktop", not(test)),
        expect(dead_code, reason = "the fake desktop pushes no frames")
    )]
    Pushed {
        /// How many frames wait for the encoder at most; a newer one takes the place of
        /// the oldest.
        max_waiting: u32,
    },
    /// The encoder reads the fake desktop's monitor of this name.
    #[cfg(any(test, feature = "fake-desktop"))]
    FakeScreen { name: String },
    /// GStreamer elements a test chose: a test picture, a source that fails.
    #[cfg(test)]
    Elements(String),
}

impl SourceSpec {
    /// The elements at the start of the pipeline, as GStreamer's pipeline text. The one
    /// frames are pushed into is named `src`.
    pub(crate) fn elements(&self) -> Result<String> {
        Ok(match self {
            Self::Pushed { max_waiting } => format!(
                "appsrc name=src is-live=true format=time do-timestamp=true \
                 max-buffers={max_waiting} leaky-type=downstream"
            ),
            #[cfg(any(test, feature = "fake-desktop"))]
            Self::FakeScreen { name } => format!("{FAKE_SCREEN} screen={}", value(name)?),
            #[cfg(test)]
            Self::Elements(elements) => elements.clone(),
        })
    }
}

/// `text` as the value of a string property in a pipeline's text. GStreamer reads such a
/// value twice, and each reading takes one pair of quotes and one layer of backslashes
/// off: first where the text is split into elements and properties, then where the
/// property's string is made. So GStreamer writes the string for its second reading
/// (which leaves a plain name as it is), and what it had to quote is quoted once more
/// for the first. A text with a NUL is an error: GStreamer's strings end there (glib
/// panics on one in a debug build, and cuts the text short in a release build).
#[cfg(any(test, feature = "fake-desktop"))]
fn value(text: &str) -> Result<String> {
    use gstreamer::prelude::*;
    anyhow::ensure!(!text.contains('\0'), "a NUL in the name {text:?}");
    let written = text.to_value().serialize()?;
    if written == text && !text.is_empty() {
        return Ok(text.to_owned());
    }
    let mut quoted = String::from('"');
    for c in written.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    Ok(quoted)
}

#[cfg(test)]
mod tests {
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use prostir_proto::Codec;

    use super::super::{Backend, EncoderConfig, Input, pipeline_description};
    use super::{FAKE_SCREEN, SourceSpec, value};

    /// Names that would end the value, add a property or an element, or be read as
    /// something else, if they were put into the text as they are.
    const HOSTILE: &[&str] = &[
        "",
        " ",
        "two words",
        " around ",
        "a ! fakesink",
        "! fakesink name=sink",
        "x num-buffers=1",
        "x name=enc",
        "\"",
        "\"quoted\"",
        "\"quoted\" ! fakesink",
        "'single'",
        "it's",
        "open\" ! fakesink name=\"x",
        "\\",
        "ends with \\",
        "\\\"",
        "\\\\\" ! fakesink",
        "\\303\\251",
        "Écran 1",
        "Монітор",
        "🖥",
        "a\nb",
        "a\tb",
        "a\r\n! fakesink",
        "\u{1}\u{7f}",
        "( fakesink )",
        "bin.( fakesink )",
        "src.",
        "video/x-raw,width=1",
        "{ a, b }",
        "a;b",
        "a,b=c",
        "(string)a",
        "%s%n",
        "NULL",
        "$HOME `id` #x",
        "=",
    ];

    /// The value of `filesrc`'s string property in the pipeline `text`, and the elements
    /// of the pipeline in its order.
    fn read(text: &str) -> (Option<String>, Vec<String>) {
        let pipeline = gst::parse::launch(text)
            .unwrap_or_else(|e| panic!("{e}: {text}"))
            .downcast::<gst::Pipeline>()
            .unwrap();
        let mut location = None;
        let kinds = pipeline
            .iterate_elements()
            .into_iter()
            .map(|e| {
                let e = e.unwrap();
                let kind = e.factory().unwrap().name().to_string();
                if kind == "filesrc" {
                    location = e.property("location");
                }
                kind
            })
            .collect();
        (location, kinds)
    }

    /// GStreamer reads each name back as it was, and nothing beside it: no element and no
    /// property comes of a name. `filesrc` stands in for the fake screen, which only the
    /// fake desktop's build has: it takes any text and opens nothing before it starts.
    #[test]
    fn a_name_cannot_change_the_pipeline() {
        gst::init().unwrap();
        if gst::ElementFactory::find("x264enc").is_none() {
            eprintln!("skipped: no x264enc");
            return;
        }
        let cfg = EncoderConfig {
            codec: Codec::H264,
            bitrate_kbps: 1000,
            large_kbps: None,
            backend: Backend::X264,
            sharp: None,
            rows_up: false,
        };
        let described = |name: &str| {
            let input = Input {
                source: SourceSpec::FakeScreen { name: name.into() },
                label: name.into(),
                frame_rate: None,
                live: false,
            };
            let text = pipeline_description(&input, &cfg).unwrap();
            let rest = text
                .strip_prefix(&format!("{FAKE_SCREEN} screen="))
                .unwrap();
            read(&format!("filesrc location={rest}"))
        };
        let (plain, elements) = described("Prostir-1");
        assert_eq!(plain.as_deref(), Some("Prostir-1"));
        for name in HOSTILE {
            let (is, its) = described(name);
            assert_eq!(is.as_deref(), Some(*name));
            assert_eq!(its, elements, "{name:?}");
        }
    }

    /// Every short text of the characters GStreamer's text gives a meaning comes back as
    /// it was.
    #[test]
    fn any_mix_of_special_characters_is_read_back() {
        gst::init().unwrap();
        const SPECIAL: &[char] = &['"', '\\', '\'', ' ', '!', '=', 'a', '3', '\n', 'é'];
        let mut texts = vec![String::new()];
        for from in [0, 1, 1 + SPECIAL.len()] {
            for i in from..texts.len() {
                for c in SPECIAL {
                    texts.push(format!("{}{c}", texts[i]));
                }
            }
        }
        assert_eq!(texts.len(), 1111);
        for text in &texts {
            let described = format!("filesrc location={} ! fakesink", value(text).unwrap());
            let (is, elements) = read(&described);
            assert_eq!(is.as_deref(), Some(text.as_str()), "{described}");
            assert_eq!(elements.len(), 2, "{described}");
        }
    }

    /// GStreamer's strings end at a NUL, so a name with one cannot be written: it is an
    /// error, neither a panic nor a shorter name.
    #[test]
    fn a_name_with_a_nul_is_refused() {
        gst::init().unwrap();
        for name in ["\0", "Prostir-1\0", "a\0b"] {
            assert!(value(name).is_err(), "{name:?}");
            let screen = SourceSpec::FakeScreen { name: name.into() };
            assert!(screen.elements().is_err(), "{name:?}");
        }
    }

    /// A plain name stands in the text as it is.
    #[test]
    fn a_plain_name_is_not_quoted() {
        gst::init().unwrap();
        for name in ["Prostir-1", "Fake-3", "DP-1", "HDMI-A-1", "a_b.c:d/e+f"] {
            assert_eq!(value(name).unwrap(), name);
        }
    }
}
