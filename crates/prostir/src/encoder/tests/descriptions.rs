//! The pipeline each source and backend gets, word for word: `descriptions.txt` keeps
//! them, so a change of the code around them that was to change none shows if it did.
//! Describing needs no graphics card and none of the encoder's plugins.
//!
//! A line of `descriptions.txt` is a name (source, backend, codec, which row goes
//! first) and, after `: `, its pipeline or why there is none. NVENC with the rows bottom
//! first has two, by whether this PC's CUDA turns the picture over. A pipeline changed
//! on purpose changes its lines there, and the reviewer reads the difference.

use std::collections::BTreeMap;

use gstreamer as gst;
use gstreamer::prelude::*;
use prostir_proto::Codec;

use super::super::{
    Backend, Encoder, EncoderConfig, GpuDevices, Input, SourceSpec, cuda_turns_over,
    pipeline_description,
};

const PINNED: &str = include_str!("descriptions.txt");

/// The sources of this build's desktops, and the fake desktop's, which every build
/// describes alike.
fn inputs() -> Vec<(&'static str, Input)> {
    let fake = Input {
        source: SourceSpec::FakeScreen {
            name: "Prostir-1".into(),
        },
        label: "Prostir-1".into(),
        frame_rate: None,
        live: false,
    };
    #[cfg_attr(
        not(all(
            target_os = "linux",
            feature = "desktop",
            not(feature = "fake-desktop")
        )),
        expect(unused_mut, reason = "only Linux's desktops add theirs")
    )]
    let mut inputs = vec![("fake", fake)];
    #[cfg(all(
        target_os = "linux",
        feature = "desktop",
        not(feature = "fake-desktop")
    ))]
    inputs.extend(crate::platform::encoder_inputs());
    inputs
}

/// Rows top first with the slower preset (the default), or bottom first with the
/// faster one: between them both ways of each part of the description.
fn cfg(backend: Backend, codec: Codec, rows_up: bool) -> EncoderConfig {
    EncoderConfig {
        codec,
        bitrate_kbps: 30_000,
        large_kbps: Some(60_000),
        backend,
        sharp: rows_up.then_some(false),
        rows_up,
    }
}

#[test]
fn each_source_and_backend_has_the_pipeline_pinned() {
    gst::init().unwrap();
    let mut pinned: BTreeMap<&str, &str> = PINNED
        .lines()
        .map(|line| line.split_once(": ").expect("a name and a pipeline"))
        .collect();
    let mut wrong = Vec::new();
    let inputs = inputs();
    for (source, input) in &inputs {
        for &backend in Backend::ORDER {
            for codec in [Codec::H264, Codec::H265, Codec::Av1] {
                for rows_up in [false, true] {
                    let rows = match (rows_up, backend) {
                        (false, _) => "rows-down",
                        // Where the picture is turned over is this PC's to say.
                        (true, Backend::Nvenc) if cuda_turns_over() => "rows-up-cuda",
                        (true, _) => "rows-up",
                    };
                    let name = format!("{source} {} {codec:?} {rows}", backend.name());
                    let pinned = pinned.remove(name.as_str());
                    let is = match pipeline_description(input, &cfg(backend, codec, rows_up)) {
                        Ok(is) => is,
                        // Why there is none is the same whatever the source and the
                        // rows: pinned once. A pipeline pinned here is to be there.
                        Err(_) if pinned.is_none() && (*source != "fake" || rows_up) => continue,
                        Err(e) => format!("none, {e}"),
                    };
                    if pinned != Some(is.as_str()) {
                        wrong.push(format!("{name}: {is}"));
                    }
                }
            }
        }
    }
    // A line left over is another build's (its source, its encoder) or another PC's (the
    // other way to turn NVENC's picture over), or names nothing.
    for name in pinned.into_keys() {
        let parts: Vec<&str> = name.split(' ').collect();
        let elsewhere = match parts[..] {
            ["pipewire" | "screencopy", ..] if inputs.len() == 1 => true,
            [_, "nvenc", _, "rows-up" | "rows-up-cuda"] => true,
            [_, "fake", ..] => !cfg!(feature = "fake-desktop"),
            _ => false,
        };
        if !elsewhere {
            wrong.push(format!("{name}: pinned, but nothing here has that name"));
        }
    }
    assert!(wrong.is_empty(), "not as pinned:\n{}", wrong.join("\n"));
}

/// The elements of a pipeline, in its own order: what each is, and its name where the
/// description gives one (GStreamer numbers the others across the whole process).
fn elements(pipeline: &gst::Pipeline) -> Vec<(String, Option<String>)> {
    pipeline
        .iterate_elements()
        .into_iter()
        .map(|e| {
            let e = e.unwrap();
            let kind = e.factory().unwrap().name().to_string();
            let name = Some(e.name().to_string()).filter(|n| !n.starts_with(&kind));
            (kind, name)
        })
        .collect()
}

/// A started encoder runs the pipeline described, nothing more or less, with what the
/// description says of the encoder still set.
#[test]
fn a_started_encoder_runs_the_pipeline_described() {
    gst::init().unwrap();
    if gst::ElementFactory::find("x264enc").is_none() {
        eprintln!("skipped: no x264enc");
        return;
    }
    let input = Input {
        source: SourceSpec::Pushed { max_waiting: 1 },
        label: "node 42".into(),
        frame_rate: Some(gst::Fraction::new(60, 1)),
        live: true,
    };
    let cfg = cfg(Backend::X264, Codec::H264, true);
    let described = gst::parse::launch(&pipeline_description(&input, &cfg).unwrap())
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
    let encoder = Encoder::start(&input, &cfg, None, &GpuDevices::default(), |_| false).unwrap();
    assert_eq!(elements(&encoder.pipeline), elements(&described));
    let bitrate = |p: &gst::Pipeline| p.by_name("enc").unwrap().property::<u32>("bitrate");
    assert_eq!(bitrate(&encoder.pipeline), bitrate(&described));
}
